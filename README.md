# cx-query

cx-query fetches and caches the data views show using typed queries,
inspired by TanStack Query. A query names the data it needs and defines
how to fetch it. The client shares the result among callers and tracks
when to refresh it. GPUI views can request data in their render methods
and redraw when it changes.

## Crates

| Crate | Holds | Depends on |
|---|---|---|
| `cx-query` | `Query`, `FetchCtx`, `Client`, options, revisions, the store | anyhow |
| `cx-query-gpui` | `cx.query`, `cx.fetch`, `cx.prefetch`, `cx.invalidate`, the prelude | cx-query, gpui |

## The layers

1. **Queries are types.** A query is a value that names data:
   `Clone + Eq + Hash + Debug + Send + Sync + 'static`. The value is the
   key; code never builds key strings. Its `Output` is shared as
   `Arc<Output>`.
2. **A query fetches itself.** `Query::fetch(&self, ctx: &FetchCtx)` is an
   async fn returning `anyhow::Result<Output>`, and `Query::options(&self)`
   says how fresh the data stays. A query needs no registration, so a
   feature keeps its queries, their fetches and their options in its own
   module next to the views that use them.
3. **Fetches build on queries.** `ctx.query(other).await` joins or starts
   the other query and records it as a dependency. Data a fetch needs is
   itself a query; handles from outside (an HTTP client, a cache folder)
   are provided to the client by type and read with `ctx.get::<T>()`.
4. **The client runs the flow.** One fetch per key at a time; every caller
   of an in-flight key waits for that fetch. A fetch not yet started that
   nobody waits for is skipped; a started fetch runs to its end and its
   output is kept. Fetches run on the client's runtime (by default
   `Threads`: four threads of its own and a timer); synchronous work
   inside a fetch holds a thread only while it runs, and an await on
   another query holds none. `client.fetching()` counts the entries
   being fetched (TanStack's `isFetching`).
5. **Entries live by use.** An entry no view has asked for during its gc
   time is dropped. A client can also cap the entries by count, or by
   weight for queries that give `Query::weight(&Output)`.

## Use

Define a query and fetch it with a client. The same client shares an
in-flight fetch among callers of the same key.

```rust
use cx_query::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Square(u64);

impl Query for Square {
    type Output = u64;
    async fn fetch(&self, ctx: &FetchCtx) -> anyhow::Result<u64> {
        ctx.depends_on(Revision::fixed());
        Ok(self.0 * self.0)
    }
}

let client = Client::builder().build();
assert_eq!(*cx_query::block_on(client.fetch(Square(3))).unwrap(), 9);
```

In GPUI, initialize the client with `cx_query_gpui::init(cx, client)`
and use the query from a view's render method.

```rust,ignore
use cx_query_gpui::prelude::*;
use gpui::{Context, IntoElement, ParentElement, Render, Window, div};

struct SquareLabel(u64);

impl Render for SquareLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match cx.query(Square(self.0)) {
            Loading => div().child("Loading…"),
            Failed(error) => div().child(format!("Couldn't load: {error}")),
            Ready(result) => div().child((*result).to_string()),
        }
    }
}
```

## Options

An option is set at three levels; the nearer wins.

1. **The library's defaults**, listed below.
2. **The client's defaults**, for what the app is: `Client::builder().defaults(..)`.
3. **The query's own**, for what the data is: `Query::options(&self)`. A
   field left `None` (`Options::INHERIT`) takes the client's.

| Option | Default | Means |
|---|---|---|
| `stale_time` | `After(0)` | how long fetched data counts as fresh; `Never` stale until invalidated |
| `gc_time` | `After(5 min)` | how long an entry no view asks for is kept; `Never` dropped |
| `refetch_on_use` | `true` | a stale entry is checked when a view starts asking for it |
| `refetch_on_focus` | `true` | stale entries in use are checked when the app's window is focused |
| `refetch_interval` | `None` | entries in use are checked this often |
| `retry` | 3, backing off | attempts after a failure, `min(1 s × 2ⁿ, 30 s)` apart |

A desktop app reading files changes the client's defaults once:

```rust
Client::builder().defaults(Options {
    stale_time: Some(StaleTime::Never), // fresh until the app reloads
    gc_time: Some(GcTime::Never),       // kept until the app quits
    refetch_on_focus: Some(false),
    ..Options::INHERIT
})
```

## FetchCtx

| Call | Does |
|---|---|
| `ctx.query(q).await` | the other query's `Arc<Output>`; records it as a dependency |
| `ctx.get::<T>()` | the handle of type `T` provided at build |
| `ctx.depends_on(revision)` | a source this entry is read from, with its revision now |
| `ctx.cancelled()` | whether anyone still waits, for long synchronous work that stops early |

## Freshness

An entry is stale once its stale time has passed or it is invalidated. A
stale entry is checked when something triggers it (a view starting to ask,
the window's focus, the interval, an invalidation), and a check of an
entry with revisions is cheap: revisions work as an ETag. The client reads
the entry's revisions again, those given with `depends_on` and those of
every query it awaited; when none moved, the entry is fresh again without
a fetch. Otherwise it is fetched again, as is an entry whose fetch named
no source.

A revision is `Revision::file(path)` (size and modification time),
`Revision::folder(path)` (its entries' names, sizes and modification
times, so an added file moves it) or `Revision::fixed()`, which a fetch
reading nothing outside other queries names.

A fetch records each revision when it reads it, and the client compares
them again when the fetch ends: an output read from a source that moved
meanwhile is kept, marked stale, and fetched again.

A query whose outputs compare says so with `Query::same(old, new)`
(`old == new` for a `PartialEq` output). A fetch that gives the same output
keeps the entry's old output and changes nothing downstream: no dependent
query goes stale and no view is notified.

## Invalidation

| Call | Marks |
|---|---|
| `client.invalidate(q)` | that key |
| `client.invalidate_all::<Q>()` | every key of type `Q` |
| `client.invalidate_where(|q: &Q| ..)` | the keys of type `Q` that match |

Marked entries in use are fetched again now; the others when next asked
for. An invalidation reaches the entries that depend on a marked one, and
an output that comes back the same stops it there. Levels of keys are enum
variants: `Timeline::Latest`, `Timeline::User(id)`. An invalidation that
lands during a fetch lets the fetch end, marks its output stale and fetches
again.

## Failures

A failed attempt is retried within the fetch as `retry` says. A fetch that
still fails leaves the entry stale with its error, and the next trigger
fetches it again. An error a fetch gets from `ctx.query` passes up with `?`
and is not retried by the dependent: the query that failed retries itself.

A view sees `Failed` only while there is no output; a refresh that fails
keeps `Ready(old)`, with the error in `data.error()`. The client reports
each failed fetch once, whatever number of views ask for it, to its hook
(`Client::builder().on_error(|failure| ..)`, or in gpui
`cx_query_gpui::on_error(cx, |failure, cx| ..)` on the main thread, where
a toast goes). The failure names its query by `Debug` and says whether the
entry kept an earlier output (`kept_output`: views go on showing that, so
the hook is where the error shows); a dependent failing for its dependency
is not reported again.

## Cycles

The client keeps which in-flight fetch waits on which. A fetch joining
another that waits, directly or through others, on the first fails with an
error naming the chain, across tasks and threads alike.

## In gpui

`cx-query-gpui` adds to a view's `Context<V>` (`QueryView`) and to `App`
(`QueryApp`):

| Call | Gives |
|---|---|
| `cx.query(q)` | `Fetched<Output>` now, in a render; starts the fetch on a miss |
| `cx.fetch(q)` | a `Task` of the output, for listeners and async code |
| `cx.prefetch(q)` | starts the fetch and keeps the entry |
| `client.peek(&q)` | the output held now, if any; starts nothing (`getQueryData`) |
| `cx.invalidate(q)`, `_all`, `_where` | the client's invalidation |

`Fetched` is `Loading`, `Ready(Data<Output>)` or `Failed(Arc<anyhow::Error>)`.
`Data` reads as the output (`Deref`); `data.refreshing()` tells a fetch of
newer data is running and `data.error()` gives a failed refresh's error.
`cx.query` asks memory only and never blocks a frame. A view uses the
queries it asked for in its last render, each an observer of its entry
that notifies the view when what it shows changes; a query the view stops
asking for is let go at its next render, and all of them when the view is
released. A frame ends when gpui runs its deferred work.
`cx_query_gpui::refetch_on_focus(window, cx)` makes a window's activation
the focus trigger.

`cx_query_gpui::prelude` brings `Loading`, `Ready` and `Failed` with the
traits. A name that meets another of the same name is a compile error, never
a silent match; `Fetched::Ready(..)` always works, and `use Fetched::*;`
inside one function opens the names there alone.

## Development

Run `cargo test --workspace --all-features` from the repository root.
