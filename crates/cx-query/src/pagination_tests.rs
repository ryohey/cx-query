use crate::error::ResetError;
use crate::prelude::*;
use crate::runtime::{ThreadPool, block_on};
use crate::{ClientBuilder, Retry};
use std::collections::HashMap;
use std::future::Future;
use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Waker};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Feed(u8, Option<NonZeroUsize>);

#[derive(Clone)]
struct Page {
    value: &'static str,
    next: Option<&'static str>,
}

#[derive(Default)]
struct Source {
    pages: Mutex<HashMap<(u8, &'static str), Page>>,
    calls: Mutex<Vec<(u8, &'static str)>>,
    fail_once: Mutex<Option<(u8, &'static str)>>,
    paused: Option<async_channel::Receiver<()>>,
    resumed: Option<async_channel::Sender<()>>,
}

impl Source {
    fn set(&self, feed: u8, cursor: &'static str, value: &'static str, next: Option<&'static str>) {
        self.pages
            .lock()
            .unwrap()
            .insert((feed, cursor), Page { value, next });
    }
}

impl InfiniteQuery for Feed {
    type Page = Page;
    type PageParam = &'static str;

    fn initial_page_param(&self) -> &'static str {
        "start"
    }

    async fn fetch_page(&self, ctx: &FetchContext, param: &&'static str) -> anyhow::Result<Page> {
        let source = ctx.try_get::<Arc<Source>>()?;
        let key = (self.0, *param);
        source.calls.lock().unwrap().push(key);
        {
            let mut fail_once = source.fail_once.lock().unwrap();
            if *fail_once == Some(key) {
                *fail_once = None;
                anyhow::bail!("transient page failure");
            }
        }
        if *param == "paused"
            && let Some(paused) = &source.paused
        {
            paused.recv().await?;
            if let Some(resumed) = &source.resumed {
                resumed.try_send(())?;
            }
        }
        source
            .pages
            .lock()
            .unwrap()
            .get(&key)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("page unavailable"))
    }

    fn next_page_param(&self, page: &Page, _: &&'static str) -> Option<&'static str> {
        page.next
    }

    fn max_pages(&self) -> Option<NonZeroUsize> {
        self.1
    }
}

fn client(source: Arc<Source>) -> Client {
    builder(source).build()
}

fn builder(source: Arc<Source>) -> ClientBuilder {
    Client::builder().provide(source).defaults(Options {
        stale_time: Some(StaleTime::Never),
        retry: Some(Retry::NEVER),
        ..Options::INHERIT
    })
}

fn until(mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !check() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the page request"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn values(data: &InfiniteData<Page, &'static str>) -> Vec<&'static str> {
    data.pages().map(|page| page.value).collect()
}

#[test]
fn concurrent_next_page_requests_share_one_append() {
    let (release, paused) = async_channel::bounded(1);
    let source = Arc::new(Source {
        paused: Some(paused),
        ..Source::default()
    });
    source.set(1, "start", "first", Some("paused"));
    source.set(1, "paused", "second", None);
    let client = client(source.clone());
    let key = Infinite(Feed(1, None));

    let initial = block_on(client.fetch_next_page(&key)).unwrap();
    assert!(matches!(initial, NextPage::Loaded(_)));
    assert_eq!(values(initial.data()), ["first"]);
    assert!(initial.data().has_next_page());
    let (changed, updates) = std::sync::mpsc::channel();
    let _observer = client.observe(&key, move || changed.send(()).unwrap());

    let mut first = pin!(client.fetch_next_page(&key));
    let mut second = pin!(client.fetch_next_page(&key));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(first.as_mut().poll(&mut cx).is_pending());
    updates.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(second.as_mut().poll(&mut cx).is_pending());
    let Ready(data) = client.read(&key) else {
        panic!("the first page remains visible")
    };
    assert_eq!(values(&data), ["first"]);
    assert!(data.is_fetching_next_page());

    release.try_send(()).unwrap();
    let first = block_on(first).unwrap();
    let second = block_on(second).unwrap();
    assert!(matches!(first, NextPage::Appended(_)));
    assert!(matches!(second, NextPage::Appended(_)));
    assert!(Arc::ptr_eq(first.data(), second.data()));
    assert_eq!(values(first.data()), ["first", "second"]);
    assert!(!first.data().has_next_page());
    let terminal = block_on(client.fetch_next_page(&key)).unwrap();
    assert!(matches!(terminal, NextPage::End(_)));
    assert!(Arc::ptr_eq(first.data(), terminal.data()));
    assert_eq!(*source.calls.lock().unwrap(), [(1, "start"), (1, "paused")]);
    updates.recv_timeout(Duration::from_secs(3)).unwrap();
}

#[test]
fn append_failure_preserves_pages_and_can_retry_the_same_cursor() {
    let source = Arc::new(Source::default());
    source.set(1, "start", "first", Some("second"));
    let client = client(source.clone());
    let key = Infinite(Feed(1, None));
    block_on(client.fetch(key.clone())).unwrap();
    assert!(block_on(client.fetch_next_page(&key)).is_err());
    let Ready(data) = client.read(&key) else {
        panic!("a failed append must keep its pages")
    };
    assert_eq!(values(&data), ["first"]);
    assert!(data.next_page_error().is_some());
    assert!(data.has_next_page());
    assert!(!data.is_fetching_next_page());

    source.set(1, "second", "next", None);
    assert!(!client.request_next_page(&key, &data));
    assert_eq!(
        values(block_on(client.fetch_next_page(&key)).unwrap().data()),
        ["first", "next"]
    );
    let Ready(data) = client.read(&key) else {
        panic!("the retry succeeded")
    };
    assert!(data.next_page_error().is_none());
}

#[test]
fn invalidation_refreshes_from_the_first_page_using_new_cursors() {
    let source = Arc::new(Source::default());
    source.set(1, "start", "old first", Some("old-2"));
    source.set(1, "old-2", "old second", Some("old-3"));
    source.set(1, "old-3", "old third", None);
    let client = client(source.clone());
    let key = Infinite(Feed(1, None));
    block_on(client.fetch(key.clone())).unwrap();
    block_on(client.fetch_next_page(&key)).unwrap();
    block_on(client.fetch_next_page(&key)).unwrap();
    source.set(1, "start", "new first", Some("new-2"));
    source.set(1, "new-2", "new second", None);
    source.calls.lock().unwrap().clear();

    client.invalidate(&key);
    let fresh = block_on(client.fetch_next_page(&key)).unwrap();
    assert!(matches!(fresh, NextPage::Refreshed(_)));
    let fresh = fresh.data();
    assert_eq!(values(fresh), ["new first", "new second"]);
    assert_eq!(
        fresh.page_params().copied().collect::<Vec<_>>(),
        ["start", "new-2"]
    );
    assert_eq!(*source.calls.lock().unwrap(), [(1, "start"), (1, "new-2")]);
    assert!(!fresh.has_next_page());
}

#[test]
fn a_next_page_request_joins_an_in_flight_refresh() {
    let (release, paused) = async_channel::bounded(1);
    let source = Arc::new(Source {
        paused: Some(paused),
        ..Source::default()
    });
    source.set(1, "start", "first", Some("paused"));
    source.set(1, "paused", "second", Some("third"));
    source.set(1, "third", "third", None);
    let client = client(source.clone());
    let key = Infinite(Feed(1, None));
    block_on(client.fetch_next_page(&key)).unwrap();
    release.try_send(()).unwrap();
    block_on(client.fetch_next_page(&key)).unwrap();
    source.calls.lock().unwrap().clear();
    client.invalidate(&key);

    let mut refresh = pin!(client.fetch(key.clone()));
    let mut next = pin!(client.fetch_next_page(&key));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(refresh.as_mut().poll(&mut cx).is_pending());
    assert!(next.as_mut().poll(&mut cx).is_pending());
    let Ready(data) = client.read(&key) else {
        panic!("the refresh keeps its old pages")
    };
    assert!(data.is_refreshing());
    assert!(!data.is_fetching_next_page());
    assert!(!client.request_next_page(&key, &data));

    release.try_send(()).unwrap();
    let refreshed = block_on(refresh).unwrap();
    let next = block_on(next).unwrap();
    assert!(matches!(next, NextPage::Refreshed(_)));
    assert!(Arc::ptr_eq(&refreshed, next.data()));
    assert_eq!(values(&refreshed), ["first", "second"]);
    assert_eq!(*source.calls.lock().unwrap(), [(1, "start"), (1, "paused")]);
    assert_eq!(
        values(block_on(client.fetch_next_page(&key)).unwrap().data()),
        ["first", "second", "third"]
    );
}

#[test]
fn page_limits_and_repeated_cursors_are_scoped_to_the_list_key() {
    let source = Arc::new(Source::default());
    source.set(1, "start", "first", Some("second"));
    source.set(1, "second", "second", Some("third"));
    source.set(1, "third", "third", Some("third"));
    source.set(2, "start", "another feed", None);
    let client = client(source.clone());
    let key = Infinite(Feed(1, NonZeroUsize::new(2)));
    block_on(client.fetch_next_page(&key)).unwrap();
    block_on(client.fetch_next_page(&key)).unwrap();
    let data = block_on(client.fetch_next_page(&key)).unwrap();
    assert_eq!(values(data.data()), ["second", "third"]);
    assert!(!data.data().has_next_page());
    assert_eq!(
        values(
            block_on(client.fetch_next_page(&Infinite(Feed(2, None))))
                .unwrap()
                .data()
        ),
        ["another feed"]
    );

    source.calls.lock().unwrap().clear();
    client.invalidate(&key);
    let data = block_on(client.fetch(key.clone())).unwrap();
    assert_eq!(values(&data), ["second", "third"]);
    assert_eq!(*source.calls.lock().unwrap(), [(1, "second"), (1, "third")]);

    let id = client.query_id(&key);
    client.reset(&key);
    assert_eq!(client.query_id(&key), id);
    assert!(client.peek(&key).is_none());
    let reset = block_on(client.fetch_next_page(&key)).unwrap();
    assert!(matches!(reset, NextPage::Loaded(_)));
    assert_eq!(values(reset.data()), ["first"]);
}

#[test]
fn capacity_keeps_the_list_being_extended_and_can_evict_other_lists() {
    let source = Arc::new(Source::default());
    source.set(1, "start", "first", Some("second"));
    source.set(1, "second", "second", Some("third"));
    source.set(1, "third", "third", None);
    source.set(2, "start", "other", None);
    let client = builder(source).capacity(1).build();
    let key = Infinite(Feed(1, None));
    let other = Infinite(Feed(2, None));
    block_on(client.fetch(other.clone())).unwrap();
    block_on(client.fetch_next_page(&key)).unwrap();

    for expected in [&["first", "second"][..], &["first", "second", "third"][..]] {
        let data = block_on(client.fetch_next_page(&key)).unwrap();
        assert_eq!(values(data.data()), expected);
    }
    assert!(client.peek(&other).is_none());
}

#[test]
fn refresh_retry_resumes_at_the_failed_page() {
    let source = Arc::new(Source::default());
    source.set(1, "start", "first", Some("second"));
    source.set(1, "second", "second", Some("third"));
    source.set(1, "third", "third", None);
    let client = builder(source.clone())
        .defaults(Options {
            retry: Some(Retry {
                times: 1,
                first: Duration::ZERO,
                most: Duration::ZERO,
            }),
            stale_time: Some(StaleTime::Never),
            ..Options::INHERIT
        })
        .build();
    let key = Infinite(Feed(1, None));
    for _ in 0..3 {
        block_on(client.fetch_next_page(&key)).unwrap();
    }
    source.calls.lock().unwrap().clear();
    *source.fail_once.lock().unwrap() = Some((1, "second"));
    client.invalidate(&key);
    let data = block_on(client.fetch(key)).unwrap();
    assert_eq!(values(&data), ["first", "second", "third"]);
    assert_eq!(
        *source.calls.lock().unwrap(),
        [(1, "start"), (1, "second"), (1, "second"), (1, "third")]
    );
}

#[test]
fn automatic_append_checks_the_displayed_snapshot_and_current_flight() {
    let (release, paused) = async_channel::bounded(1);
    let source = Arc::new(Source {
        paused: Some(paused),
        ..Source::default()
    });
    source.set(1, "start", "first", Some("paused"));
    source.set(1, "paused", "second", Some("third"));
    source.set(1, "third", "third", None);
    let client = builder(source).capacity(1).build();
    let key = Infinite(Feed(1, None));
    let first = block_on(client.fetch(key.clone())).unwrap();
    assert!(client.request_next_page(&key, &first));
    assert!(!client.request_next_page(&key, &first));
    release.try_send(()).unwrap();
    until(|| client.fetching_count() == 0);
    // The old event cannot append the third page, even though the flight is idle.
    assert!(!client.request_next_page(&key, &first));
    let next = client.peek(&key).unwrap();
    assert!(client.request_next_page(&key, &next));
    until(|| client.fetching_count() == 0);
    assert_eq!(
        values(&client.peek(&key).unwrap()),
        ["first", "second", "third"]
    );
}

#[test]
fn reset_keeps_the_observer_and_rejects_a_late_append() {
    let (release, paused) = async_channel::bounded(1);
    let (resumed, old_page_returned) = async_channel::bounded(1);
    let source = Arc::new(Source {
        paused: Some(paused),
        resumed: Some(resumed),
        ..Source::default()
    });
    source.set(1, "start", "first", Some("paused"));
    source.set(1, "paused", "obsolete second", None);
    source.set(2, "start", "worker barrier", None);
    let client = builder(source.clone()).runtime(ThreadPool::new(1)).build();
    let key = Infinite(Feed(1, None));
    block_on(client.fetch(key.clone())).unwrap();
    let (changed, updates) = std::sync::mpsc::channel();
    let observer = client.observe(&key, move || {
        let _ = changed.send(());
    });
    let mut old = pin!(client.fetch_next_page(&key));
    assert!(
        old.as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    until(|| source.calls.lock().unwrap().contains(&(1, "paused")));
    updates.recv_timeout(Duration::from_secs(5)).unwrap();

    source.set(1, "start", "new first", None);
    client.reset(&key);
    let Err(error) = block_on(old) else {
        panic!("the old fetch was superseded")
    };
    assert!(error.chain().any(|cause| cause.is::<ResetError>()));
    assert_eq!(client.query_id(&key), observer.id());
    updates.recv_timeout(Duration::from_secs(5)).unwrap();
    until(|| {
        client
            .peek(&key)
            .is_some_and(|value| values(&value) == ["new first"])
    });

    release.try_send(()).unwrap();
    until(|| old_page_returned.try_recv().is_ok());
    // A later job on the same worker runs after the obsolete result was handled.
    block_on(client.fetch(Infinite(Feed(2, None)))).unwrap();
    assert_eq!(values(&client.peek(&key).unwrap()), ["new first"]);
}
