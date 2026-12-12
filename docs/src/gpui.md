# In GPUI

## Set up

Call `init` once with your GPUI `App` and the client. Optionally add an
error hook.

```rust,ignore
cx_query_gpui::init(cx, client);
cx_query_gpui::on_error(cx, |failure, cx| show_toast(failure, cx));
```

To check stale queries when a window is focused, call
`cx_query_gpui::refetch_on_focus(window, cx)` from that window's root view.

## Read in render

```rust,ignore
use cx_query_gpui::prelude::*;

cx.with_queries(|cx| match cx.query(Parts { folder }) {
    Loading => loading_rows(8),
    Ready(parts) => list(parts.iter().map(part_row)),
    Failed(error) => error_state(error),
})
```

- `cx.query` reads memory only, so it never blocks a frame. On a miss it
  starts the fetch.
- Calling it many times with the same key gives one entry and one fetch.
- Wrap the whole render in `cx.with_queries`, including branches that
  read no queries. At the end of the scope, the view lets go of queries
  it didn't ask for this time.
- A view redraws when its queries change. Changes are batched on the main
  thread.

The prelude brings in `Loading`, `Ready`, and `Failed`. If those names
clash with your own, write `Fetched::Ready(..)` instead.

## Outside render

A click or a background task shouldn't use `cx.query`, since that would
start a fetch the user never asked for.

| Call | Use it to |
| --- | --- |
| `client.peek(&q)` | Read the output held now without starting anything |
| `cx.fetch(q)` | Get a `Task` of the output, fetching if stale |
| `client.prefetch(q)` | Start a fetch early and keep the entry |
| `client.invalidate(&q)` | Mark a key stale after a write |
| `client.set(&q, output)` | Put a value you already have under its key |

Get the client with `cx_query_gpui::client(cx)`.

## Shared states

Every list ends up with the same loading, empty, and error branches. Make
them shared components once. For skeletons, give the real row component a
loading form so the placeholder uses the same layout.

To return early from branches without data, match first and keep going.

```rust,ignore
let parts = match cx.query(Parts { folder }) {
    Loading => return loading_rows(8),
    Failed(error) => return error_state(error),
    Ready(parts) => parts,
};
```

Call every `cx.query` before returning early. A query you never reach
doesn't start loading, and the view lets go of it.
