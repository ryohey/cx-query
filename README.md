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

Call `cx.query` in render. Views asking for the same query share its
result and redraw when it changes. See [GPUI setup](#gpui-setup) for
the dependencies and initialization.

```rust,ignore
use cx_query::prelude::*;
use cx_query_gpui::QueryView;
use gpui::{ParentElement, div};

// Inside render
match cx.query(Catalog(self.catalog_id)) {
    Loading => div().child("Loading…"),
    Ready(items) => div().child(format!("{} items", items.len())),
    Failed(error) => div().child(format!("Couldn't load: {error}")),
}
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

From this repository, fetch a to-do item from a sample JSON API with the
optional `cx-query-http` helper.

```sh
cargo run --locked -p cx-query-http --example get_json -- https://jsonplaceholder.typicode.com/todos/1
```

## Use in an application

Add the core and HTTP crates to your application's `Cargo.toml`. These
Git dependencies require read access to the repository.

```toml
[dependencies]
cx-query = { git = "https://github.com/ryohey/cx-query.git" }
cx-query-http = { git = "https://github.com/ryohey/cx-query.git" }
anyhow = "1"
serde = { version = "1", features = ["derive"] }
```

Put this in `src/main.rs` and run `cargo run`. A query's type and fields
identify the data it reads. Provide one reusable HTTP client at startup.

```rust,no_run
use cx_query::prelude::*;
use cx_query_http::Http;
use serde::Deserialize;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Todo(u64);

#[derive(Deserialize)]
struct TodoData {
    title: String,
}

impl Query for Todo {
    type Output = TodoData;

    async fn fetch(&self, cx: &FetchCtx) -> anyhow::Result<TodoData> {
        let url = format!("https://jsonplaceholder.typicode.com/todos/{}", self.0);
        cx.try_get::<Http>()?.get_json_async(&url).await
    }
}

fn main() -> anyhow::Result<()> {
    let client = Client::builder().provide(Http::new()).build();
    let todo = cx_query::block_on(client.fetch(Todo(1)))?;
    println!("{}", todo.title);
    Ok(())
}
```

Concurrent requests for the same key share the fetch. Sequential calls to
`Client::fetch` can fetch again with the default stale time of zero. Set
`StaleTime::After(duration)` on the query when a result can be reused
without checking for a while.

`get_json_async` runs the blocking HTTP transport on a separate pool.
For query parameters or headers, use `get_json_with`.

```rust,ignore
let data: TodoData = ctx.try_get::<Http>()?.get_json_with(url, |request| {
    request.query("locale", locale).header("X-Request-ID", request_id)
}).await?;
```

Include any input that changes the response in the query key.

Use `ctx.query(other).await` to build on another query. For local files,
use `ctx.depends_on(Revision::file(path))` to check freshness without
rereading an unchanged file. From `Client::fetch`, use `error.chain()`
to inspect the original transport, decoding, or query error.

## Crates

| Crate | Use it for |
| --- | --- |
| [`cx-query`](crates/cx-query) | The query client, cache, dependency tracking, and runtime |
| [`cx-query-http`](crates/cx-query-http) | Optional ureq-based JSON GET helper |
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
