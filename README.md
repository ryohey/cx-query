# cx-query

Let your Rust views ask for data by type. Reuse the client you already
have and let cx-query share, cache, and refresh query results.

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
runs in a GUI, a command-line tool, or a test.

## In a GPUI view

Call `cx.query` inside a `cx.with_queries` render scope. Views asking
for the same query share its result and redraw when it changes. See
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

## Bring your own data client

Provide your application's data client at startup. A query retrieves it
by type, so the same view works whether the client reads from memory,
disk, or the network.

```rust,ignore
use cx_query::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Catalog(u64);

impl Query for Catalog {
    type Output = Vec<Item>;

    async fn fetch(&self, ctx: &FetchCtx) -> anyhow::Result<Self::Output> {
        ctx.try_get::<CatalogStore>()?.items(self.0).await
    }
}
```

Here `CatalogStore` and `Item` are app types. Pass a shared handle to
`Client::builder().provide(catalog_store.clone()).build()`. Give each
session its own query client when credentials determine which data it
can read.

The same pattern works with reqwest and generated API clients. See
[HTTP clients and middleware](HTTP.md) for authorization, response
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

## Try it

Run the [HTTP example](crates/cx-query/examples/http.rs) to fetch typed
JSON from an API and download an image through one shared reqwest client.

```sh
cargo run --locked -p cx-query --features tokio --example http -- https://jsonplaceholder.typicode.com/todos/1 https://raw.githubusercontent.com/rust-lang/rust-artwork/master/logo/rust-logo-128x128.png
```

## Use in an application

Add `cx-query` to your application's `Cargo.toml`. Enable its `tokio`
feature to use an existing Tokio runtime with async reqwest.

```toml
[dependencies]
cx-query = { git = "https://github.com/ryohey/cx-query.git", features = ["tokio"] }
anyhow = "1"
bytes = "1"
reqwest = { version = "0.12", default-features = false, features = ["json", "rustls-tls"] }
serde = { version = "1", features = ["derive"] }
tokio = { version = "1", features = ["rt", "time"] }
```

Copy the [runnable example](crates/cx-query/examples/http.rs) into
`src/main.rs`, or use an application client you already have. With the
Tokio feature, its runtime handle implements `cx_query::Runtime`.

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
use `ctx.depends_on(Revision::file(path))` to check freshness without
rereading an unchanged file. From `Client::fetch`, use `error.chain()`
to inspect the original transport, decoding, or query error.

## Crates

| Crate | Use it for |
| --- | --- |
| [`cx-query`](crates/cx-query) | The query client, cache, dependency tracking, and runtime |
| [`cx-query-gpui`](crates/cx-query-gpui) | Read queries in render and redraw when results change |

### GPUI setup

The adapter uses the types from the `gpui-pre` package. Add these entries
to the same dependency table. CI uses `gpui-pre` 0.3.9.

```toml
cx-query-gpui = { git = "https://github.com/ryohey/cx-query.git" }
gpui = { package = "gpui-pre", version = "=0.3.9" }
```

Call `cx_query_gpui::init(cx, client)` once with your GPUI `App` and the
query client you configured at startup.

See [the design notes](DESIGN.md) for cache policy, the reasoning behind
typed keys, and lessons from moving a desktop app's catalogs onto queries.
For loading images, see [peko](https://github.com/ryohey/peko).

## Development

Linux is the primary CI platform. CI also tests the workspace on Windows.
See [Contributing](CONTRIBUTING.md) for local checks and
[GitHub Actions](https://github.com/ryohey/cx-query/actions) for CI runs.

## License

Available under either the [MIT license](LICENSE-MIT) or the
[Apache License 2.0](LICENSE-APACHE).
