# Errors and retries

## Three states

A read gives one of three states.

- `Loading`: there's no output yet.
- `Ready(data)`: there's an output. It may be refreshing or carry the
  error of a failed refresh.
- `Failed(error)`: the fetch failed and there's no earlier output.

When a refresh fails, views keep showing the last good result as
`Ready`. `data.error()` returns the refresh error and `data.is_refreshing()`
tells you a newer fetch is running.

## One error hook

The client reports each failed fetch once, however many views show it.

```rust,ignore
let client = Client::builder()
    .on_error(|failure| log::warn!("{}: {}", failure.query(), failure.error()))
    .build();
```

In GPUI, use `cx_query_gpui::on_error`, which runs on the main thread
where you can show a toast.

```rust,ignore
cx_query_gpui::on_error(cx, |failure, cx| {
    if failure.kept_output() {
        show_toast(failure.error(), cx);
    }
});
```

`kept_output` is true when views went on showing older data. That's when
the hook is the only place the error shows. A first failure already shows
as `Failed` where the list would be.

## Retries

A failed fetch is retried 3 times by default, `min(1 s × 2ⁿ, 30 s)`
apart, before the entry fails. A query that awaited a failed query isn't
retried for it, because the failed query retries itself.

Turn retries off when they only delay the error, such as a check that a
folder exists, or when your API client already retries.

```rust,ignore
fn options(&self) -> Options {
    Options { retry: Some(Retry::NEVER), ..Options::INHERIT }
}
```

## Panics and cycles

If a fetch panics, its callers get a `PanicError` error. A fetch that
waits on itself through other queries fails with a `CycleError` naming
the chain.

From `client.fetch`, use `error.chain()` to find the original transport,
decoding, or query error.
