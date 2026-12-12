# cx-query

Let your Rust views ask for data by type. Reuse the client you already
have and let cx-query share, cache, and refresh query results.

Both `cx-query` and `cx-query-gpui` support Linux, macOS, Windows, and
[web browsers via WebAssembly](#browser-wasm).

## Why?

As an app grows, the same loading, error, and refresh logic spreads
through its views. Several views can ask for the same data at once, and
a refresh can fail while the last result is still worth showing.

With cx-query, a Rust value identifies the data and its type determines
the result. The query client shares in-flight fetches, tracks freshness,
and keeps the last good result if a refresh fails. The app decides where
the data comes from. Views render the result and keep their own edits
and selections.

Inspired by [TanStack Query](https://tanstack.com/query/). The same query
runs in a GUI, a command-line tool, or a test. If you know TanStack Query,
[Coming from TanStack Query](https://ryohey.github.io/cx-query/from-tanstack.html)
maps its names to the ones here.

## Define a query with your own client

A query is a value that names some data; the value is the cache key, and
its `fetch` says how to get the data. Provide your application's data
client at startup and the query retrieves it by type, so the same view
works whether the client reads from memory, disk, or the network.

```rust,ignore
use cx_query::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Catalog(u64);

impl Query for Catalog {
    type Output = Vec<Item>;

    async fn fetch(&self, ctx: &FetchContext) -> anyhow::Result<Self::Output> {
        ctx.try_get::<CatalogStore>()?.items(self.0).await
    }
}
```

Here `CatalogStore` and `Item` are app types. Pass a shared handle to
`Client::builder().provide(catalog_store.clone()).build()`. Give each
session its own query client when credentials determine which data it
can read.

The same pattern works with reqwest and generated API clients. See
[HTTP clients and middleware](https://github.com/ryohey/cx-query/blob/main/HTTP.md) for authorization, response
headers, rate limits, and Tokio setup.

When an event arrives or a write completes, update your data source
first and then notify the query client.

```rust,ignore
catalog_store.apply(change)?;
client.invalidate(&Catalog(catalog_id));
```

Invalidation marks the query stale and checks it again if it's in use.
Your data layer owns the ordering and merge rules for snapshots and
events.

## In a GPUI view

Call `cx.query` with that value inside a `cx.with_queries` render scope.
Views asking for the same query share its result and redraw when it
changes. See
[GPUI setup](#gpui-setup) for the dependencies and initialization.

```rust,ignore
use cx_query::prelude::*;
use cx_query_gpui::QueryView;
use gpui::{ParentElement, div};

// Inside render
cx.with_queries(|cx| match cx.query(Catalog(self.catalog_id)) {
    Loading => div().child("Loading…"),
    Ready(items) => div().child(format!("{} items", items.len())),
    Failed(error) => div().child(format!("Couldn't load: {error}")),
})
```

## Pagination

An `InfiniteQuery` key identifies the whole list. Its page parameter can
be an opaque API cursor, a page number, or an offset.

```rust,ignore
use cx_query::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Messages(u64);

impl InfiniteQuery for Messages {
    type Page = MessagePage;
    type PageParam = Option<String>;

    fn initial_page_param(&self) -> Self::PageParam {
        None
    }

    async fn fetch_page(&self, cx: &FetchContext, before: &Self::PageParam) -> anyhow::Result<MessagePage> {
        cx.try_get::<MessageApi>()?.history(self.0, before.as_deref()).await
    }

    fn next_page_param(&self, last: &MessagePage, _: &Self::PageParam) -> Option<Self::PageParam> {
        last.next_cursor.clone().map(Some)
    }
}
```

`MessageApi` and `MessagePage` are app types. Use one key for the whole
list, such as `let key = Infinite(Messages(channel_id));`. In GPUI, read
`cx.query(key.clone())` within `cx.with_queries`. On `Ready(data)`,
render `data.pages().flat_map(|page| &page.messages)`.

```rust,ignore
use cx_query_gpui::prelude::*;

// In the Ready branch, configure the current list's scroll handler.
let displayed = data.output().clone();
list_state.set_scroll_handler(move |event, _, cx| {
    if event.visible_range.end.saturating_add(8) >= event.count {
        cx.request_next_page(&key, &displayed);
    }
});
```

The scroll action starts only if the displayed snapshot is still current
and a next page is available. For a Load more or Retry button, use
`cx.fetch_next_page(&key)`. Outside GPUI, await
`client.fetch_next_page(&key)`. Its result reports `Loaded`, `Appended`,
`Refreshed`, or `End`. Concurrent calls share the active request.
`is_fetching_next_page()` drives a loading row, and `next_page_error()`
lets you offer a retry while keeping the loaded pages visible.

`client.invalidate(&key)` refreshes the retained pages in order using
fresh cursors. If a page fails during refresh, retries resume at that page.
`max_pages()` limits the retained window. Use `client.reset(&key)` to
return to the initial page, keeping existing view observers. The
accumulated-list API follows
[TanStack Query's infinite queries](https://tanstack.com/query/latest/docs/framework/react/guides/infinite-queries).

### Keep the previous page visible

For direct page navigation, put the page number in a regular `Query` key.
In GPUI, opt in to a view-local placeholder while another page loads.
Use a distinct slot per list and include account and filter identity in
the group so the placeholder belongs to the same result set.

```rust,ignore
cx.with_queries(|cx| match cx.query_with_previous("results", filters.clone(), page_key) {
    WithPrevious::Ready(page) => render_rows(&page, page.has_next),
    WithPrevious::Placeholder(page) => render_rows(&page, false),
    WithPrevious::Loading => loading(),
    WithPrevious::Failed(error) => error_view(&error),
})
```

The placeholder is a display result for that view. The cache continues
to hold each page under its own key.

## Try it

Run the [HTTP example](https://github.com/ryohey/cx-query/blob/main/crates/cx-query/examples/http.rs) to fetch typed
JSON from an API and download an image through one shared reqwest client.

```sh
cargo run --locked -p cx-query --features tokio --example http -- https://jsonplaceholder.typicode.com/todos/1 https://httpbin.org/image/png
```

## Use in an application

Add `cx-query` to your application's `Cargo.toml`. Enable its `tokio`
feature to use an existing Tokio runtime with async reqwest.

```toml
[dependencies]
cx-query = { version = "0.1", features = ["tokio"] }
anyhow = "1"
bytes = "1"
reqwest = { version = "0.12", default-features = false, features = ["json", "rustls-tls"] }
serde = { version = "1", features = ["derive"] }
tokio = { version = "1", features = ["rt", "time"] }
```

Copy the [runnable example](https://github.com/ryohey/cx-query/blob/main/crates/cx-query/examples/http.rs) into
`src/main.rs`, or use an application client you already have. With the
Tokio feature, its runtime handle implements `cx_query::runtime::Runtime`.

```rust,ignore
let client = Client::builder()
    .runtime(tokio::runtime::Handle::current())
    .provide(http)
    .build();
```

Concurrent requests for the same key share the fetch. Sequential calls to
`Client::fetch` can fetch again with the default stale time of zero. Set
`StaleTime::After(duration)` on the query when a result can be reused
without checking for a while.

Include any input that changes the response in the query key.

Use `ctx.query(other).await` to build on another query. For local files,
use `ctx.depends_on(Source::file(path))` to check freshness without
rereading an unchanged file. From `Client::fetch`, use `error.chain()`
to inspect the original transport, decoding, or query error.

## Crates

| Crate | Use it for |
| --- | --- |
| [`cx-query`](https://github.com/ryohey/cx-query/tree/main/crates/cx-query) | The query client, cache, dependency tracking, and runtime |
| [`cx-query-gpui`](https://github.com/ryohey/cx-query/tree/main/crates/cx-query-gpui) | Read queries in render and redraw when results change |

### GPUI setup

The adapter uses the types from the `gpui-pre` package. Add these entries
to the same dependency table. CI uses `gpui-pre` 0.3.9.

```toml
cx-query-gpui = "0.1"
gpui = { package = "gpui-pre", version = "=0.3.9" }
```

Call `cx_query_gpui::init(cx, client)` once with your GPUI `App` and the
query client you configured at startup.

See [the design notes](https://github.com/ryohey/cx-query/blob/main/DESIGN.md) for cache policy, the reasoning behind
typed keys, and lessons from moving a desktop app's catalogs onto queries.
For loading images on desktop, see [peko](https://github.com/ryohey/peko).

## Browser (WASM)

Both crates support `wasm32-unknown-unknown`. On this target,
`Client::new()` uses the browser event loop and timers.
Use `Browser::run_local` for browser Fetch futures and other
JavaScript futures that need to stay on that event loop. See the
[browser HTTP example](https://github.com/ryohey/cx-query/blob/main/HTTP.md#use-reqwest-in-the-browser).

For GPUI, start your app with the browser platform from the matching
`gpui-pre-web` release. The same `init`, `cx.query`, and pagination
methods work in a browser view. The
[GPUI Kit WebAssembly guide](https://gpui-kit.com/docs/webassembly/)
shows how to start and host a GPUI web app.

The `ThreadPool` runtime, `block_on`, Tokio adapter, and file and folder
sources are native APIs. On the web, await fetches and use
`invalidate` when your data source changes.

## Development

Linux is the primary CI platform. CI also tests the workspace on Windows
and runs WASM tests in headless Chrome.
See [Contributing](https://github.com/ryohey/cx-query/blob/main/CONTRIBUTING.md) for local checks and
[GitHub Actions](https://github.com/ryohey/cx-query/actions) for CI runs.

## License

Available under either the [MIT license](LICENSE-MIT) or the
[Apache License 2.0](LICENSE-APACHE).
