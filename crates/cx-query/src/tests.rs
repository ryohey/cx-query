use crate::prelude::*;
use crate::{Cycle, Retry, block_on};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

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
        .defaults(Options {
            stale_time: Some(StaleTime::Never),
            retry: Some(Retry {
                times: 2,
                first: Duration::from_millis(1),
                most: Duration::from_millis(4),
            }),
            ..Options::INHERIT
        })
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

    async fn fetch(&self, ctx: &FetchCtx) -> anyhow::Result<u32> {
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
    until("one fetch runs", || client.fetching() == 1);
    for caller in callers {
        assert_eq!(caller.join().unwrap(), 42);
    }
    assert_eq!(counts.of(&Slow(21)), 1);
    until("the fetch lands", || client.fetching() == 0);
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

    async fn fetch(&self, ctx: &FetchCtx) -> anyhow::Result<String> {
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

    async fn fetch(&self, ctx: &FetchCtx) -> anyhow::Result<String> {
        ctx.get::<Counts>().add(self);
        let name = ctx.query(Name(self.0)).await?;
        ctx.depends_on(Revision::fixed());
        Ok(format!("hello, {name}"))
    }
}

fn named(counts: &Counts, names: &Names) -> Client {
    Client::builder()
        .provide(counts.clone())
        .provide(names.clone())
        .defaults(Options {
            stale_time: Some(StaleTime::Never),
            retry: Some(Retry::NEVER),
            ..Options::INHERIT
        })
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
            .is_some_and(|d| !d.refreshing())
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
        .defaults(Options {
            retry: Some(Retry {
                times: 2,
                first: Duration::from_millis(1),
                most: Duration::from_millis(1),
            }),
            ..Options::INHERIT
        })
        .build();
    let heard = reports.clone();
    client.set_on_error(move |failure| heard.lock().unwrap().push(failure.query.clone()));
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
    assert!(!data.refreshing());
    // With no output a failure is Failed.
    until("Name(3) fails", || {
        matches!(client.read(&Name(3)), Failed(_))
    });
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct FileText(PathBuf);

impl Query for FileText {
    type Output = String;

    async fn fetch(&self, ctx: &FetchCtx) -> anyhow::Result<String> {
        ctx.get::<Counts>().add(self);
        ctx.depends_on(Revision::file(&self.0));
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

    async fn fetch(&self, ctx: &FetchCtx) -> anyhow::Result<()> {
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
    let _ = Cycle { chain: vec![] };
}

#[test]
fn entries_past_the_capacity_go_least_recently_used_first() {
    let counts = Counts::default();
    let client = Client::builder()
        .provide(counts.clone())
        .defaults(Options {
            stale_time: Some(StaleTime::Never),
            ..Options::INHERIT
        })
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
    let query = Options {
        stale_time: Some(StaleTime::After(Duration::from_secs(30))),
        ..Options::INHERIT
    };
    let client = Options {
        stale_time: Some(StaleTime::Never),
        gc_time: Some(GcTime::Never),
        ..Options::INHERIT
    };
    let all = query.over(client).over(Options::LIBRARY);
    assert_eq!(
        all.stale_time,
        Some(StaleTime::After(Duration::from_secs(30)))
    );
    assert_eq!(all.gc_time, Some(GcTime::Never));
    assert_eq!(all.refetch_on_focus, Some(true));
    assert_eq!(Retry::NEVER.delay(3), Duration::ZERO);
}

#[test]
fn peek_starts_nothing_and_failures_say_whether_output_was_kept() {
    let (counts, names) = (Counts::default(), Names::default());
    let client = named(&counts, &names);
    let kept = Arc::new(Mutex::new(Vec::new()));
    let heard = kept.clone();
    client.set_on_error(move |failure| heard.lock().unwrap().push(failure.kept_output));

    assert!(client.peek(&Name(1)).is_none());
    assert_eq!((counts.of(&Name(1)), client.fetching()), (0, 0));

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

    async fn fetch(&self, ctx: &FetchCtx) -> anyhow::Result<()> {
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
    let client = Client::builder().runtime(crate::Threads::new(1)).build();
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
        .find_map(|cause| cause.downcast_ref::<crate::MissingDependency>());
    assert_eq!(cause.unwrap().type_name(), "u64");
    assert!(
        panic
            .chain()
            .any(|cause| cause.is::<crate::FetchPanicked>())
    );
    assert!(next.is_ok());
    assert_eq!(observer.fetching(), 0);
}
