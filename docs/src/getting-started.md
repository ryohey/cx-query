# Getting started

## Install

Add `cx-query` to your `Cargo.toml`. Enable `tokio` to run fetches on an
existing Tokio runtime.

```toml
[dependencies]
cx-query = "0.1"
anyhow = "1"
```

## Define a query

A query is a `Clone + Eq + Hash + Debug` value. Its fields are the key,
and its `fetch` returns the data.

```rust
use cx_query::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Square(u64);

impl Query for Square {
    type Output = u64;

    async fn fetch(&self, ctx: &FetchContext) -> anyhow::Result<u64> {
        ctx.depends_on(Source::fixed());
        Ok(self.0 * self.0)
    }
}
```

`Source::fixed()` says the output depends only on the key, so a check
never needs to fetch it again.

## Fetch it

Build a client and fetch. Concurrent callers of the same key share one
fetch, and the output is shared as `Arc<Output>`.

```rust,ignore
let client = Client::new();
let nine = cx_query::runtime::block_on(client.fetch(Square(3)))?;
assert_eq!(*nine, 9);
```

## Use it in GPUI

Add the adapter. It uses the official `gpui` crate, and `gpui_platform`
starts the app on each platform.

```toml
cx-query-gpui = "0.1"
gpui = "0.3"
gpui_platform = "0.3"
```

Call `init` once when the app starts.

```rust,ignore
gpui_platform::application().run(|cx| {
    cx_query_gpui::init(cx, Client::new());
    // Open windows
});
```

Then read queries in `render`. Wrap the whole body in `cx.with_queries`
so the view lets go of queries it stops asking for.

```rust,ignore
use cx_query_gpui::prelude::*;
use gpui::{Context, IntoElement, ParentElement, Render, Window, div};

struct SquareLabel(u64);

impl Render for SquareLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        cx.with_queries(|cx| match cx.query(Square(self.0)) {
            Loading => div().child("Loading…"),
            Ready(result) => div().child((*result).to_string()),
            Failed(error) => div().child(format!("Couldn't load: {error}")),
        })
    }
}
```

The view redraws when the result changes. It holds no entity or
subscription for the query.

## Next

- [Coming from TanStack Query](from-tanstack.md) maps `useQuery`,
  `setQueryData`, and the rest to their names here.
- [Writing queries](queries.md) covers keys, app clients, and
  dependencies between queries.
- The [HTTP example](https://github.com/ryohey/cx-query/blob/main/crates/cx-query/examples/http.rs)
  fetches JSON and an image through one shared reqwest client.
