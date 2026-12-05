//! The client: entries by key, one flight per entry, freshness, and what
//! changes reach.

use crate::ctx::{FetchCtx, Reads};
use crate::fetched::{Data, FetchError, Fetched};
use crate::flight::{FetchKind, Flight, Outcome, Snapshot};
use crate::options::{GcTime, Interval, Options, Resolved, StaleTime};
use crate::runtime::{BoxFuture, Runtime, default_runtime};
use crate::{
    Infinite, InfiniteData, InfiniteQuery, MissingDependency, NextPageResult, Query, Revision,
};
use std::any::{Any, TypeId};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::future::poll_fn;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::task::Poll;
use std::time::Duration;
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
use std::time::Instant;
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
use web_time::Instant;

/// Queries' entries and the fetches that fill them. Clones share them.
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

/// An entry's id, unique within its client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Id(u64);

/// A fetch that failed after its retries, as the client reports it.
#[derive(Clone)]
pub struct Failure {
    /// The query, by `Debug`.
    pub query: String,
    pub error: Arc<anyhow::Error>,
    /// A refresh failed: the entry keeps its earlier output, so views go
    /// on showing that (`Ready`) and not the error.
    pub kept_output: bool,
}

/// A query a fetch awaited failed; the fetch is not retried for it.
#[derive(Debug)]
pub struct DependencyFailed {
    pub(crate) query: String,
    pub(crate) error: Arc<anyhow::Error>,
}

impl DependencyFailed {
    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn error(&self) -> &Arc<anyhow::Error> {
        &self.error
    }
}

impl fmt::Display for DependencyFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} failed: {:#}", self.query, self.error)
    }
}

impl std::error::Error for DependencyFailed {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.error.as_ref().as_ref())
    }
}

/// A fetch waited, directly or through others, on itself.
#[derive(Debug)]
pub struct Cycle {
    pub(crate) chain: Vec<String>,
}

impl fmt::Display for Cycle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a query waits on itself: {}", self.chain.join(" -> "))
    }
}

impl std::error::Error for Cycle {}

/// Query code panicked while a fetch was running.
#[derive(Debug)]
pub struct FetchPanicked {
    message: String,
}

impl fmt::Display for FetchPanicked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "query fetch panicked: {}", self.message)
    }
}

impl std::error::Error for FetchPanicked {}

/// A reset superseded the fetch this caller was waiting for.
#[derive(Debug)]
pub struct QueryReset;

impl fmt::Display for QueryReset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("query was reset while fetching")
    }
}

impl std::error::Error for QueryReset {}

/// A failure shared by every caller of one fetch.
#[derive(Debug)]
struct Shared(Arc<anyhow::Error>);

impl fmt::Display for Shared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:#}", self.0)
    }
}

impl std::error::Error for Shared {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.0.as_ref().as_ref())
    }
}

type Hook = Arc<dyn Fn(&Failure) + Send + Sync>;
type Notify = Arc<dyn Fn() + Send + Sync>;

pub(crate) struct Inner {
    store: Mutex<Store>,
    runtime: Arc<dyn Runtime>,
    pub(crate) handles: HashMap<TypeId, Arc<dyn Any + Send + Sync>>,
    defaults: Options,
    capacity: Option<u64>,
    on_error: Mutex<Option<Hook>>,
}

#[derive(Default)]
struct Store {
    /// Per query type, `HashMap<Q, Id>`.
    index: HashMap<TypeId, Box<dyn Any + Send>>,
    entries: HashMap<Id, Entry>,
    next_id: u64,
    next_observer: u64,
    /// The entries an in-flight fetch waits on.
    waits: HashMap<Id, Vec<(Id, Arc<Flight>)>>,
    swept: Option<Instant>,
    weight: u64,
}

impl Store {
    fn is_current(&self, id: Id, flight: &Flight) -> bool {
        self.entries
            .get(&id)
            .is_some_and(|entry| entry.owns(flight))
    }
}

struct Entry {
    /// The query (`Q`) and what its type does.
    query: Box<dyn Any + Send + Sync>,
    describe: fn(&(dyn Any + Send + Sync)) -> String,
    run: fn(Arc<Inner>, Id, Arc<Flight>) -> BoxFuture,
    unindex: fn(&mut Store, &(dyn Any + Send + Sync)),
    options: Resolved,
    output: Option<Snapshot>,
    version: u64,
    weight: u64,
    /// The last fetch's error, until one succeeds.
    error: Option<FetchError>,
    /// When the output was last fetched or found still current.
    checked_at: Option<Instant>,
    /// Invalidated, or read from a source that moved.
    stale: bool,
    /// Sources read by the fetch. An empty list means the query must fetch again.
    sources: Vec<(Revision, u64)>,
    deps: Vec<(Id, u64)>,
    dependents: HashSet<Id>,
    flight: Option<Arc<Flight>>,
    /// Explicitly invalidated while in flight, or committed with outdated reads.
    again: bool,
    /// A view saw it refreshing, so it hears when the refresh ends.
    refresh_seen: bool,
    observers: HashMap<u64, Notify>,
    unobserved_since: Instant,
    interval_running: bool,
}

impl Entry {
    fn new<Q: Query>(query: Q, options: Resolved) -> Self {
        Self {
            query: Box::new(query),
            describe: describe::<Q>,
            run: run_boxed::<Q>,
            unindex: unindex::<Q>,
            options,
            output: None,
            version: 0,
            weight: 0,
            error: None,
            checked_at: None,
            stale: false,
            sources: Vec::new(),
            deps: Vec::new(),
            dependents: HashSet::new(),
            flight: None,
            again: false,
            refresh_seen: false,
            observers: HashMap::new(),
            unobserved_since: Instant::now(),
            interval_running: false,
        }
    }

    fn output<Q: Query>(&self) -> Option<Arc<Q::Output>> {
        self.output.as_ref()?.output.clone().downcast().ok()
    }

    fn owns(&self, flight: &Flight) -> bool {
        self.flight
            .as_deref()
            .is_some_and(|current| std::ptr::eq(current, flight))
    }

    fn has_current_version(&self, changed: u64) -> bool {
        !self.stale
            && !self.again
            && self
                .output
                .as_ref()
                .is_some_and(|value| value.changed == changed)
    }

    /// Whether a trigger checks it.
    fn is_stale(&self, now: Instant) -> bool {
        self.stale
            || self.error.is_some()
            || self.output.is_none()
            || match self.options.stale_time {
                StaleTime::Never => false,
                StaleTime::After(fresh) => self.checked_at.is_none_or(|at| now >= at + fresh),
            }
    }

    fn touch(&mut self, now: Instant) {
        if self.observers.is_empty() {
            self.unobserved_since = now;
        }
    }
}

fn describe<Q: Query>(query: &(dyn Any + Send + Sync)) -> String {
    format!(
        "{:?}",
        query.downcast_ref::<Q>().expect("an entry holds its query")
    )
}

fn unindex<Q: Query>(store: &mut Store, query: &(dyn Any + Send + Sync)) {
    let index = store
        .index
        .get_mut(&TypeId::of::<Q>())
        .and_then(|index| index.downcast_mut::<HashMap<Q, Id>>());
    if let (Some(index), Some(query)) = (index, query.downcast_ref::<Q>()) {
        index.remove(query);
    }
}

fn run_boxed<Q: Query>(inner: Arc<Inner>, id: Id, flight: Arc<Flight>) -> BoxFuture {
    Box::pin(async move {
        let result = {
            let mut fetch = pin!(run::<Q>(inner.clone(), id, flight.clone()));
            poll_fn(
                |cx| match catch_unwind(AssertUnwindSafe(|| fetch.as_mut().poll(cx))) {
                    Ok(poll) => poll.map(Ok),
                    Err(panic) => Poll::Ready(Err(panic)),
                },
            )
            .await
        };
        if let Err(panic) = result
            && !flight.is_finished()
        {
            let message = panic
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| panic.downcast_ref::<&str>().copied())
                .unwrap_or("unknown panic payload");
            inner.fail(
                id,
                &flight,
                FetchPanicked {
                    message: message.into(),
                }
                .into(),
            );
        }
    })
}

/// A flight: check the entry's sources and dependencies, else fetch it
/// with its retries.
async fn run<Q: Query>(inner: Arc<Inner>, id: Id, flight: Arc<Flight>) {
    let (query, check, retry) = {
        let mut store = inner.lock();
        let Some(entry) = store
            .entries
            .get_mut(&id)
            .filter(|entry| entry.owns(&flight))
        else {
            return;
        };
        if !flight.wanted() {
            // Nobody waits for it any more: skip it, and leave it stale.
            entry.flight = None;
            entry.stale = true;
            return;
        }
        let query = entry
            .query
            .downcast_ref::<Q>()
            .expect("an entry holds its query")
            .clone();
        let check = (flight.kind == FetchKind::Refresh
            && entry.output.is_some()
            && !entry.sources.is_empty())
        .then(|| (entry.sources.clone(), entry.deps.clone()));
        (query, check, entry.options.retry)
    };
    if let Some((sources, deps)) = check
        && inner
            .refresh_dependencies(id, &flight, &sources, &deps)
            .await
        && inner.settle_current(id, &flight, &sources, &deps)
    {
        return;
    }
    let mut attempt = 0;
    while !flight.is_finished() {
        let ctx = FetchCtx {
            inner: inner.clone(),
            id,
            flight: flight.clone(),
            reads: Mutex::default(),
        };
        let result = query.fetch(&ctx).await;
        let reads = ctx.into_reads();
        match result {
            Ok(output) => {
                inner.commit::<Q>(id, &flight, output, reads);
                return;
            }
            Err(error) => {
                let last = error.is::<DependencyFailed>()
                    || error.is::<MissingDependency>()
                    || error.is::<Cycle>()
                    || error.is::<QueryReset>()
                    || attempt >= retry.times
                    || !flight.wanted();
                if last {
                    inner.fail(id, &flight, error);
                    return;
                }
                inner.runtime.sleep(retry.delay(attempt)).await;
                attempt += 1;
            }
        }
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn previous<Q: Query>(&self, id: Id, flight: &Flight) -> Option<Arc<Q::Output>> {
        self.lock()
            .entries
            .get(&id)
            .filter(|entry| entry.owns(flight))?
            .output::<Q>()
    }

    /// The entry of `query`, made if missing.
    fn entry_id<Q: Query>(&self, store: &mut Store, query: &Q) -> Id {
        let index = store
            .index
            .entry(TypeId::of::<Q>())
            .or_insert_with(|| Box::new(HashMap::<Q, Id>::new()))
            .downcast_mut::<HashMap<Q, Id>>()
            .expect("an index of its type");
        if let Some(&id) = index.get(query) {
            return id;
        }
        let id = Id(store.next_id + 1);
        index.insert(query.clone(), id);
        store.next_id += 1;
        let options = query.options().over(self.defaults).resolve();
        store.entries.insert(id, Entry::new(query.clone(), options));
        id
    }

    fn index<Q: Query>(store: &Store) -> Option<&HashMap<Q, Id>> {
        store
            .index
            .get(&TypeId::of::<Q>())
            .and_then(|index| index.downcast_ref::<HashMap<Q, Id>>())
    }

    fn cached_id<Q: Query>(store: &Store, query: &Q) -> Option<Id> {
        Self::index::<Q>(store)?.get(query).copied()
    }

    /// The entry's flight, started if none runs.
    fn begin(self: &Arc<Self>, store: &mut Store, id: Id, kept: bool) -> Arc<Flight> {
        self.begin_as(store, id, kept, FetchKind::Refresh)
    }

    fn begin_as(
        self: &Arc<Self>,
        store: &mut Store,
        id: Id,
        kept: bool,
        kind: FetchKind,
    ) -> Arc<Flight> {
        let entry = store.entries.get_mut(&id).expect("an entry begun exists");
        if let Some(flight) = &entry.flight {
            if kept {
                flight.keep();
            }
            return flight.clone();
        }
        let kind = if entry.output.is_none() {
            FetchKind::Initial
        } else {
            kind
        };
        let flight = Arc::new(Flight::new(kind));
        if kept {
            flight.keep();
        }
        entry.flight = Some(flight.clone());
        entry.stale = false;
        entry.again = false;
        self.runtime
            .spawn((entry.run)(self.clone(), id, flight.clone()));
        flight
    }

    /// Wait on `id`'s flight, from the fetch of `from`.
    fn join(
        self: &Arc<Self>,
        store: &mut Store,
        from: Option<(Id, Arc<Flight>)>,
        id: Id,
    ) -> anyhow::Result<Wait> {
        if let Some((from, source)) = &from {
            let from = *from;
            if !store.is_current(from, source) {
                return Err(QueryReset.into());
            }
            let path = if from == id {
                Some(vec![id])
            } else {
                path(store, id, from)
            };
            if let Some(path) = path {
                let mut chain = vec![describe_id(store, from)];
                chain.extend(path.iter().map(|&id| describe_id(store, id)));
                return Err(anyhow::Error::new(Cycle { chain }));
            }
        }
        let flight = self.begin(store, id, false);
        if let Some((from, _)) = &from {
            store
                .waits
                .entry(*from)
                .or_default()
                .push((id, flight.clone()));
        }
        Ok(Wait::new(self.clone(), from, id, flight))
    }

    /// The output of `query`, fetched when stale; `from` is the fetch that
    /// asks, if one does.
    pub(crate) async fn fetch_from<Q: Query>(
        self: Arc<Self>,
        query: Q,
        from: Option<(Id, Arc<Flight>)>,
    ) -> anyhow::Result<(Arc<Q::Output>, Id, u64)> {
        let (id, wait) = {
            let mut store = self.lock();
            if let Some((from, source)) = &from
                && !store.is_current(*from, source)
            {
                return Err(QueryReset.into());
            }
            self.sweep(&mut store, None);
            let id = self.entry_id(&mut store, &query);
            let now = Instant::now();
            let entry = store.entries.get_mut(&id).expect("an entry made");
            entry.touch(now);
            if !entry.is_stale(now)
                && let Some(output) = entry.output::<Q>()
            {
                return Ok((
                    output,
                    id,
                    entry.output.as_ref().expect("has output").changed,
                ));
            }
            (id, self.join(&mut store, from, id)?)
        };
        let snapshot = wait
            .outcome()
            .await
            .map_err(|error| anyhow::Error::new(Shared(error)))?;
        let output = snapshot
            .output
            .downcast()
            .expect("a flight holds its query's output");
        Ok((output, id, snapshot.changed))
    }

    /// Whether the entry's sources and dependencies are as it read them.
    async fn refresh_dependencies(
        self: &Arc<Self>,
        id: Id,
        flight: &Arc<Flight>,
        sources: &[(Revision, u64)],
        deps: &[(Id, u64)],
    ) -> bool {
        if sources
            .iter()
            .any(|(source, stamp)| source.read() != *stamp)
        {
            return false;
        }
        for &(dep, changed) in deps {
            let wait = {
                let mut store = self.lock();
                let Some(entry) = store.entries.get(&dep) else {
                    return false;
                };
                if !entry.is_stale(Instant::now()) {
                    if !entry.has_current_version(changed) {
                        return false;
                    }
                    continue;
                }
                match self.join(&mut store, Some((id, flight.clone())), dep) {
                    Ok(wait) => wait,
                    Err(_) => return false,
                }
            };
            if !wait
                .outcome()
                .await
                .is_ok_and(|value| value.changed == changed)
            {
                return false;
            }
        }
        true
    }

    /// End a flight; the observers to notify.
    fn land(self: &Arc<Self>, store: &mut Store, id: Id, changed: bool) -> Vec<Notify> {
        let Some(entry) = store.entries.get_mut(&id) else {
            return Vec::new();
        };
        entry.flight = None;
        let notify = if changed || entry.refresh_seen {
            entry.observers.values().cloned().collect()
        } else {
            Vec::new()
        };
        entry.refresh_seen = false;
        if entry.again {
            entry.again = false;
            entry.stale = true;
            if !entry.observers.is_empty() {
                self.begin(store, id, true);
            }
        }
        notify
    }

    /// The entry checked and found current.
    fn settle_current(
        self: &Arc<Self>,
        id: Id,
        flight: &Flight,
        sources: &[(Revision, u64)],
        deps: &[(Id, u64)],
    ) -> bool {
        if sources
            .iter()
            .any(|(source, stamp)| source.read() != *stamp)
        {
            return false;
        }
        let (snapshot, notify) = {
            let mut store = self.lock();
            if !deps.iter().all(|(dep, changed)| {
                store
                    .entries
                    .get(dep)
                    .is_some_and(|entry| entry.has_current_version(*changed))
            }) {
                return false;
            }
            let Some(entry) = store
                .entries
                .get_mut(&id)
                .filter(|entry| entry.owns(flight))
            else {
                return false;
            };
            entry.checked_at = Some(Instant::now());
            let snapshot = entry.output.clone().expect("a checked entry has an output");
            (snapshot, self.land(&mut store, id, false))
        };
        flight.finish(Ok(snapshot));
        notify.iter().for_each(|f| f());
        true
    }

    fn commit<Q: Query>(
        self: &Arc<Self>,
        id: Id,
        flight: &Flight,
        output: Q::Output,
        reads: Reads,
    ) {
        let moved = reads
            .sources
            .iter()
            .any(|(source, stamp)| source.read() != *stamp);
        let (snapshot, notify) = {
            let mut store = self.lock();
            let Some(entry) = store
                .entries
                .get_mut(&id)
                .filter(|entry| entry.owns(flight))
            else {
                return;
            };
            let same = entry
                .output::<Q>()
                .is_some_and(|old| Q::same(&old, &output));
            let (old_weight, mut new_weight) = (entry.weight, entry.weight);
            if !same {
                new_weight = Q::weight(&output);
                entry.version += 1;
                entry.output = Some(Snapshot {
                    output: Arc::new(output),
                    changed: entry.version,
                });
                entry.weight = new_weight;
            }
            let snapshot = entry
                .output
                .clone()
                .expect("a committed entry has an output");
            let had_error = entry.error.take().is_some();
            entry.checked_at = Some(Instant::now());
            entry.sources = reads.sources;
            let old_deps = std::mem::replace(&mut entry.deps, reads.deps.clone());
            store.weight = store.weight - old_weight + new_weight;
            for (dep, _) in old_deps {
                if let Some(dep) = store.entries.get_mut(&dep) {
                    dep.dependents.remove(&id);
                }
            }
            let mut dep_moved = false;
            for &(dep, changed) in &reads.deps {
                match store.entries.get_mut(&dep) {
                    Some(dep) => {
                        dep.dependents.insert(id);
                        dep_moved |= !dep.has_current_version(changed);
                    }
                    None => dep_moved = true,
                }
            }
            if moved || dep_moved {
                store.entries.get_mut(&id).expect("committed").again = true;
            }
            let mut notify = self.land(&mut store, id, !same || had_error);
            if !same {
                let dependents: Vec<Id> = store.entries[&id].dependents.iter().copied().collect();
                notify.extend(self.mark(&mut store, dependents));
            }
            (snapshot, notify)
        };
        flight.finish(Ok(snapshot));
        notify.iter().for_each(|f| f());
    }

    fn fail(self: &Arc<Self>, id: Id, flight: &Flight, error: anyhow::Error) {
        let report = !error.is::<DependencyFailed>() && !error.is::<QueryReset>();
        let error = Arc::new(error);
        let (notify, query, kept_output) = {
            let mut store = self.lock();
            let query = describe_id(&store, id);
            let Some(entry) = store
                .entries
                .get_mut(&id)
                .filter(|entry| entry.owns(flight))
            else {
                return;
            };
            entry.error = Some(FetchError {
                error: error.clone(),
                kind: flight.kind,
            });
            let kept_output = entry.output.is_some();
            (self.land(&mut store, id, true), query, kept_output)
        };
        flight.finish(Err(error.clone()));
        notify.iter().for_each(|f| f());
        let hook = self
            .on_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if report && let Some(hook) = hook {
            hook(&Failure {
                query,
                error,
                kept_output,
            });
        }
    }

    /// Mark `ids` and everything that depends on them stale; the ones in
    /// use are checked now, the others when next asked for. The observers
    /// to notify of the refresh.
    fn mark(self: &Arc<Self>, store: &mut Store, ids: Vec<Id>) -> Vec<Notify> {
        let mut seen = HashSet::new();
        let mut todo = ids;
        let mut notify = Vec::new();
        while let Some(id) = todo.pop() {
            if !seen.insert(id) {
                continue;
            }
            let Some(entry) = store.entries.get_mut(&id) else {
                continue;
            };
            todo.extend(entry.dependents.iter().copied());
            // A running fetch checks the dependency versions it actually read.
            if entry.flight.is_some() {
                continue;
            }
            entry.stale = true;
            if !entry.observers.is_empty() {
                notify.extend(entry.observers.values().cloned());
                self.begin(store, id, true);
            }
        }
        notify
    }

    fn invalidate(self: &Arc<Self>, store: &mut Store, ids: Vec<Id>) -> Vec<Notify> {
        for id in &ids {
            if let Some(entry) = store.entries.get_mut(id) {
                entry.again |= entry.flight.is_some();
            }
        }
        self.mark(store, ids)
    }

    /// Drop the entries past their gc time, then the least recently used
    /// past the capacity, at most once a second.
    fn sweep(&self, store: &mut Store, protected: Option<Id>) {
        let now = Instant::now();
        let over = self.capacity.is_some_and(|cap| store.weight > cap);
        if !over
            && store
                .swept
                .is_some_and(|at| now < at + Duration::from_secs(1))
        {
            return;
        }
        store.swept = Some(now);
        let idle = |e: &Entry| e.observers.is_empty() && e.flight.is_none();
        let expired: Vec<Id> = store
            .entries
            .iter()
            .filter(|(_, e)| {
                idle(e)
                    && match e.options.gc_time {
                        GcTime::Never => false,
                        GcTime::After(keep) => now >= e.unobserved_since + keep,
                    }
            })
            .map(|(id, _)| *id)
            .collect();
        for id in expired {
            remove(store, id);
        }
        if let Some(cap) = self.capacity {
            while store.weight > cap {
                let oldest = store
                    .entries
                    .iter()
                    .filter(|(id, e)| protected != Some(**id) && idle(e) && e.output.is_some())
                    .min_by_key(|(_, e)| e.unobserved_since)
                    .map(|(id, _)| *id);
                match oldest {
                    Some(id) => remove(store, id),
                    None => break,
                }
            }
        }
    }

    fn interval(self: &Arc<Self>, id: Id, every: Duration) {
        let client = Arc::downgrade(self);
        self.runtime.spawn(Box::pin(async move {
            loop {
                let Some(delay) = client.upgrade().map(|inner| inner.runtime.sleep(every)) else {
                    return;
                };
                delay.await;
                let Some(inner) = client.upgrade() else {
                    return;
                };
                let mut store = inner.lock();
                let Some(entry) = store.entries.get_mut(&id) else {
                    return;
                };
                if entry.observers.is_empty() {
                    entry.interval_running = false;
                    return;
                }
                if entry.flight.is_none() {
                    entry.stale = true;
                    inner.begin(&mut store, id, true);
                }
            }
        }));
    }
}

fn remove(store: &mut Store, id: Id) {
    let Some(entry) = store.entries.remove(&id) else {
        return;
    };
    (entry.unindex)(store, &*entry.query);
    store.weight -= entry.weight;
    for (dep, _) in &entry.deps {
        if let Some(dep) = store.entries.get_mut(dep) {
            dep.dependents.remove(&id);
        }
    }
}

fn describe_id(store: &Store, id: Id) -> String {
    store
        .entries
        .get(&id)
        .map_or_else(|| format!("{id:?}"), |e| (e.describe)(&*e.query))
}

/// A path of waits from `start` to `goal`, without `start`.
fn path(store: &Store, start: Id, goal: Id) -> Option<Vec<Id>> {
    let mut stack = vec![(start, vec![])];
    let mut seen = HashSet::new();
    while let Some((id, trail)) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        for &(next, ref waited) in store.waits.get(&id).into_iter().flatten() {
            let active = store
                .entries
                .get(&next)
                .and_then(|entry| entry.flight.as_ref());
            if !active.is_some_and(|flight| Arc::ptr_eq(flight, waited)) {
                continue;
            }
            let mut trail = trail.clone();
            trail.push(next);
            if next == goal {
                let mut path = vec![start];
                path.extend(trail);
                return Some(path);
            }
            stack.push((next, trail));
        }
    }
    None
}

/// One caller's interest in a flight and, for a dependency, its wait edge.
struct Wait {
    inner: Arc<Inner>,
    from: Option<(Id, Arc<Flight>)>,
    to: Id,
    flight: Arc<Flight>,
}

impl Wait {
    fn new(
        inner: Arc<Inner>,
        from: Option<(Id, Arc<Flight>)>,
        to: Id,
        flight: Arc<Flight>,
    ) -> Self {
        flight.add_waiter();
        Self {
            inner,
            from,
            to,
            flight,
        }
    }

    async fn outcome(self) -> Outcome {
        self.flight.outcome().await
    }
}

impl Drop for Wait {
    fn drop(&mut self) {
        self.flight.remove_waiter();
        let Some((from, source)) = &self.from else {
            return;
        };
        let mut store = self.inner.lock();
        if !store.is_current(*from, source) {
            return;
        }
        let edges = store
            .waits
            .get_mut(from)
            .expect("a dependency wait has an edge");
        let index = edges
            .iter()
            .position(|(to, flight)| *to == self.to && Arc::ptr_eq(flight, &self.flight))
            .expect("the wait's edge is registered");
        edges.swap_remove(index);
        if edges.is_empty() {
            store.waits.remove(from);
        }
    }
}

/// A view's interest in one entry: while it lives the entry is in use and
/// `on_change` hears when what the view sees changes.
pub struct Observer {
    inner: Weak<Inner>,
    id: Id,
    key: u64,
}

impl Observer {
    pub fn id(&self) -> Id {
        self.id
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        let mut store = inner.lock();
        if let Some(entry) = store.entries.get_mut(&self.id) {
            entry.observers.remove(&self.key);
            entry.touch(Instant::now());
        }
    }
}

impl Client {
    pub fn builder() -> ClientBuilder {
        ClientBuilder::default()
    }

    /// The output of `query`, fetched when stale.
    ///
    /// Use [`anyhow::Error::chain`] to inspect the original error of a shared fetch.
    pub fn fetch<Q: Query>(
        &self,
        query: Q,
    ) -> impl Future<Output = anyhow::Result<Arc<Q::Output>>> + Send + 'static {
        let fetch = self.inner.clone().fetch_from(query, None);
        async move { fetch.await.map(|(output, _, _)| output) }
    }

    /// Append one page of an infinite list, or load its first page.
    ///
    /// An in-flight request for the list is shared. Explicitly invalidated
    /// pages refresh first. At the end of the list, the cached pages are
    /// returned without a request.
    pub fn fetch_next_page<Q: InfiniteQuery>(
        &self,
        key: &Infinite<Q>,
    ) -> impl Future<Output = anyhow::Result<NextPageResult<InfiniteData<Q::Page, Q::PageParam>>>>
    + Send
    + 'static {
        let inner = self.inner.clone();
        let key = key.clone();
        async move {
            let (wait, notify) = {
                let mut store = inner.lock();
                let current = Inner::cached_id(&store, &key);
                inner.sweep(&mut store, current);
                let id = inner.entry_id(&mut store, &key);
                let entry = store.entries.get_mut(&id).expect("an entry made");
                entry.touch(Instant::now());
                if let Some(flight) = &entry.flight {
                    (
                        Wait::new(inner.clone(), None, id, flight.clone()),
                        Vec::new(),
                    )
                } else {
                    let previous = entry.output::<Infinite<Q>>();
                    let kind = if entry.stale || previous.is_none() {
                        FetchKind::Refresh
                    } else if let Some(previous) = previous
                        && !previous.has_next_page()
                    {
                        return Ok(NextPageResult::End(previous));
                    } else {
                        FetchKind::NextPage
                    };
                    let notify: Vec<_> = entry.observers.values().cloned().collect();
                    let flight = inner.begin_as(&mut store, id, true, kind);
                    (Wait::new(inner.clone(), None, id, flight), notify)
                }
            };
            notify.iter().for_each(|observer| observer());
            let kind = wait.flight.kind;
            let value = wait
                .outcome()
                .await
                .map_err(|error| anyhow::Error::new(Shared(error)))?;
            let data = value
                .output
                .downcast()
                .expect("an infinite flight holds its pages");
            Ok(match kind {
                FetchKind::Initial => NextPageResult::Loaded(data),
                FetchKind::Refresh => NextPageResult::Refreshed(data),
                FetchKind::NextPage => NextPageResult::Appended(data),
            })
        }
    }

    /// Start an append for a displayed snapshot, if it is still current and
    /// ready for automatic loading. Returns whether a new request started.
    /// After an error, use [`Self::fetch_next_page`] for an explicit retry.
    pub fn request_next_page<Q: InfiniteQuery>(
        &self,
        key: &Infinite<Q>,
        displayed: &InfiniteData<Q::Page, Q::PageParam>,
    ) -> bool {
        let notify = {
            let mut store = self.inner.lock();
            let Some(id) = Inner::cached_id(&store, key) else {
                return false;
            };
            self.inner.sweep(&mut store, Some(id));
            let Some(entry) = store.entries.get_mut(&id) else {
                return false;
            };
            if entry.flight.is_some()
                || entry.stale
                || entry.error.is_some()
                || !entry.output::<Infinite<Q>>().is_some_and(|output| {
                    std::ptr::eq(output.as_ref(), displayed) && output.has_next_page()
                })
            {
                return false;
            }
            entry.touch(Instant::now());
            let notify: Vec<_> = entry.observers.values().cloned().collect();
            self.inner
                .begin_as(&mut store, id, true, FetchKind::NextPage);
            notify
        };
        notify.iter().for_each(|observer| observer());
        true
    }

    /// Start fetching `query` if it is stale, and keep it.
    pub fn prefetch<Q: Query>(&self, query: Q) {
        let mut store = self.inner.lock();
        self.inner.sweep(&mut store, None);
        let id = self.inner.entry_id(&mut store, &query);
        let now = Instant::now();
        let entry = store.entries.get_mut(&id).expect("an entry made");
        entry.touch(now);
        if entry.is_stale(now) || entry.flight.is_some() {
            self.inner.begin(&mut store, id, true);
        }
    }

    /// What a view sees of `query` now; starts its first fetch, or the
    /// check of an invalidated entry.
    pub fn read<Q: Query>(&self, query: &Q) -> Fetched<Q::Output> {
        let mut store = self.inner.lock();
        self.inner.sweep(&mut store, None);
        let id = self.inner.entry_id(&mut store, query);
        let entry = store.entries.get_mut(&id).expect("an entry made");
        entry.touch(Instant::now());
        if entry.flight.is_none()
            && (entry.stale || (entry.output.is_none() && entry.error.is_none()))
        {
            self.inner.begin(&mut store, id, true);
        }
        let entry = store.entries.get_mut(&id).expect("an entry made");
        match entry.output::<Q>() {
            Some(output) => {
                let fetching = entry.flight.as_ref().map(|flight| flight.kind);
                entry.refresh_seen |= fetching.is_some();
                Fetched::Ready(Data {
                    output,
                    fetching,
                    error: entry.error.clone(),
                })
            }
            None => match (&entry.flight, &entry.error) {
                (None, Some(failure)) => Fetched::Failed(failure.error.clone()),
                _ => Fetched::Loading,
            },
        }
    }

    /// The output `query` holds now, starting nothing (TanStack's
    /// `getQueryData`).
    pub fn peek<Q: Query>(&self, query: &Q) -> Option<Arc<Q::Output>> {
        let store = self.inner.lock();
        let id = Inner::cached_id(&store, query)?;
        store.entries.get(&id)?.output::<Q>()
    }

    /// Use `query` until the observer drops: a stale entry is checked now
    /// (`refetch_on_use`), and `on_change` hears when what a view sees of
    /// it changes. It is called on the thread that changed it.
    pub fn observe<Q: Query>(
        &self,
        query: &Q,
        on_change: impl Fn() + Send + Sync + 'static,
    ) -> Observer {
        let mut store = self.inner.lock();
        self.inner.sweep(&mut store, None);
        let id = self.inner.entry_id(&mut store, query);
        store.next_observer += 1;
        let key = store.next_observer;
        let entry = store.entries.get_mut(&id).expect("an entry made");
        entry.observers.insert(key, Arc::new(on_change));
        if entry.options.refetch_on_use && entry.flight.is_none() && entry.is_stale(Instant::now())
        {
            self.inner.begin(&mut store, id, true);
        }
        let entry = store.entries.get_mut(&id).expect("an entry made");
        if let Interval::Every(every) = entry.options.refetch_interval
            && !entry.interval_running
        {
            entry.interval_running = true;
            self.inner.interval(id, every);
        }
        Observer {
            inner: Arc::downgrade(&self.inner),
            id,
            key,
        }
    }

    /// The id of `query`'s entry, made if missing.
    pub fn id<Q: Query>(&self, query: &Q) -> Id {
        let mut store = self.inner.lock();
        self.inner.entry_id(&mut store, query)
    }

    /// Mark `query` stale.
    pub fn invalidate<Q: Query>(&self, query: &Q) {
        self.invalidate_ids(|store| Inner::cached_id(store, query).into_iter().collect());
    }

    /// Clear this key's cached result and restart it for its current observers.
    /// An infinite query starts again at its initial page parameter.
    ///
    /// Waiters on any superseded fetch receive [`QueryReset`] in the error chain.
    pub fn reset<Q: Query>(&self, query: &Q) {
        let (retired, discarded, notify) = {
            let mut store = self.inner.lock();
            let Some(id) = Inner::cached_id(&store, query) else {
                return;
            };
            let entry = store.entries.get_mut(&id).expect("an indexed entry exists");
            let retired = entry.flight.take();
            let discarded = (entry.output.take(), entry.error.take());
            let weight = std::mem::take(&mut entry.weight);
            let deps = std::mem::take(&mut entry.deps);
            entry.sources.clear();
            entry.checked_at = None;
            entry.stale = true;
            entry.again = false;
            entry.refresh_seen = false;
            entry.touch(Instant::now());
            let mut notify: Vec<_> = entry.observers.values().cloned().collect();
            store.weight -= weight;
            store.waits.remove(&id);
            for (dep, _) in deps {
                if let Some(entry) = store.entries.get_mut(&dep) {
                    entry.dependents.remove(&id);
                }
            }
            let mut dependents: Vec<_> = store.entries[&id].dependents.iter().copied().collect();
            if let Some(flight) = &retired {
                // A first read of this key has a wait edge before it has a dependency edge.
                dependents.extend(store.waits.iter().filter_map(|(&from, edges)| {
                    edges
                        .iter()
                        .any(|(to, waited)| *to == id && Arc::ptr_eq(waited, flight))
                        .then_some(from)
                }));
            }
            if !notify.is_empty() {
                self.inner.begin(&mut store, id, true);
            }
            notify.extend(self.inner.invalidate(&mut store, dependents));
            (retired, discarded, notify)
        };
        if let Some(flight) = retired {
            flight.finish(Err(Arc::new(QueryReset.into())));
        }
        drop(discarded);
        notify.iter().for_each(|observer| observer());
    }

    /// Mark every query of type `Q` stale.
    pub fn invalidate_all<Q: Query>(&self) {
        self.invalidate_ids(|store| {
            Inner::index::<Q>(store)
                .into_iter()
                .flat_map(|index| index.values().copied())
                .collect()
        });
    }

    /// Mark the queries of type `Q` that match stale: the ones in use and
    /// what depends on them are checked now, the others when next asked
    /// for. The predicate runs outside the cache lock on a snapshot of keys.
    pub fn invalidate_where<Q: Query>(&self, matches: impl Fn(&Q) -> bool) {
        let keys: Vec<_> = {
            let store = self.inner.lock();
            Inner::index::<Q>(&store)
                .into_iter()
                .flat_map(|index| index.iter().map(|(query, &id)| (query.clone(), id)))
                .collect()
        };
        let ids = keys
            .into_iter()
            .filter(|(query, _)| matches(query))
            .map(|(_, id)| id)
            .collect();
        self.invalidate_ids(|_| ids);
    }

    fn invalidate_ids(&self, select: impl FnOnce(&Store) -> Vec<Id>) {
        let notify = {
            let mut store = self.inner.lock();
            let ids = select(&store);
            self.inner.invalidate(&mut store, ids)
        };
        notify.iter().for_each(|f| f());
    }

    /// The app's window was focused: check the stale entries in use that
    /// ask for it.
    pub fn focus(&self) {
        let mut store = self.inner.lock();
        let now = Instant::now();
        let due: Vec<Id> = store
            .entries
            .iter()
            .filter(|(_, e)| {
                e.options.refetch_on_focus
                    && !e.observers.is_empty()
                    && e.flight.is_none()
                    && e.is_stale(now)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in due {
            self.inner.begin(&mut store, id, true);
        }
    }

    /// How many entries are being fetched now (TanStack's `isFetching`).
    pub fn fetching(&self) -> usize {
        let store = self.inner.lock();
        store
            .entries
            .values()
            .filter(|e| e.flight.is_some())
            .count()
    }

    /// Hear each fetch that fails after its retries, once.
    pub fn set_on_error(&self, hook: impl Fn(&Failure) + Send + Sync + 'static) {
        *self
            .inner
            .on_error
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(hook));
    }
}

#[derive(Default)]
pub struct ClientBuilder {
    runtime: Option<Arc<dyn Runtime>>,
    handles: HashMap<TypeId, Arc<dyn Any + Send + Sync>>,
    defaults: Options,
    capacity: Option<u64>,
    on_error: Option<Hook>,
}

impl ClientBuilder {
    /// Run fetches on `runtime` (by default four threads of their own).
    pub fn runtime(mut self, runtime: impl Runtime) -> Self {
        self.runtime = Some(Arc::new(runtime));
        self
    }

    /// A handle fetches read with [`FetchCtx::get`].
    pub fn provide<T: Send + Sync + 'static>(mut self, handle: T) -> Self {
        self.handles.insert(TypeId::of::<T>(), Arc::new(handle));
        self
    }

    /// The client's defaults, over the library's.
    pub fn defaults(mut self, defaults: Options) -> Self {
        self.defaults = defaults;
        self
    }

    /// Keep entries no view uses up to this total weight.
    pub fn capacity(mut self, weight: u64) -> Self {
        self.capacity = Some(weight);
        self
    }

    /// Hear each fetch that fails after its retries, once.
    pub fn on_error(mut self, hook: impl Fn(&Failure) + Send + Sync + 'static) -> Self {
        self.on_error = Some(Arc::new(hook));
        self
    }

    pub fn build(self) -> Client {
        Client {
            inner: Arc::new(Inner {
                store: Mutex::default(),
                runtime: self.runtime.unwrap_or_else(default_runtime),
                handles: self.handles,
                defaults: self.defaults,
                capacity: self.capacity,
                on_error: Mutex::new(self.on_error),
            }),
        }
    }
}
