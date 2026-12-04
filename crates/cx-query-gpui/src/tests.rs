use super::*;
use cx_query::prelude::*;
use gpui::{IntoElement, ParentElement, Render, TestAppContext, div};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

static FETCHES: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Answer;

impl Query for Answer {
    type Output = u32;

    async fn fetch(&self, _: &FetchCtx) -> anyhow::Result<u32> {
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
        assert_eq!(client.fetching(), 0);
        assert!(
            cx.global::<Queries>()
                .views
                .values()
                .all(|asks| asks.observers.is_empty())
        );
    });
}
