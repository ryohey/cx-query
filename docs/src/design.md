# Design notes

## Where it came from

React's `useQuery` mattered less for its cache than for where it drew the
line. A custom hook hid where the data came from, so a screen could call
`useUserDetail(id)` next to where it needed it. That only works when the
same key is fetched once. If two components asking for the same user made
two requests, nobody would split the fetching up.

In Rust, the custom hook is the query type itself. `cx.query(UserDetail { id })`
names the data, and its `impl Query` says how to fetch it. The compiler
checks the key, its fields, and its output.

cx-query came out of moving a large desktop app's lists onto queries.
Each list had carried its own key, loading flag, generation counter, and
an `ensure_*` function called from render. With queries, those went away.

## What it isn't

cx-query isn't a general state manager.

- Queries hold data from outside that the app only reads, and whose
  freshness can be told.
- Views keep what the app owns and changes, such as the selection or
  which sheet is open.

That line keeps the query layer small.

## How it works

1. A query is a value. It's the key, so code never builds key strings.
2. A query fetches itself. There's no registration, so a feature keeps
   its queries next to the views that use them.
3. A fetch can await other queries. That records a dependency. Outside
   handles, such as an HTTP client, are provided by type.
4. One fetch runs per key at a time, and every caller waits for it. A
   fetch nobody waits for is skipped if it hasn't started. Once started,
   it runs to the end and its output is kept.
5. Entries live while they're used, plus their gc time.

Fetches run on the client's runtime. The default, `ThreadPool`, has four
workers. A fetch is async so that waiting on another query doesn't hold a
thread. Heavy synchronous work inside a fetch holds one only while it
runs. If many slow fetches start at once, give the client a wider pool.

`cx-query` doesn't depend on GPUI. GPUI's `Context` isn't `Send`, so a
fetch gets cx-query's own `FetchContext`. This also lets queries run in tests
and command-line tools.

## Decisions

- **TanStack Query's defaults.** Someone coming from TanStack can predict
  what cx-query does, and its docs apply. Apps state their own policy on
  the client, and queries state what's true of their data.
- **Options are set, or left to the level below.** "Not set" and "set
  to the default" stay apart, so you can tell whether a query overrides
  the client. They are set with chained methods, so new options can be
  added without breaking code that builds them.
- **Three states.** A failed refresh stays `Ready` with the old data, and
  failures go to one hook. TanStack Query v5 removed per-view `onError` for
  the same reason: three views would raise three toasts.
- **Sources work like ETags.** Stale time says when to check. A source's
  stamp says whether to fetch.
- **Invalidation follows dependencies** and stops at an equal output.
- **Dependents don't retry** their dependency's failures, so retries
  don't multiply at each level.
- **Cycles are found with a wait-for table**, which also catches two
  fetches joining each other across threads.
- **No mutation hook.** Writes are app code in a listener, followed by
  `invalidate`, `reset`, or `set` for an optimistic update.

## Compared with similar libraries

| Library | Took | Left |
| --- | --- | --- |
| TanStack Query | Stale and gc time, invalidation, triggers, retries, one error hook, infinite queries, `setQueryData`, the defaults | String-array keys, `useMutation` |
| SWR | Keeping the old value when the new one is equal | `mutate` returned to the view |
| Riverpod | Arguments as the key, dependencies from what a fetch reads, no retry for a dependency's failure | Code generation for keys |
| Salsa | Recorded dependencies, checking before recomputing, backdating, cycle detection | Durability, a global revision counter |
| gpui-query | Nothing | String keys, the fetch passed at the call site, subscriptions held by views |

## Not yet

- Progress for long fetches
- Keeping results on disk across launches
- Skipping checks of data that rarely changes (Salsa's durability)

## Images

Images go through [peko](https://github.com/ryohey/peko), data through
cx-query. Both use typed requests, one load per key, and revisions. A
peko loader can read a catalog from the same query client with
`block_on(client.fetch(..))` on its own thread.
