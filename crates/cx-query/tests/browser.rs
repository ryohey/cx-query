#![cfg(all(target_arch = "wasm32", target_os = "unknown"))]

use cx_query::Retry;
use cx_query::prelude::*;
use cx_query::runtime::Browser;
use serde::Deserialize;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use wasm_bindgen_test::*;

wasm_bindgen_test_configure!(run_in_browser);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Feed;

#[derive(Deserialize)]
struct Page {
    item: u32,
    next: Option<u32>,
}

impl InfiniteQuery for Feed {
    type Page = Page;
    type PageParam = u32;

    fn initial_page_param(&self) -> u32 {
        1
    }

    async fn fetch_page(&self, ctx: &FetchContext, page: &u32) -> anyhow::Result<Page> {
        let http = ctx.try_get::<reqwest::Client>()?.clone();
        let page = *page;
        Browser::run_local(async move {
            let origin = web_sys::window()
                .expect("the test runs in a browser window")
                .location()
                .origin()
                .map_err(|error| anyhow::anyhow!("reading the test server origin: {error:?}"))?;
            let url = format!("{origin}/tests/fixtures/page-{page}.json");
            Ok(http
                .get(url)
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?)
        })
        .await
    }

    fn next_page_param(&self, page: &Page, _: &u32) -> Option<u32> {
        page.next
    }
}

#[wasm_bindgen_test]
async fn fetches_and_caches_pages_through_the_browser() {
    let client = Client::builder().provide(reqwest::Client::new()).build();
    let key = Infinite(Feed);
    let first = client.fetch(key.clone()).await.unwrap();
    assert_eq!(
        first.pages().map(|page| page.item).collect::<Vec<_>>(),
        [10]
    );
    assert!(first.has_next_page());

    let next = client.fetch_next_page(&key).await.unwrap();
    assert!(matches!(next, NextPage::Appended(_)));
    assert_eq!(
        next.data()
            .pages()
            .map(|page| page.item)
            .collect::<Vec<_>>(),
        [10, 20]
    );
    assert!(Arc::ptr_eq(next.data(), &client.peek(&key).unwrap()));
    assert!(matches!(
        client.fetch_next_page(&key).await.unwrap(),
        NextPage::End(_)
    ));
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct RetryOnce;

impl Query for RetryOnce {
    type Output = usize;

    fn options(&self) -> Options {
        Options {
            retry: Some(Retry {
                times: 1,
                first: Duration::from_millis(20),
                most: Duration::from_millis(20),
            }),
            ..Options::INHERIT
        }
    }

    async fn fetch(&self, ctx: &FetchContext) -> anyhow::Result<usize> {
        let attempts = ctx.try_get::<AtomicUsize>()?.fetch_add(1, Ordering::SeqCst) + 1;
        anyhow::ensure!(attempts > 1, "retry once on the browser timer");
        Ok(attempts)
    }
}

#[wasm_bindgen_test]
async fn retries_after_a_browser_timer() {
    let client = Client::builder().provide(AtomicUsize::new(0)).build();
    let started = web_time::Instant::now();
    let result = client.fetch(RetryOnce).await.unwrap();
    assert_eq!(*result, 2);
    assert!(started.elapsed() >= Duration::from_millis(15));
}
