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

A query's type and fields identify the data it reads. For a JSON endpoint,
provide one HTTP client and use it from the query's fetch.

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
        cx.get::<Http>()
            .get_json(&format!("https://jsonplaceholder.typicode.com/todos/{}", self.0))
    }
}

fn main() -> anyhow::Result<()> {
    let client = Client::builder().provide(Http::new()).build();
    let todo = cx_query::block_on(client.fetch(Todo(1)))?;
    println!("{}", todo.title);
    Ok(())
}
```

Use `ctx.query(other).await` to build on another query. For local files,
use `ctx.depends_on(Revision::file(path))` to check freshness without
rereading an unchanged file.

## Crates

| Crate | Use it for |
| --- | --- |
| [`cx-query`](crates/cx-query) | The query client, cache, dependency tracking, and runtime |
| [`cx-query-http`](crates/cx-query-http) | HTTP GET and typed JSON decoding |
| [`cx-query-gpui`](crates/cx-query-gpui) | Read queries in render and redraw when results change |

In GPUI, call `cx_query_gpui::init(cx, client)` once. A view can then use
`cx.query(Todo(1))` and render the `Loading`, `Ready`, or `Failed` state.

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
