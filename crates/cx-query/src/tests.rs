use crate::Retry;
use crate::error::CycleError;
use crate::prelude::*;
use crate::runtime::block_on;
use std::collections::HashMap;
use std::future::{Future, poll_fn};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ResetSource;

struct ResetGate {
    attempts: AtomicUsize,
    first_started: async_channel::Sender<()>,
    first_may_finish: async_channel::Receiver<()>,
}

impl Query for ResetSource {
    type Output = usize;

    async fn fetch(&self, ctx: &FetchContext) -> anyhow::Result<Self::Output> {
        let gate = ctx.try_get::<ResetGate>()?;
        let attempt = gate.attempts.fetch_add(1, Ordering::SeqCst) + 1;
        if attempt == 1 {
            gate.first_started.try_send(())?;
            gate.first_may_finish.recv().await?;
        }
        Ok(attempt)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct FirstDependent;

impl Query for FirstDependent {
    type Output = usize;

    async fn fetch(&self, ctx: &FetchContext) -> anyhow::Result<Self::Output> {
        Ok(*ctx.query(ResetSource).await?)
    }
}

#[test]
fn resetting_a_dependency_restarts_its_observed_first_reader() {
    let (first_started, started) = async_channel::bounded(1);
    let (finish, first_may_finish) = async_channel::bounded(1);
    let client = Client::builder()
        .provide(ResetGate {
            attempts: AtomicUsize::new(0),
            first_started,
            first_may_finish,
        })
        .build();
    let _observer = client.observe(&FirstDependent, || {});
    until("the parent is waiting on its first read", || {
        started.try_recv().is_ok()
    });
    client.reset(&ResetSource);
    until("the parent reads the replacement result", || {
        client.peek(&FirstDependent).as_deref() == Some(&2)
    });
    finish.try_send(()).unwrap();
}

/// Fetches counted by query.
#[derive(Clone, Default)]
struct Counts(Arc<Mutex<HashMap<String, usize>>>);

impl Counts {
    fn add(&self, query: &impl std::fmt::Debug) {
        *self
            .0
            .lock()
            .unwrap()
            .entry(format!("{query:?}"))
            .or_default() += 1;
    }

    fn of(&self, query: &impl std::fmt::Debug) -> usize {
        self.0
            .lock()
            .unwrap()
            .get(&format!("{query:?}"))
            .copied()
            .unwrap_or(0)
    }
}

fn client(counts: &Counts) -> Client {
    Client::builder()
        .provide(counts.clone())
        .defaults(
            Options::new()
                .stale_time(StaleTime::Never)
                .retry(Retry::times(2).backoff(Duration::from_millis(1), Duration::from_millis(4))),
        )
        .build()
}

/// Wait until `done` holds, or fail after a few seconds.
fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..2000 {
        if done() {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("timed out waiting until {what}");
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Slow(u32);

impl Query for Slow {
    type Output = u32;

    async fn fetch(&self, ctx: &FetchContext) -> anyhow::Result<u32> {
        ctx.get::<Counts>().add(self);
        std::thread::sleep(Duration::from_millis(30));
        Ok(self.0 * 2)
    }
}

#[test]
fn concurrent_callers_of_one_key_share_one_fetch() {
    let counts = Counts::default();
    let client = client(&counts);
    let callers: Vec<_> = (0..8)
        .map(|_| {
            let client = client.clone();
            std::thread::spawn(move || *block_on(client.fetch(Slow(21))).unwrap())
        })
        .collect();
    until("one fetch runs", || client.fetching_count() == 1);
    for caller in callers {
        assert_eq!(caller.join().unwrap(), 42);
    }
    assert_eq!(counts.of(&Slow(21)), 1);
    until("the fetch lands", || client.fetching_count() == 0);
    // Fresh until invalidated.
    block_on(client.fetch(Slow(21))).unwrap();
    assert_eq!(counts.of(&Slow(21)), 1);
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Name(u32);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Greeting(u32);

/// The names fetches read, by id.
#[derive(Clone, Default)]
struct Names(Arc<Mutex<HashMap<u32, String>>>);

impl Query for Name {
    type Output = String;

    async fn fetch(&self, ctx: &FetchContext) -> anyhow::Result<String> {
        ctx.get::<Counts>().add(self);
        let names = ctx.get::<Names>().0.lock().unwrap().clone();
        names
            .get(&self.0)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("no name {}", self.0))
    }

    fn same(old: &String, new: &String) -> bool {
        old == new
    }
}

impl Query for Greeting {
    type Output = String;

    async fn fetch(&self, ctx: &FetchContext) -> anyhow::Result<String> {
        ctx.get::<Counts>().add(self);
        let name = ctx.query(Name(self.0)).await?;
        ctx.depends_on(Source::fixed());
        Ok(format!("hello, {name}"))
    }
}

fn named(counts: &Counts, names: &Names) -> Client {
    Client::builder()
        .provide(counts.clone())
        .provide(names.clone())
        .defaults(
            Options::new()
                .stale_time(StaleTime::Never)
                .retry(Retry::NEVER),
        )
        .build()
}

#[test]
fn an_invalidation_reaches_dependents_and_stops_at_a_same_output() {
    let (counts, names) = (Counts::default(), Names::default());
    names.0.lock().unwrap().insert(1, "Ann".into());
    let client = named(&counts, &names);
    let heard = Arc::new(AtomicUsize::new(0));
    let ear = heard.clone();
    let _observer = client.observe(&Greeting(1), move || {
        ear.fetch_add(1, Ordering::SeqCst);
    });
    until("the greeting is in", || {
        client.read(&Greeting(1)).data().is_some()
    });
    assert_eq!(**client.read(&Greeting(1)).data().unwrap(), "hello, Ann");

    // The name is the same: the greeting is found current, not fetched.
    client.invalidate(&Name(1));
    until("the check ends", || {
        client
            .read(&Greeting(1))
            .data()
            .is_some_and(|d| !d.is_refreshing())
    });
    assert_eq!(counts.of(&Name(1)), 2);
    assert_eq!(counts.of(&Greeting(1)), 1);

    // A new name reaches the greeting and its view.
    names.0.lock().unwrap().insert(1, "Bea".into());
    let before = heard.load(Ordering::SeqCst);
    client.invalidate_all::<Name>();
    until("the new greeting is in", || {
        client
            .read(&Greeting(1))
            .data()
            .is_some_and(|d| **d == "hello, Bea")
    });
    assert_eq!(counts.of(&Greeting(1)), 2);
    until("the greeting observer is notified", || {
        heard.load(Ordering::SeqCst) > before
    });
}

#[test]
fn a_failed_dependency_fails_its_dependent_once_and_is_reported_once() {
    let (counts, names) = (Counts::default(), Names::default());
    let reports = Arc::new(Mutex::new(Vec::new()));
    let client = Client::builder()
        .provide(counts.clone())
        .provide(names.clone())
        .defaults(
            Options::new()
                .retry(Retry::times(2).backoff(Duration::from_millis(1), Duration::from_millis(1))),
        )
        .build();
    let heard = reports.clone();
    client.set_on_error(move |failure| heard.lock().unwrap().push(failure.query().to_owned()));
    let error = block_on(client.fetch(Greeting(7))).unwrap_err();
    assert!(format!("{error:#}").contains("no name 7"), "{error:#}");
    // The name retried itself; the greeting did not retry for it.
    assert_eq!(counts.of(&Name(7)), 3);
    assert_eq!(counts.of(&Greeting(7)), 1);
    until("the dependency failure is heard", || {
        !reports.lock().unwrap().is_empty()
    });
    assert_eq!(*reports.lock().unwrap(), vec!["Name(7)".to_string()]);
}

#[test]
fn a_failed_refresh_keeps_the_output_with_its_error() {
    let (counts, names) = (Counts::default(), Names::default());
    names.0.lock().unwrap().insert(2, "Cy".into());
    let client = named(&counts, &names);
    assert!(matches!(client.read(&Name(2)), Loading));
    until("the name is in", || client.read(&Name(2)).data().is_some());
    names.0.lock().unwrap().clear();
    client.invalidate(&Name(2));
    until("the refresh fails", || {
        client
            .read(&Name(2))
            .data()
            .is_some_and(|d| d.error().is_some())
    });
    let Ready(data) = client.read(&Name(2)) else {
        panic!("a failed refresh keeps the output");
    };
    assert_eq!(*data, "Cy");
    assert!(!data.is_refreshing());
    // With no output a failure is Failed.
    until("Name(3) fails", || {
        matches!(client.read(&Name(3)), Failed(_))
    });
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct FileText(PathBuf);

impl Query for FileText {
    type Output = String;

    async fn fetch(&self, ctx: &FetchContext) -> anyhow::Result<String> {
        ctx.get::<Counts>().add(self);
        ctx.depends_on(Source::file(&self.0));
        Ok(std::fs::read_to_string(&self.0)?)
    }
}

#[test]
fn a_check_fetches_only_when_a_source_moved() {
    let dir = std::env::temp_dir().join(format!("cx-query-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.txt");
    std::fs::write(&path, "one").unwrap();
    let counts = Counts::default();
    let client = client(&counts);
    let query = FileText(path.clone());
    assert_eq!(*block_on(client.fetch(query.clone())).unwrap(), "one");
    client.invalidate(&query);
    assert_eq!(*block_on(client.fetch(query.clone())).unwrap(), "one");
    assert_eq!(counts.of(&query), 1);
    std::fs::write(&path, "two!").unwrap();
    client.invalidate(&query);
    assert_eq!(*block_on(client.fetch(query.clone())).unwrap(), "two!");
    assert_eq!(counts.of(&query), 2);
    std::fs::remove_dir_all(&dir).ok();
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Loop {
    A,
    B,
}

impl Query for Loop {
    type Output = ();

    async fn fetch(&self, ctx: &FetchContext) -> anyhow::Result<()> {
        let other = match self {
            Loop::A => Loop::B,
            Loop::B => Loop::A,
        };
        ctx.query(other).await?;
        Ok(())
    }
}

#[test]
fn a_query_waiting_on_itself_fails_naming_the_chain() {
    let counts = Counts::default();
    let client = client(&counts);
    let error = block_on(client.fetch(Loop::A)).unwrap_err();
    let text = format!("{error:#}");
    assert!(text.contains("waits on itself"), "{text}");
    assert!(
        text.contains("A -> B -> A") || text.contains("B -> A -> B"),
        "{text}"
    );
    let _ = CycleError { chain: vec![] };
}

#[test]
fn entries_past_the_capacity_go_least_recently_used_first() {
    let counts = Counts::default();
    let client = Client::builder()
        .provide(counts.clone())
        .defaults(Options::new().stale_time(StaleTime::Never))
        .capacity(1)
        .build();
    block_on(client.fetch(Slow(1))).unwrap();
    block_on(client.fetch(Slow(2))).unwrap();
    block_on(client.fetch(Slow(2))).unwrap();
    block_on(client.fetch(Slow(1))).unwrap();
    assert_eq!(counts.of(&Slow(2)), 1);
    assert_eq!(counts.of(&Slow(1)), 2);
}

#[test]
fn options_take_the_nearer_level() {
    let query = Options::new().stale_time(StaleTime::After(Duration::from_secs(30)));
    let client = Options::new()
        .stale_time(StaleTime::Never)
        .gc_time(GcTime::Never);
    let all = query.over(client).resolve();
    assert_eq!(all.stale_time, StaleTime::After(Duration::from_secs(30)));
    assert_eq!(all.gc_time, GcTime::Never);
    assert!(all.refetch_on_focus);
    assert_eq!(all.retry, Retry::default());
    assert_eq!(Retry::NEVER.delay(3), Duration::ZERO);
    let retry = Retry::default();
    assert_eq!(retry.delay(0), Duration::from_secs(1));
    assert_eq!(retry.delay(9), Duration::from_secs(30));
}

#[test]
fn peek_starts_nothing_and_failures_say_whether_output_was_kept() {
    let (counts, names) = (Counts::default(), Names::default());
    let client = named(&counts, &names);
    let kept = Arc::new(Mutex::new(Vec::new()));
    let heard = kept.clone();
    client.set_on_error(move |failure| heard.lock().unwrap().push(failure.kept_output()));

    assert!(client.peek(&Name(1)).is_none());
    assert_eq!((counts.of(&Name(1)), client.fetching_count()), (0, 0));

    // A first fetch fails: nothing kept.
    assert!(block_on(client.fetch(Name(1))).is_err());
    until("the failure is heard", || kept.lock().unwrap().len() == 1);
    assert!(client.peek(&Name(1)).is_none());

    names.0.lock().unwrap().insert(1, "Ann".into());
    block_on(client.fetch(Name(1))).unwrap();
    assert_eq!(
        client.peek(&Name(1)).as_deref().map(String::as_str),
        Some("Ann")
    );

    // A refresh fails: the output stays.
    names.0.lock().unwrap().clear();
    client.invalidate(&Name(1));
    assert!(block_on(client.fetch(Name(1))).is_err());
    until("the failure is heard", || kept.lock().unwrap().len() == 2);
    assert_eq!(*kept.lock().unwrap(), [false, true]);
    assert_eq!(
        client.peek(&Name(1)).as_deref().map(String::as_str),
        Some("Ann")
    );
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Setup {
    Missing,
    Panics,
    Ready,
}

impl Query for Setup {
    type Output = ();

    async fn fetch(&self, ctx: &FetchContext) -> anyhow::Result<()> {
        match self {
            Self::Missing => {
                ctx.try_get::<u64>()?;
            }
            Self::Panics => {
                ctx.get::<u64>();
            }
            Self::Ready => {}
        }
        Ok(())
    }
}

#[test]
fn missing_handles_and_panics_finish_the_fetch() {
    let client = Client::builder()
        .runtime(crate::runtime::ThreadPool::new(1))
        .build();
    let observer = client.clone();
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let missing = block_on(client.fetch(Setup::Missing)).unwrap_err();
        let panic = block_on(client.fetch(Setup::Panics)).unwrap_err();
        send.send((missing, panic, block_on(client.fetch(Setup::Ready))))
            .unwrap();
    });
    let (missing, panic, next) = receive.recv_timeout(Duration::from_secs(5)).unwrap();
    let cause = missing
        .chain()
        .find_map(|cause| cause.downcast_ref::<crate::error::MissingHandleError>());
    assert_eq!(cause.unwrap().type_name(), "u64");
    assert!(
        panic
            .chain()
            .any(|cause| cause.is::<crate::error::PanicError>())
    );
    assert!(next.is_ok());
    assert_eq!(observer.fetching_count(), 0);
}

#[test]
fn eviction_leaves_a_completed_flights_result_available_to_its_waiter() {
    let counts = Counts::default();
    let client = Client::builder().provide(counts).capacity(0).build();
    let mut fetch = std::pin::pin!(client.fetch(Slow(21)));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(fetch.as_mut().poll(&mut cx).is_pending());
    until("the fetch has populated the cache", || {
        client.peek(&Slow(21)).is_some()
    });
    client.prefetch(Slow(7));
    assert!(client.peek(&Slow(21)).is_none());
    assert_eq!(*block_on(fetch).unwrap(), 42);
}

#[test]
fn invalidation_predicates_can_read_the_client() {
    let client = client(&Counts::default());
    block_on(client.fetch(Slow(1))).unwrap();
    let (done, completed) = mpsc::channel();
    std::thread::spawn(move || {
        client.invalidate_where(|key: &Slow| client.peek(key).is_some());
        done.send(()).unwrap();
    });
    completed.recv_timeout(Duration::from_secs(5)).unwrap();
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ChangingChild;

impl Query for ChangingChild {
    type Output = usize;

    async fn fetch(&self, ctx: &FetchContext) -> anyhow::Result<usize> {
        let counter = ctx.try_get::<AtomicUsize>()?;
        let value = counter.fetch_add(1, Ordering::SeqCst) + 1;
        anyhow::ensure!(value <= 10, "stop a runaway regression");
        Ok(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Parent;

impl Query for Parent {
    type Output = usize;

    async fn fetch(&self, ctx: &FetchContext) -> anyhow::Result<usize> {
        Ok(*ctx.query(ChangingChild).await?)
    }
}

#[test]
fn a_parent_does_not_refetch_for_a_child_update_it_already_read() {
    let client = Client::builder()
        .provide(AtomicUsize::new(0))
        .defaults(Options::new().retry(Retry::NEVER))
        .build();
    let _observer = client.observe(&Parent, || {});
    until("the parent has its first output", || {
        client.peek(&Parent).as_deref() == Some(&1)
    });
    client.invalidate(&Parent);
    until("the invalidation settles", || client.fetching_count() == 0);
    assert_eq!(client.peek(&Parent).as_deref(), Some(&2));
}

struct ParentGate {
    executions: AtomicUsize,
    read: async_channel::Sender<()>,
    finish: async_channel::Receiver<()>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct PausedParent;

impl Query for PausedParent {
    type Output = usize;

    async fn fetch(&self, ctx: &FetchContext) -> anyhow::Result<usize> {
        let value = ctx.query(ChangingChild).await?;
        let gate = ctx.try_get::<ParentGate>()?;
        if gate.executions.fetch_add(1, Ordering::SeqCst) == 1 {
            gate.read.send(()).await?;
            gate.finish.recv().await?;
        }
        Ok(*value)
    }
}

#[test]
fn an_in_flight_parent_checks_a_child_invalidated_after_it_read_it() {
    let (read, child_read) = async_channel::bounded(1);
    let (finish, may_finish) = async_channel::bounded(1);
    let client = Client::builder()
        .provide(AtomicUsize::new(0))
        .provide(ParentGate {
            executions: AtomicUsize::new(0),
            read,
            finish: may_finish,
        })
        .defaults(
            Options::new()
                .retry(Retry::NEVER)
                .stale_time(StaleTime::Never),
        )
        .build();
    let _observer = client.observe(&PausedParent, || {});
    until("the parent has its first output", || {
        client.peek(&PausedParent).as_deref() == Some(&1)
    });
    client.invalidate(&PausedParent);
    until("the parent has read the cached child", || {
        child_read.try_recv().is_ok()
    });
    client.invalidate(&ChangingChild);
    finish.try_send(()).unwrap();
    until("the invalidation settles", || client.fetching_count() == 0);
    assert_eq!(client.peek(&PausedParent).as_deref(), Some(&2));
}

struct DependencyGates {
    dropped_child_wait: async_channel::Sender<()>,
    child_may_query_parent: async_channel::Receiver<()>,
    child_polled_parent: async_channel::Sender<()>,
    parent_may_finish: async_channel::Receiver<()>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum GateQuery {
    Parent,
    Child,
}

impl Query for GateQuery {
    type Output = u32;

    async fn fetch(&self, ctx: &FetchContext) -> anyhow::Result<u32> {
        let gates = ctx.try_get::<DependencyGates>()?;
        match self {
            Self::Parent => {
                let mut child = Box::pin(ctx.query(Self::Child));
                poll_fn(|cx| {
                    assert!(child.as_mut().poll(cx).is_pending());
                    Poll::Ready(())
                })
                .await;
                drop(child);
                gates.dropped_child_wait.send(()).await?;
                gates.parent_may_finish.recv().await?;
                Ok(41)
            }
            Self::Child => {
                gates.child_may_query_parent.recv().await?;
                let mut parent = std::pin::pin!(ctx.query(Self::Parent));
                let first_poll = poll_fn(|cx| Poll::Ready(parent.as_mut().poll(cx))).await;
                gates.child_polled_parent.send(()).await?;
                let value = match first_poll {
                    Poll::Ready(value) => value?,
                    Poll::Pending => parent.await?,
                };
                Ok(*value + 1)
            }
        }
    }
}

#[test]
fn a_dropped_dependency_wait_is_not_a_cycle() {
    let (dropped_child_wait, dropped) = async_channel::bounded(1);
    let (query_parent, child_may_query_parent) = async_channel::bounded(1);
    let (child_polled_parent, polled_parent) = async_channel::bounded(1);
    let (finish_parent, parent_may_finish) = async_channel::bounded(1);
    let client = Client::builder()
        .defaults(Options::new().retry(Retry::NEVER))
        .provide(DependencyGates {
            dropped_child_wait,
            child_may_query_parent,
            child_polled_parent,
            parent_may_finish,
        })
        .build();
    let mut cx = Context::from_waker(Waker::noop());
    let mut child = std::pin::pin!(client.fetch(GateQuery::Child));
    let mut parent = std::pin::pin!(client.fetch(GateQuery::Parent));
    assert!(child.as_mut().poll(&mut cx).is_pending());
    assert!(parent.as_mut().poll(&mut cx).is_pending());
    until("the parent drops its wait on the child", || {
        dropped.try_recv().is_ok()
    });
    query_parent.try_send(()).unwrap();
    until("the child polls its wait on the parent", || {
        polled_parent.try_recv().is_ok()
    });
    finish_parent.try_send(()).unwrap();
    assert_eq!(*block_on(parent).unwrap(), 41);
    assert_eq!(*block_on(child).unwrap(), 42);
}

#[test]
fn a_set_output_is_read_superseding_a_fetch_and_can_be_put_back() {
    let (first_started, started) = async_channel::bounded(1);
    let (finish, first_may_finish) = async_channel::bounded(1);
    let client = Client::builder()
        .provide(ResetGate {
            attempts: AtomicUsize::new(0),
            first_started,
            first_may_finish,
        })
        .build();
    let seen = Arc::new(AtomicUsize::new(0));
    let heard = seen.clone();
    let _observer = client.observe(&ResetSource, move || {
        heard.fetch_add(1, Ordering::SeqCst);
    });
    until("the first fetch is running", || started.try_recv().is_ok());
    let mut waiter = Box::pin(client.fetch(ResetSource));
    let mut poll = Context::from_waker(Waker::noop());
    assert!(
        waiter.as_mut().poll(&mut poll).is_pending(),
        "joins the fetch"
    );
    assert_eq!(client.set(&ResetSource, 10), None);
    assert_eq!(*block_on(waiter).unwrap(), 10);
    assert!(seen.load(Ordering::SeqCst) >= 1);
    // The superseded fetch lands on nothing.
    finish.try_send(()).unwrap();
    assert_eq!(client.peek(&ResetSource).as_deref(), Some(&10));
    assert_eq!(client.set(&ResetSource, 11).as_deref(), Some(&10));
    assert_eq!(client.peek(&FirstDependent), None);
    let mut all = client.peek_all::<ResetSource>();
    assert_eq!(all.len(), 1);
    assert_eq!(*all.pop().unwrap().1, 11);
}

#[test]
fn reset_all_clears_every_key_of_a_type() {
    let counts = Counts::default();
    let client = client(&counts);
    let names = [Slow(1), Slow(2)];
    let _observers: Vec<_> = names.iter().map(|q| client.observe(q, || {})).collect();
    until("both are fetched", || {
        names.iter().all(|q| client.peek(q).is_some())
    });
    client.reset_all::<Slow>();
    until("both are fetched again", || {
        names
            .iter()
            .all(|q| counts.of(q) == 2 && client.peek(q).is_some())
    });
}
