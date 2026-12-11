# cx-query

cx-query lets your Rust views ask for data by type. A query is a value
that names some data and knows how to fetch it. The client shares
in-flight fetches, caches the results, and refreshes them when they go
stale.

```rust,ignore
cx.with_queries(|cx| match cx.query(User { id: self.id }) {
    Loading => div().child("Loading…"),
    Ready(user) => div().child(user.name.clone()),
    Failed(error) => div().child(format!("Couldn't load: {error}")),
})
```

Ten views showing `User { id: 1 }` make one request. When a refresh
fails, they keep showing the last good result.

## Why

As an app grows, the same loading, error, and refresh logic spreads
through its views. Each list keeps the key it was made for, a loading
flag, and a generation counter so an old result doesn't overwrite a newer
one. cx-query holds that state so a view only keeps what it owns, such as
the selection or the text being edited.

The app decides where data comes from. Bring your own HTTP client,
database, or file reader. The same query runs in a GPUI view, a
command-line tool, or a test.

Inspired by [TanStack Query](https://tanstack.com/query/).

## Crates

| Crate | Use it for |
| --- | --- |
| `cx-query` | The query client, cache, dependency tracking, and runtime |
| `cx-query-gpui` | Read queries in render and redraw when results change |

`cx-query` doesn't depend on GPUI. Both crates support Linux, macOS,
Windows, and [web browsers](wasm.md).

For images, see [peko](https://github.com/ryohey/peko).
