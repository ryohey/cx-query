use crate::prelude::*;
use crate::{Retry, block_on};
use std::collections::HashMap;
use std::future::Future;
use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Waker};
use std::time::Duration;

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
    paused: Option<async_channel::Receiver<()>>,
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

    async fn fetch_page(&self, ctx: &FetchCtx, param: &&'static str) -> anyhow::Result<Page> {
        let source = ctx.try_get::<Arc<Source>>()?;
        let key = (self.0, *param);
        source.calls.lock().unwrap().push(key);
        if *param == "paused"
            && let Some(paused) = &source.paused
        {
            paused.recv().await?;
        }
        source
            .pages
            .lock()
            .unwrap()
            .get(&key)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("page unavailable"))
    }

    fn get_next_page_param(&self, page: &Page, _: &&'static str) -> Option<&'static str> {
        page.next
    }

    fn max_pages(&self) -> Option<NonZeroUsize> {
        self.1
    }
}

fn client(source: Arc<Source>) -> Client {
    Client::builder()
        .provide(source)
        .defaults(Options {
            stale_time: Some(StaleTime::Never),
            retry: Some(Retry::NEVER),
            ..Options::INHERIT
        })
        .build()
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
    let feed = Feed(1, None);
    let key = Infinite(feed.clone());

    let initial = block_on(client.fetch_next_page(feed.clone())).unwrap();
    assert_eq!(values(&initial), ["first"]);
    assert!(initial.has_next_page());
    let (changed, updates) = std::sync::mpsc::channel();
    let _observer = client.observe(&key, move || changed.send(()).unwrap());

    let mut first = pin!(client.fetch_next_page(feed.clone()));
    let mut second = pin!(client.fetch_next_page(feed.clone()));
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
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(values(&first), ["first", "second"]);
    assert!(!first.has_next_page());
    let terminal = block_on(client.fetch_next_page(feed)).unwrap();
    assert!(Arc::ptr_eq(&first, &terminal));
    assert_eq!(*source.calls.lock().unwrap(), [(1, "start"), (1, "paused")]);
    updates.recv_timeout(Duration::from_secs(3)).unwrap();
}

#[test]
fn append_failure_preserves_pages_and_can_retry_the_same_cursor() {
    let source = Arc::new(Source::default());
    source.set(1, "start", "first", Some("second"));
    let client = client(source.clone());
    let feed = Feed(1, None);
    let key = Infinite(feed.clone());
    block_on(client.fetch(key.clone())).unwrap();
    assert!(block_on(client.fetch_next_page(feed.clone())).is_err());
    let Ready(data) = client.read(&key) else {
        panic!("a failed append must keep its pages")
    };
    assert_eq!(values(&data), ["first"]);
    assert!(data.next_page_error().is_some());
    assert!(data.has_next_page());
    assert!(!data.is_fetching_next_page());

    source.set(1, "second", "next", None);
    assert_eq!(
        values(&block_on(client.fetch_next_page(feed)).unwrap()),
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
    let feed = Feed(1, None);
    let key = Infinite(feed.clone());
    block_on(client.fetch(key.clone())).unwrap();
    block_on(client.fetch_next_page(feed.clone())).unwrap();
    block_on(client.fetch_next_page(feed.clone())).unwrap();
    source.set(1, "start", "new first", Some("new-2"));
    source.set(1, "new-2", "new second", None);
    source.calls.lock().unwrap().clear();

    client.invalidate(&key);
    let fresh = block_on(client.fetch_next_page(feed)).unwrap();
    assert_eq!(values(&fresh), ["new first", "new second"]);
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
    let feed = Feed(1, None);
    let key = Infinite(feed.clone());
    block_on(client.fetch_next_page(feed.clone())).unwrap();
    release.try_send(()).unwrap();
    block_on(client.fetch_next_page(feed.clone())).unwrap();
    source.calls.lock().unwrap().clear();
    client.invalidate(&key);

    let mut refresh = pin!(client.fetch(key.clone()));
    let mut next = pin!(client.fetch_next_page(feed.clone()));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(refresh.as_mut().poll(&mut cx).is_pending());
    assert!(next.as_mut().poll(&mut cx).is_pending());
    let Ready(data) = client.read(&key) else {
        panic!("the refresh keeps its old pages")
    };
    assert!(data.refreshing());
    assert!(!data.is_fetching_next_page());

    release.try_send(()).unwrap();
    let refreshed = block_on(refresh).unwrap();
    assert!(Arc::ptr_eq(&refreshed, &block_on(next).unwrap()));
    assert_eq!(values(&refreshed), ["first", "second"]);
    assert_eq!(*source.calls.lock().unwrap(), [(1, "start"), (1, "paused")]);
    assert_eq!(
        values(&block_on(client.fetch_next_page(feed)).unwrap()),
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
    let feed = Feed(1, NonZeroUsize::new(2));
    let key = Infinite(feed.clone());
    block_on(client.fetch_next_page(feed.clone())).unwrap();
    block_on(client.fetch_next_page(feed.clone())).unwrap();
    let data = block_on(client.fetch_next_page(feed)).unwrap();
    assert_eq!(values(&data), ["second", "third"]);
    assert!(!data.has_next_page());
    assert_eq!(
        values(&block_on(client.fetch_next_page(Feed(2, None))).unwrap()),
        ["another feed"]
    );

    source.calls.lock().unwrap().clear();
    client.invalidate(&key);
    let data = block_on(client.fetch(key)).unwrap();
    assert_eq!(values(&data), ["second", "third"]);
    assert_eq!(*source.calls.lock().unwrap(), [(1, "second"), (1, "third")]);
}
