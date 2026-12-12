#![cfg(all(target_arch = "wasm32", target_os = "unknown"))]

use cx_query::runtime::Runtime;
use cx_query_gpui::prelude::*;
use futures::channel::{mpsc, oneshot};
use futures::future::{Either, select};
use futures::{StreamExt, pin_mut};
use gpui::{AppContext, Application, Context, IntoElement, Render, Window, WindowOptions, div};
use gpui_platform_web::{WebBackendPreference, WebPlatform};
use std::rc::Rc;
use std::time::Duration;
use wasm_bindgen_test::*;

wasm_bindgen_test_configure!(run_in_browser);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Feed;

impl InfiniteQuery for Feed {
    type Page = u32;
    type PageParam = u32;

    fn initial_page_param(&self) -> u32 {
        1
    }

    async fn fetch_page(&self, _: &FetchContext, page: &u32) -> anyhow::Result<u32> {
        Ok(*page)
    }

    fn next_page_param(&self, _: &u32, page: &u32) -> Option<u32> {
        (*page == 1).then_some(2)
    }
}

struct FeedView(mpsc::UnboundedSender<Vec<u32>>);

impl Render for FeedView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        cx.with_queries(|cx| {
            if let Ready(data) = cx.query(Infinite(Feed)) {
                let _ = self.0.unbounded_send(data.pages().copied().collect());
            }
            div()
        })
    }
}

#[wasm_bindgen_test]
async fn appending_a_page_redraws_a_gpui_web_view() {
    let test = async {
        let platform = Rc::new(WebPlatform::new_with_backend(
            false,
            WebBackendPreference::WebGl,
        ));
        let (sender, mut rendered) = mpsc::unbounded();
        let (started, launched) = oneshot::channel();
        let app = Application::with_platform(platform).run_embedded(move |cx| {
            cx_query_gpui::init(cx, Client::new());
            let window = cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|_| FeedView(sender))
            });
            let _ = started.send(window);
        });
        let _window = launched
            .await
            .expect("GPUI started")
            .await
            .expect("opened a web window");

        assert_eq!(rendered.next().await.unwrap(), [1]);
        let append = app.update(|cx| cx.fetch_next_page(&Infinite(Feed)));
        assert!(matches!(append.await.unwrap(), NextPage::Appended(_)));
        while let Some(pages) = rendered.next().await {
            if pages == [1, 2] {
                return;
            }
        }
        panic!("the view was released before the appended page was drawn");
    };
    pin_mut!(test);
    let timeout = cx_query::runtime::Browser.sleep(Duration::from_secs(15));
    assert!(
        matches!(select(test, timeout).await, Either::Left(_)),
        "GPUI did not render both pages"
    );
}
