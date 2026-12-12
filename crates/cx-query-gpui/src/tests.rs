use super::*;
use cx_query::prelude::*;
use futures::channel::oneshot;
use gpui::{IntoElement, ParentElement, Render, TestAppContext, div};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

static FETCHES: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Answer;

impl Query for Answer {
    type Output = u32;

    async fn fetch(&self, _: &FetchContext) -> anyhow::Result<u32> {
        FETCHES.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(10));
        Ok(42)
    }
}

/// Shows the answer twice: one fetch, one observer.
struct Board {
    show_answer: bool,
    shown: Option<u32>,
}

impl Render for Board {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        cx.with_queries(|cx| {
            self.shown = if self.show_answer {
                let first = cx.query(Answer);
                let _second = cx.query(Answer);
                first.data().map(|answer| **answer)
            } else {
                None
            };
            div().child(format!("{:?}", self.shown))
        })
    }
}

#[test]
fn a_view_observes_only_the_queries_used_in_its_latest_render() {
    let mut app = TestAppContext::single();
    app.executor().allow_parking();
    app.update(|cx| {
        init(
            cx,
            Client::builder()
                .defaults(Options {
                    stale_time: Some(StaleTime::Never),
                    ..Options::INHERIT
                })
                .build(),
        )
    });
    let (board, cx) = app.add_window_view(|_, _| Board {
        show_answer: true,
        shown: None,
    });
    for _ in 0..500 {
        cx.run_until_parked();
        if cx.update(|_, cx| board.read(cx).shown).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(cx.update(|_, cx| board.read(cx).shown), Some(42));
    assert_eq!(FETCHES.load(Ordering::SeqCst), 1);
    let observers = cx.update(|_, cx| {
        cx.global::<Queries>()
            .views
            .values()
            .map(|asks| asks.observers.len())
            .sum::<usize>()
    });
    assert_eq!(observers, 1);

    cx.update(|_, cx| {
        board.update(cx, |board, cx| {
            board.show_answer = false;
            cx.notify();
        })
    });
    cx.run_until_parked();
    assert_eq!(cx.update(|_, cx| board.read(cx).shown), None);
    cx.update(|_, cx| {
        let client = client(cx);
        client.invalidate(&Answer);
        assert_eq!(client.fetching_count(), 0);
        assert!(
            cx.global::<Queries>()
                .views
                .values()
                .all(|asks| asks.observers.is_empty())
        );
    });
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct NumberedFeed;

impl InfiniteQuery for NumberedFeed {
    type Page = u32;
    type PageParam = u32;

    fn initial_page_param(&self) -> u32 {
        1
    }

    async fn fetch_page(&self, _: &FetchContext, page: &u32) -> anyhow::Result<u32> {
        Ok(*page)
    }

    fn next_page_param(&self, _: &u32, page: &u32) -> Option<u32> {
        (*page < 2).then(|| page + 1)
    }
}

#[derive(Default)]
struct FeedView {
    pages: Vec<u32>,
}

impl Render for FeedView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        cx.with_queries(|cx| {
            if let Ready(data) = cx.infinite_query(&Infinite(NumberedFeed)) {
                self.pages = data.pages().copied().collect();
            }
            div().child(format!("{:?}", self.pages))
        })
    }
}

#[test]
fn appending_from_gpui_redraws_the_observing_view() {
    let mut app = TestAppContext::single();
    app.executor().allow_parking();
    app.update(|cx| init(cx, Client::builder().build()));
    let (view, cx) = app.add_window_view(|_, _| FeedView::default());
    for expected in [&[1][..], &[1, 2][..]] {
        if expected.len() == 2 {
            cx.update(|_, cx| cx.fetch_next_page(&Infinite(NumberedFeed)).detach());
        }
        for _ in 0..500 {
            cx.run_until_parked();
            if cx.update(|_, cx| view.read(cx).pages == expected) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(cx.update(|_, cx| view.read(cx).pages.clone()), expected);
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct PageKey(u8, u8);

struct PageGates(std::sync::Mutex<HashMap<PageKey, oneshot::Receiver<()>>>);

impl Query for PageKey {
    type Output = (u8, u8);

    async fn fetch(&self, ctx: &FetchContext) -> anyhow::Result<Self::Output> {
        let gate = ctx.try_get::<PageGates>()?.0.lock().unwrap().remove(self);
        if let Some(gate) = gate {
            gate.await?;
        }
        Ok((self.0, self.1))
    }
}

type DisplayedPage = Option<((u8, u8), bool)>;

struct PagedView {
    page: PageKey,
    displayed: DisplayedPage,
}

impl Render for PagedView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        cx.with_queries(|cx| {
            self.displayed = match cx.query_with_previous("results", self.page.0, self.page.clone())
            {
                WithPrevious::Ready(data) => Some((*data, false)),
                WithPrevious::Placeholder(old) => Some((*old, true)),
                WithPrevious::Loading => None,
                WithPrevious::Failed(error) => panic!("unexpected page error: {error:#}"),
            };
            div()
        })
    }
}

fn wait_until(mut condition: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for a render"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn previous_page_is_a_placeholder_only_within_the_same_view_group() {
    let (release_same, same_group) = oneshot::channel();
    let (release_other, other_group) = oneshot::channel();
    let client = Client::builder()
        .provide(PageGates(std::sync::Mutex::new(HashMap::from([
            (PageKey(1, 2), same_group),
            (PageKey(2, 1), other_group),
        ]))))
        .build();
    let mut app = TestAppContext::single();
    app.executor().allow_parking();
    app.update(|cx| init(cx, client.clone()));
    let (view, cx) = app.add_window_view(|_, _| PagedView {
        page: PageKey(1, 1),
        displayed: None,
    });
    wait_until(|| {
        cx.run_until_parked();
        cx.update(|_, cx| view.read(cx).displayed) == Some(((1, 1), false))
    });

    for (key, pending, release) in [
        (PageKey(1, 2), Some(((1, 1), true)), release_same),
        (PageKey(2, 1), None, release_other),
    ] {
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.page = key.clone();
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| view.read(cx).displayed), pending);
        assert!(client.peek(&key).is_none());
        release.send(()).unwrap();
        wait_until(|| {
            cx.run_until_parked();
            cx.update(|_, cx| view.read(cx).displayed) == Some(((key.0, key.1), false))
        });
    }
}
