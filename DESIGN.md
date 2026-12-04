# cx-query design notes

[Back to the quick start](README.md).

cx-query fetches and caches the data views show using typed queries,
inspired by TanStack Query. A query names the data it needs and defines
how to fetch it. The client shares the result among callers and tracks
when to refresh it. GPUI views can request data in their render methods
and redraw when it changes.

It holds data read from elsewhere (a server, files on disk, an
application's install folder) that views only read. What a view edits or
selects stays with the view, and writes are the app's own code. A view
names what it wants by a value and keeps no loading state.

```rust,ignore
match cx.query(User { id: self.id }) {
    Loading => div().child("Loading…"),
    Failed(e) => div().child(format!("Couldn't load: {e}")),
    Ready(user) => div().child(user.name.clone()),
}
```

Ten `UserCard { id: 1 }` on screen make one request.

## Why it exists

### UI state taken elsewhere

A library is worth making on its own when it takes a kind of complex state
off the UI and holds it somewhere else. An image loader does this for
images: the view asks for "this image" and the loader keeps loading,
failure, retry, deduplication and which result is newest. cx-query does
the same for data.

Without it, every list in an app carries the same hand-written state:

- the key the list was made for (which folder, which user, which install)
- whether it is being made now
- a generation counter, compared when a background task finishes so an
  old result does not overwrite a newer one
- an `ensure_*` function called from render that starts the work once
- a reset when the key changes

All of these say one thing: "make a value from a key in the background,
and share it". When a query holds this, a view keeps only what it really
owns, such as the selection, the open tab or the text being edited.

### What it is not

cx-query is not a general state manager. TanStack Query is used that way
at times, and many people, the author among them, find that a poor fit. The
line here is clear:

- **Queries hold**: data that comes from outside, that the app only reads,
  and whose freshness can be told (a server response, files, an install).
- **Views keep**: what the app itself owns and changes: the selected item,
  the character being edited, which sheet is open.

Because the line is clear, the query layer can stay small and never turn
into the place where all state ends up.

### What made `useQuery` good

React's `useQuery` mattered less for its cache than for the cut it made.
A custom hook hid where data came from:

```ts
function fetchGetUserDetail(params) { /* generated, typed from OpenAPI */ }
function useUserDetail(userId: number) {
  return useQuery({ queryKey: ["user", userId], queryFn: () => fetchGetUserDetail({ userId }) })
}
```

The screen wrote `useUserDetail(id)` and never knew how the user was
fetched. That fit a culture of typing everything. It also turned two ideas
around:

- **Splitting is faster.** A BFF that bundles APIs has to wait for every
  database query behind it. Split the APIs and let each component call its
  own, and the requests run in parallel. The internet is fast, so this
  often wins.
- **Co-location over layers.** Where Clean Architecture had grown into
  over-engineering, writing the query next to the screen that uses it gave
  feature slices. Many people could work on many features at once without
  touching a shared layer.

Splitting only works when **the same key is fetched once**. If two
components asking for the same user meant two requests, nobody would dare
to split; data would be fetched once at the top and passed down by hand.
Deduplication is what makes co-location safe.

The same pattern holds below the network: **fine-grained requests on
top, heavy resources shared underneath**. An app that reads pictures out
of one large archive is slow if each picture opens the archive again. It
is fast when the opened, expanded archive is itself shared and each
picture only cuts out its own part. On the web the APIs were split while
HTTP/2 and the database's caches shared the cost underneath.

### The Rust shape of a custom hook

In Rust the custom hook is the query type itself. No wrapper function is
needed:

```rust,ignore
cx.query(UserDetail { id })
```

The type's name is the API's name, and how it is fetched lives in its
`impl Query`. Typed keys fit Rust more directly than they fit TypeScript:
the compiler checks the key, its fields and its output.

## Crates

| Crate | Holds | Depends on |
|---|---|---|
| `cx-query` | `Query`, `FetchCtx`, `Client`, options, revisions, the store | anyhow |
| `cx-query-gpui` | `cx.query`, `cx.fetch`, `cx.prefetch`, `cx.invalidate`, the prelude | cx-query, gpui |
| `cx-query-http` | HTTP GET and typed JSON decoding for use in a query | ureq, serde |

The core does not depend on gpui. Fetches run on background threads, and
gpui's `Context` lives on the main thread and is not `Send`, so the
`ctx` a fetch sees is cx-query's own `FetchCtx`. Keeping the core free of
gpui also means queries are tested without gpui, and command-line tools
use the same queries as the app.

An integration is a crate rather than a feature, so gpui's versions and
the HTTP client's never move cx-query's. The crates share one workspace,
so the split costs nothing to maintain.

`cx-query-http` provides a shared HTTP client. A JSON query follows the
client's stale-time and invalidation rules and issues a GET when it needs
fresh data. The asynchronous HTTP helpers use a blocking pool separate
from the query executor. Conditional requests using ETags are a future
extension.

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

### Why the fetch lives on the query

There were two ways to bind a fetch to a key:

1. The query type implements `fetch` itself and reads what it needs from
   a typed context (`ctx.query`, `ctx.get`).
2. A separate loader type is registered for each query type, as an image
   loader registers its loaders.

Option 2 keeps dependencies visible in the loader's fields, but it leaves
a central table where every loader is registered: features no longer close
in their own folder. In React that state hid in closures and context.

cx-query takes option 1. A query needs no registration, so a feature
folder holds its queries whole. Most of what a fetch needs turns out to be
another query: a catalog, an opened archive, a parsed table. A query that
needs the catalog calls `ctx.query(Catalog { .. }).await`, which is
deduplicated like any other request and recorded as a dependency (React's
`enabled: !!user` pattern, without the flag). Only true outside handles,
such as an HTTP client or a cache folder, go through `ctx.get::<T>()`,
which plays the part of React's context. Arguments over where to inject
dependencies mostly disappear.

### Why the fetch is async

A synchronous fetch that waits on another query would hold a thread for
the whole wait. Nest a few and the pool runs out of threads and stops. An
async fetch gives its thread back while it awaits another query. Heavy
work inside a fetch (parsing files, decoding) is still written as plain
synchronous code; it runs inside the async fn and holds a thread only
while it runs.

## Use

### Read a JSON API

Add `cx-query-http` alongside `cx-query`. Provide one `Http` at startup
and make the API read a typed query. For a response shaped like
`{"id":1,"title":"Buy milk"}`:

```rust,ignore
use cx_query::prelude::*;
use cx_query_http::Http;
use serde::Deserialize;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Todo(String);

#[derive(Deserialize)]
struct TodoData {
    id: u64,
    title: String,
}

impl Query for Todo {
    type Output = TodoData;

    async fn fetch(&self, ctx: &FetchCtx) -> anyhow::Result<TodoData> {
        ctx.try_get::<Http>()?.get_json_async(&self.0).await
    }
}

let client = Client::builder().provide(Http::new()).build();
let todo = cx_query::block_on(client.fetch(Todo(url)))?;
```

Run the [complete example](crates/cx-query-http/examples/get_json.rs)
with any HTTP or HTTPS endpoint returning that JSON shape.

```sh
cargo run -p cx-query-http --example get_json -- "$TODO_API_URL"
```

In GPUI, pass the configured client to `cx_query_gpui::init(cx, client)`
once and use `cx.query(Todo(url))` in render. The GET and decoding run on
a query worker, and requests for the same key share the in-flight fetch.

### A query without HTTP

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

A query can use the same HTTP client and depend on another query.

```rust,ignore
use cx_query::prelude::*;
use cx_query_http::Http;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct User {
    pub id: u64,
}

impl Query for User {
    type Output = UserData;

    async fn fetch(&self, ctx: &FetchCtx) -> anyhow::Result<UserData> {
        ctx.try_get::<Http>()?
            .get_json_async(&format!("https://api.example.com/users/{}", self.id))
            .await
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Repos {
    pub user: u64,
}

impl Query for Repos {
    type Output = Vec<Repo>;

    fn options(&self) -> Options {
        Options { stale_time: Some(StaleTime::After(Duration::from_secs(30))), ..Options::INHERIT }
    }

    async fn fetch(&self, ctx: &FetchCtx) -> anyhow::Result<Vec<Repo>> {
        let user = ctx.query(User { id: self.user }).await?;
        ctx.try_get::<Http>()?
            .get_json_async(&format!("https://api.example.com/users/{}/repos", user.login))
            .await
    }
}
```

`Repos` waits for `User` and shares it with every view that shows the
user. When `User` is invalidated, `Repos` is checked too.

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

Set up once, when the app starts:

```rust,ignore
fn main() {
    Application::new().run(|cx| {
        cx_query_gpui::init(cx, Client::builder().provide(Http::new()).build());
        cx_query_gpui::on_error(cx, |failure, cx| show_toast(failure, cx));
        // open windows…
    });
}
```

Writes are the app's code; what they change is invalidated after:

```rust,ignore
api.post_tweet(text).await?;
cx.invalidate(&Timeline::Latest);
```

Without gpui, and in tests, the same queries run on a client of their own:

```rust,ignore
let client = Client::builder().provide(Http::new()).build();
let user = cx_query::block_on(client.fetch(User { id: 1 }))?;
```

### Before and after in a view

A list view written by hand carries its own loading state:

```rust,ignore
struct PartsList {
    app: WeakEntity<AppState>,
    folder: Option<PathBuf>,
    generation: u64,
    parts: Option<Arc<Vec<Part>>>,
    loading: bool,
}
// + new(), reset(), ensure_parts(): spawn, compare the generation,
//   write back, notify — about 40 lines
// + in render: `if self.folder != folder { self.reset(..) }`
```

With a query, the view keeps what it owns and asks for the rest:

```rust,ignore
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Parts {
    pub folder: PathBuf,
}

impl Query for Parts {
    type Output = Vec<Part>;

    async fn fetch(&self, ctx: &FetchCtx) -> anyhow::Result<Vec<Part>> {
        ctx.depends_on(Revision::folder(&self.folder));
        read_parts(&self.folder)
    }
}

struct PartsList {
    app: WeakEntity<AppState>,
}

impl Render for PartsList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(folder) = self.folder(cx) else { return div() };
        let parts = match cx.query(Parts { folder }) {
            Loading => return loading_rows(8),
            Failed(e) => return error_state(e),
            Ready(parts) => parts,
        };
        list(parts.iter().map(part_row))
    }
}
```

Gone: the four fields, `reset`, `ensure_parts` and the generation check.
Switching folders changes the key, so it is simply another query; the old
folder's list stays cached, and switching back shows it at once.

## Writing queries

Patterns that came out of moving a large desktop app's lists onto
cx-query.

- **Everything the fetch reads belongs in the key.** A list of an install
  takes the install's path as a field. Changing the install changes the
  key, so stale results are never shown for the wrong install, and no
  generation counter is needed.
- **Levels of keys are enum variants.** TanStack builds hierarchies from
  array prefixes (`['todos', 'list', filters]`). Here the hierarchy is a
  type: `Timeline::Latest`, `Timeline::User(id)`, invalidated with
  `invalidate_all::<Timeline>()` or `invalidate_where(..)`.
- **Shape the output for the view.** A fetch that returns a list grouped
  the way the view shows it (by kind, by category, by slot) leaves render
  only reading. Filtering by kind in every frame is work the fetch can do
  once.
- **Cache the minimum the view needs, values the source lacks included.**
  A folder's cards with each card's date, a model list with titles read
  from the files: values the raw listing lacks are added in the fetch and
  cached with it. The order the user picks (by date, by name) is applied by
  the view; sorting is a view concern and stays outside the query.
- **Let the code that reads the source name it.** When a fetch calls a
  loader that decides which folder to read, the loader should also expose
  that folder (`fn lists_dir(root) -> PathBuf`) and the query passes it to
  `depends_on`. Otherwise the query and the loader can drift apart
  silently.
- **Use a folder revision to notice added files.** `Revision::file` on the
  files read misses a file that was added. `Revision::folder` stamps the
  folder's entries, so a new or removed file moves it.
- **A fetch that reads many files may name no source.** It is then fetched
  again on every invalidation instead of being checked. That is a fine
  start; give it a revision when the reload becomes slow.
- **A root query for a shared context.** When many catalogs read from one
  install, make the install itself a query (`Install { path }`: it checks
  the folder is an install, `Revision::fixed()`) and have every catalog
  ask for it first. Choosing the install again invalidates that one entry;
  the invalidation reaches every catalog. Adding a catalog later needs no
  new line in the "reload everything" code.
- **Share heavy resources as queries of their own.** When several
  catalogs open the same archives, split the opening into layers, each a
  query (`Layer { root, kind }`), and build each catalog's view of the
  files from the layers it needs. Each layer is read once however many
  catalogs stack it. Measure the layers first; the slowest one is usually
  not the one you expect.
- **Existence checks do not retry.** A query that only checks a folder is
  an install fails at once for a wrong folder; with the default retry
  the user would wait seven seconds to see the error. Give it
  `Options { retry: Some(Retry::NEVER), ..Options::INHERIT }`.
- **Compare outputs that can come back equal.** Implement
  `Query::same(old, new)` (`old == new` for a `PartialEq` output). A file
  saved again with the same content then changes nothing downstream.
- **Data the app writes is not a query.** A library the app itself
  appends to and saves (a list of generated items, with ids the app hands
  out) is app state; it needs mutations, which cx-query does not have.

## Options

An option is set at three levels; the nearer wins.

1. **The library's defaults**, listed below. They are TanStack Query's.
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

### Why TanStack's defaults

The defaults were the longest discussion in the design. A desktop app
that reads large folders has a different mental model from a web app:

- Lists of rooms or cards hardly ever change. Scanning the file system is
  heavy, so it should not run on its own; an explicit reload button is
  better than refreshing on focus.
- Fetched once at start, the data can be kept until the app quits.
- Some lists take tens of seconds to build. Reading those again
  unasked is far worse than showing data that is a little old.

One option was to make "fresh until invalidated" the library's default.
It was rejected for the library: as a library of its own, cx-query is
worth more when someone coming from TanStack can predict what it does.
TanStack's documentation and TkDodo's articles then hold here as written.
TanStack's defaults are also chosen with care: a `stale_time` of 0 keeps
web apps from showing old data by accident.

So the defaults are TanStack's, and each layer above states its own
reason once:

- **The client** states the app's policy: "nothing moves until I press
  reload". The desktop example above is that line. No query has to repeat
  `Never`.
- **The query type** states what its data is: a timeline that goes stale
  after 30 s says so in its own `options`. Whoever wrote the fetch knows how
  long it takes and how often its data changes, so the decision sits next
  to the fetch, as TanStack recommends `queryOptions` written with the
  query (co-location).

The query's options are `Option`s so that "said nothing" and "chose the
same value as the default" stay apart; otherwise nobody could tell whether
a query overrides the client's choice or inherits it.

With revisions, the library's defaults are practical for files too: a
`stale_time` of 0 on a file-backed query costs a `stat` per check, not a
read. An app that still picks `Never` does so for its policy, not for the
cost.

## FetchCtx

| Call | Does |
|---|---|
| `ctx.query(q).await` | the other query's `Arc<Output>`; records it as a dependency |
| `ctx.try_get::<T>()?` | the provided handle of type `T`, or a missing-dependency error |
| `ctx.get::<T>()` | the provided handle of type `T`, panicking if absent |
| `ctx.depends_on(revision)` | a source this entry is read from, with its revision now |
| `ctx.cancelled()` | whether anyone still waits, for long synchronous work that stops early |

`ctx.query` is lazy: it starts or joins the other query when awaited.
Use `ctx.try_get::<T>()?` when missing configuration should be reported
by the query. The client skips retries for that error. If query code
panics, the caller receives a `FetchPanicked` error after unwinding.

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

### Stale time decides when; revisions decide whether

TanStack's model is "past its stale time, the data counts as old, and the
next trigger fetches it". Revisions add an HTTP-like step in between:

- `stale_time` says **when to check**.
- Triggers say **what makes a check happen**: a view starting to ask
  (mount), the window's focus, an invalidation, an interval.
- The revision says **whether to fetch**: when the sources did not move,
  the entry is fresh again with no fetch, like a `304 Not Modified`. A
  query with no revision (a web API's timeline) is simply fetched.

One model covers both: file-backed queries check with a `stat`, network
queries lengthen `stale_time`.

The reload button benefits most. `invalidate_all` on a list whose folder
did not move returns at once with a `stat`; a list that takes tens of
seconds to build is not built again unless something changed. The button
can be pressed without hesitation.

### Where the ideas come from

- **Recorded dependencies and the check** follow Salsa (the incremental
  engine under rust-analyzer): a memo stores what it read, and a check
  walks those reads instead of computing again.
- **"Same output, nothing changed downstream"** is Salsa's backdating. A
  value computed again that equals the old one keeps the old one's change
  count, so dependents stay valid. SWR and Riverpod also compare a new
  value with the old one before notifying.
- **A source that moved during the fetch** is the race every cache meets:
  the client compares the revisions it recorded at read time with the
  sources at commit time, and an output read from a source that moved is
  kept but marked stale.

## Invalidation

| Call | Marks |
|---|---|
| `client.invalidate(&q)` | that key |
| `client.invalidate_all::<Q>()` | every key of type `Q` |
| `client.invalidate_where(|q: &Q| ..)` | the keys of type `Q` that match |

Marked entries in use are fetched again now; the others when next asked
for. An invalidation reaches the entries that depend on a marked one, and
an output that comes back the same stops it there. Levels of keys are enum
variants: `Timeline::Latest`, `Timeline::User(id)`. An invalidation that
lands during a fetch lets the fetch end, marks its output stale and fetches
again.

Invalidating through dependencies is a step past TanStack Query, which
only matches keys. Here `ctx.query` records which entries read which, so
invalidating `User` reaches `Repos`. When `User` comes back equal, the
walk stops there and nothing redraws.

### Writes and mutations

cx-query reads. It has no `mutate` returned from a hook for the view to
call (SWR's style): writes are ordinary app code, and the app invalidates
what they changed when they finish.

```rust,ignore
api.post_tweet(text).await?;
cx.invalidate(&Timeline::Latest);
```

Writing data touches the app's own state, where there is no single right
answer yet, so the library stays out of it. An optimistic update
(TanStack's `setQueryData`) can be added once a real use needs it.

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

### The timeline example

Think of a Twitter-like app showing `cx.query(Timeline::Latest)`:

```rust,ignore
match cx.query(Timeline::Latest) {
    Loading => spinner(),
    Failed(e) => retry_view(e),     // only while nothing was ever fetched
    Ready(tweets) => list(tweets),  // a failed refresh still shows the last timeline
}
```

When a refresh fails, the user is better served by the timeline fetched
last time than by an error page. The failure still has to show somewhere,
so it goes to one hook that raises a toast. TanStack Query v5 removed
`onSuccess`/`onError` from `useQuery` for the same reason: a callback per
view fires once per view, and three views showing one timeline would raise
three toasts. One hook on the client reports each failure once.

The three states stay a three-way `match`. TanStack keeps "has data" and
"is fetching" as separate fields, which makes "data, but the refresh
failed" hard to miss and costs more code in every view. With three states,
a failed refresh hides inside `Ready`; the one hook makes sure it is still
seen.

A practical split that follows: a **first** failure shows where the list
would be (`Failed`), and the hook raises a toast only when
`failure.kept_output` is true, when the view goes on showing old data and
would hide the error. Each failure then shows exactly once.

### Retries

Retries back off: `min(1 s × 2ⁿ, 30 s)`, three times by default, inside
one fetch. A dependent never retries for its dependency's failure: that
query retries itself, and a dependent that retried too would multiply the
attempts at every level. The rule comes from Riverpod, which does the same.

A render does not retry a failed entry in a loop: `read` starts the first
fetch and the check of an invalidated entry, and a failed entry waits for
the next trigger (a view starting to ask, focus, an invalidation).

## Cycles

The client keeps which in-flight fetch waits on which. A fetch joining
another that waits, directly or through others, on the first fails with an
error naming the chain, across tasks and threads alike.

The first design kept the call path in each `FetchCtx`. That misses a
cycle made by joining: two fetches that each join the other's in-flight
fetch never see the cycle on their own path, and wait forever. A
wait-for table, checked before joining, finds it. Salsa detects cycles
across threads the same way.

## Threads and runtimes

`Threads` (the default runtime) is four threads that poll fetches and one
that keeps timers for retries and intervals. A `Runtime` is anything that
spawns a boxed future and sleeps, so an app can run fetches on its own
executor instead.

- A fetch's synchronous part holds a thread while it runs. Several heavy
  fetches started at once (prefetches at startup that each take tens of
  seconds) can fill the four threads and make light queries wait. Give
  such an app a wider pool, or a runtime of its own for the heavy ones.
- `cx_query::block_on(future)` drives a future from synchronous code. It
  belongs on threads that are not the UI's: a worker thread of another
  library (an image loader's lane reading a catalog to find a picture),
  tests, command-line tools.
- `Client::fetch` is async and fetches when stale; from a UI thread, use
  `cx.fetch(q)` in gpui, which returns a `Task`.

## In gpui

`cx-query-gpui` adds to a view's `Context<V>` (`QueryView`) and to `App`
(`QueryApp`):

| Call | Gives |
|---|---|
| `cx.query(q)` | `Fetched<Output>` now, in a render; starts the fetch on a miss |
| `cx.fetch(q)` | a `Task` of the output, for listeners and async code |
| `cx.prefetch(q)` | starts the fetch and keeps the entry |
| `client.peek(&q)` | the output held now, if any; starts nothing (`getQueryData`) |
| `cx.invalidate(&q)`, `_all`, `_where` | the client's invalidation |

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

### No entity, no subscription

The view holds nothing for its queries. gpui-query, an earlier take on
TanStack Query for gpui, hands a view an `(Entity, Subscription)` pair in
its constructor and asks the view to keep them in fields; its keys are
strings, and its fetch function is passed at the call site, next to the
key. cx-query keeps the view's side to one call in render:

- The client keeps, for each view, the queries it asked for in the frame
  being drawn. A frame opens at the first ask and closes when gpui runs
  its deferred work.
- At the view's next render, queries it no longer asks for are let go.
  When the view is released, all of them are.
- An entry notifies the views observing it when what they show changes:
  the output, a refresh starting or ending that a view saw, an error.
  Changes are batched on the main thread.

### Rules for a view

- `cx.query` may be called any number of times in a render. The same key
  gives the same entry and one fetch.
- `cx.query` is for rendering. Actions (a click, a key, a background task)
  use `client.peek(&q)` to take what is listed now without starting
  anything, or `cx.fetch(q)` to wait for it. A `read` in an action would
  start a fetch the user never asked for, and a heavy one at that.
- `cx.prefetch(q)` starts work early, for example a slow list when the
  app starts, so it is ready when its sheet opens.
- Data that is refreshing stays `Ready(old)` with `refreshing()` true; the
  list does not empty for a reload that takes seconds.

### Loading, empty and error views

Every list ends up with the same three branches, so an app does well to
make them shared components once:

- an **empty state** and an **error state**: centered, an icon and a
  message in the secondary text color;
- **skeletons** shaped like the real layout: the real row or tile
  component given a loading form (`Row::loading()`), so the placeholder
  goes through the same layout code and never jumps. A list skeleton, a
  grid skeleton and a section skeleton cover most screens.

A screen with much code in its branches can be split into a passive view
that takes `&Data<Output>` and only draws.

### Early returns

Instead of a flat `match`, a render can return early from the branches
that have no data:

```rust,ignore
let parts = match cx.query(Parts { folder }) {
    Loading => return loading_rows(8),
    Failed(e) => return error_state(e),
    Ready(parts) => parts,
};
```

The language allows shorter forms, none of them built in yet:

- **`?`**: a `Fetched::ready()` returning `Result<Data<T>, Status>`, where
  `Status` is loading or failed and renders the shared component. The body
  becomes `fn body(cx) -> Result<Div, Status>` with
  `let parts = cx.query(q).ready()?;`, and the render calls
  `body(cx).unwrap_or_else(Status::view)`. The function boundary works like
  a React Suspense boundary.
- **A macro**, after `std::task::ready!`: `let parts = ready!(cx.query(q));`
  returning the shared component itself.
- **Drop guards** play the part of `defer`.

The catch is the one Suspense has: a `?` on the first query means the
second `cx.query` is never called, so the second list does not start
loading until the first arrives (a waterfall). Since a view lets go of
queries it did not ask for in a render, it also loses its hold on them.
The fix is to call every `cx.query` first and `?` them after. Early
returns and Suspense divide opinion, so the library keeps the three-way
`match` and leaves the style to the app.

### The prelude

`cx_query_gpui::prelude` brings `Loading`, `Ready` and `Failed` with the
traits. A name that meets another of the same name is a compile error, never
a silent match; `Fetched::Ready(..)` always works, and `use Fetched::*;`
inside one function opens the names there alone.

Rust's own prelude does the same for `Ok`/`Err` and `Some`/`None`; a
library cannot add to it, but a prelude of its own is the usual answer.
Glob imports are the weakest names:

- A `Failed` defined or imported by name wins silently, and the `match`
  then fails to type-check.
- Two globs bringing the same name (another prelude, `Poll::*`'s `Ready`)
  are an "ambiguous" error only where the name is used.
- A misspelled `Loadng` would bind anything, but rustc rejects it by
  default (`bindings_with_variant_name`).

Returning `Option<Result<Arc<T>>>` would need no import (`None`,
`Some(Ok(user))`, `Some(Err(e))`), but `None` for "loading" reads poorly
and nests one level deeper.

## Design notes

### Compared with similar libraries

| Library | Took | Left |
|---|---|---|
| TanStack Query | stale time, gc time, invalidation, triggers (mount, focus, interval), retries backing off, a started fetch finishing, one error hook (v5), `isFetching`, `getQueryData`, the defaults | string-array keys and their hashing, `mutate` |
| SWR | returning the old reference when the value is equal | `mutate` returned to the view, a cache that grows without bound, a 2 s dedup window after a fetch |
| Riverpod | arguments as the key, dependencies from `watch`, a dependent not retrying its dependency's failure, notifying only on change | code generation for keys |
| Salsa | recorded dependencies, the check before computing again, backdating, cycle detection by a wait-for graph | durability (for now), a global revision counter |
| gpui-query | — | string keys, the fetch passed at the call site, entities and subscriptions held by views, "start only when idle" dedup |
| Zed's own code | `HashMap<Key, Shared<Task>>` for one fetch per key, the plain gpui shape | — |

### Decisions

- **Three states**, with a failed refresh kept as `Ready(old)`, and
  failures reported to one hook.
- **A started fetch runs to its end.** One not yet started that nobody
  waits for is skipped. A virtual list that drops a row for one frame
  while scrolling then does not throw away a heavy load; long synchronous
  work can still stop early by checking `ctx.cancelled()`. TanStack and
  common image loaders do the same; Riverpod waits one frame before
  disposing.
- **Freshness is TanStack's** stale time and invalidation. SWR's style,
  where the hook returns a `mutate` for the view to call, did not fit.
- **Revisions as ETags**, checked only when a trigger fires, and only for
  entries in use; unused entries are checked when next asked for.
- **Invalidation walks dependencies** and stops at an equal output.
- **Cycles by a wait-for table.**
- **Entries live by use**: gc time after the last view lets go, plus an
  optional capacity by count or weight.

### Left out for now

- **Mutations.** Writes are the app's code followed by an invalidation.
- **Infinite and paged queries.**
- **Keeping the previous key's data** while a new key loads
  (`keepPreviousData`).
- **Durability** (Salsa): skipping checks of data that rarely changes.
  Data read from an install changes rarely, so it may pay; measure the
  check's cost first.
- **Progress** for fetches that take tens of seconds: `ctx.progress(0.4)`
  read by the view as `fetched.progress()`, as Riverpod 3 has.
- **Persistence across launches**: for a list that takes tens of seconds
  every launch, keep `Output: Serialize` on disk and use it while its
  revision holds, the way an image cache keeps images.
- **Keeping the dependency edges of evicted entries.**

### Images are another library

Images go through an image loader such as peko, data through cx-query.
Someone who only shows images takes the image library, someone who only
fetches data takes cx-query, and both read alike: typed requests, one load
per key, revisions. The two share the shape of their single-flight core
but not its code; the common part is cut out only once both have settled
and prove to be the same.

An image loader's worker threads can read catalogs from the same client:
a thumbnail loader that needs the catalog to find a picture calls
`block_on(client.fetch(Catalog { .. }))` on its own thread, so the catalog
the sheet lists and the one the thumbnails read are one entry.

## Development

Run `cargo test --workspace --all-features` from the repository root.
