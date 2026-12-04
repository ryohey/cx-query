# cx-query

Define what a view needs as a Rust type. cx-query fetches that data once
per in-flight key, shares the result, and tracks when to refresh it.

Inspired by TanStack Query. Use the same typed queries in a GUI, a
command-line tool, or a test. The core runs on its own background runtime
by default.

## Try it

From this repository, fetch a to-do item from a sample JSON API.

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

Applications can also provide their own API client with
`Client::builder().provide(api)` and use `ctx.try_get::<MyApi>()?` in the
query. Include any input that changes the response in the query key. Use
a client per session when credentials determine which data a query sees.

Use `ctx.query(other).await` to build on another query. For local files,
use `ctx.depends_on(Revision::file(path))` to check freshness without
rereading an unchanged file. From `Client::fetch`, use `error.chain()`
to inspect the original transport, decoding, or query error.

## Crates

| Crate | Use it for |
| --- | --- |
| [`cx-query`](crates/cx-query) | The query client, cache, dependency tracking, and runtime |
| [`cx-query-http`](crates/cx-query-http) | HTTP GET and typed JSON decoding |
| [`cx-query-gpui`](crates/cx-query-gpui) | Read queries in render and redraw when results change |

### Use in GPUI

The adapter uses the types from the `gpui-pre` package. Add these entries
to the same dependency table. CI uses `gpui-pre` 0.3.9.

```toml
cx-query-gpui = { git = "https://github.com/ryohey/cx-query.git" }
gpui = { package = "gpui-pre", version = "=0.3.9" }
```

Call `cx_query_gpui::init(cx, client)` once with your GPUI `App` and the
configured client from the HTTP example. Then use the query in render.

```rust,ignore
use cx_query::Fetched;
use cx_query_gpui::QueryView;
use gpui::{Context, IntoElement, ParentElement, Render, Window, div};

struct TodoView;

impl Render for TodoView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match cx.query(Todo(1)) {
            Fetched::Loading => div().child("Loading…"),
            Fetched::Ready(todo) => div().child(todo.title.clone()),
            Fetched::Failed(error) => div().child(format!("Couldn't load: {error}")),
        }
    }
}
```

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
