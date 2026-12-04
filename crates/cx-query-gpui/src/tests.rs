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
#[derive(Default)]
struct Board {
    shown: Option<u32>,
}

impl Render for Board {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let first = cx.query(Answer);
        let _second = cx.query(Answer);
        self.shown = first.data().map(|answer| **answer);
        div().child(format!("{:?}", self.shown))
    }
}

#[test]
fn a_view_is_drawn_again_when_its_query_is_in() {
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
    let (board, cx) = app.add_window_view(|_, _| Board::default());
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
}
