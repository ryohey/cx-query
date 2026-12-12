# WebAssembly

Both crates build for `wasm32-unknown-unknown`. On this target,
`Client::new()` uses the browser's event loop and timers.

## Fetch in the browser

Browser futures, such as reqwest's Fetch requests, have to stay on the
browser's event loop. Run them with `Browser::run_local` and return an
owned value.

```rust,ignore
use cx_query::runtime::Browser;

// Inside Query::fetch or InfiniteQuery::fetch_page
let http = ctx.try_get::<reqwest::Client>()?.clone();
let data: TodoData = Browser::run_local(async move {
    let response = http.get(url).send().await?.error_for_status()?;
    Ok(response.json().await?)
}).await?;
```

Requests follow the browser's origin policy. With GPUI Web,
`WebPlatform::fetch_http_client()` is another client you can provide.

## GPUI in the browser

Start your app with `gpui_platform::application()`, which picks the
browser platform on this target. `init`, `cx.query`, and pagination work the same way. The
[GPUI Kit WebAssembly guide](https://gpui-kit.com/docs/webassembly/)
shows how to start and host a GPUI web app.

## Native only

`ThreadPool`, `block_on`, the Tokio adapter, and file and folder sources
aren't available on the web. Await fetches and call `invalidate` when your
data changes.
