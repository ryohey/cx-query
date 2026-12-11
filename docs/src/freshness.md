# Freshness and invalidation

## Options

Options are set at three levels. The nearer one wins.

1. The library's defaults, which match TanStack Query's.
2. The client's defaults, set with `Client::builder().defaults(..)`.
3. The query's own, from `Query::options`. A field left as `None` takes
   the client's value.

| Option | Default | Meaning |
| --- | --- | --- |
| `stale_time` | `After(0)` | How long fetched data stays fresh. `Never` keeps it fresh until invalidated |
| `gc_time` | `After(5 min)` | How long an entry nobody asks for is kept |
| `refetch_on_use` | `true` | Check a stale entry when a view starts asking for it |
| `refetch_on_focus` | `true` | Check stale entries in use when the window is focused |
| `refetch_interval` | `Off` | Check entries in use this often |
| `retry` | 3 times | Retry a failed fetch, `min(1 s × 2ⁿ, 30 s)` apart |

A query sets what's true of its data.

```rust,ignore
fn options(&self) -> Options {
    Options {
        stale_time: Some(StaleTime::After(Duration::from_secs(30))),
        ..Options::INHERIT
    }
}
```

A desktop app that reads large folders might set its own policy once on
the client.

```rust,ignore
Client::builder().defaults(Options {
    stale_time: Some(StaleTime::Never),
    gc_time: Some(GcTime::Never),
    refetch_on_focus: Some(false),
    ..Options::INHERIT
})
```

The defaults follow TanStack Query on purpose, so its documentation
applies here too. With [revisions](queries.md#name-your-sources), a stale
time of zero on a file-backed query costs a `stat`, not a read.

## When a stale entry is checked

`stale_time` says when data counts as old. A trigger starts the check:
a view starting to ask, window focus, the interval, or an invalidation.
The revisions decide whether to fetch.

Only entries in use are checked right away. Others are checked the next
time something asks for them.

## Invalidate after a write

| Call | Marks |
| --- | --- |
| `client.invalidate(&q)` | One key |
| `client.invalidate_all::<Q>()` | Every key of type `Q` |
| `client.invalidate_where(\|q: &Q\| ..)` | The keys of type `Q` that match |

```rust,ignore
api.post_message(text).await?;
client.invalidate(&Timeline::Latest);
```

An invalidation also reaches the queries that awaited the marked one. If
a refetch comes back equal (see `Query::same`), it stops there. An
invalidation that arrives during a fetch lets that fetch finish, marks
its output stale, and fetches again.

## Keep entries in memory

An entry nobody asks for is dropped after its `gc_time`. To cap the cache,
pass `Client::builder().capacity(weight)`. Each entry weighs 1 unless its
query implements `Query::weight`.

Use `client.prefetch(q)` to start a slow fetch early, for example when the
app starts, so it's ready when a sheet opens.
