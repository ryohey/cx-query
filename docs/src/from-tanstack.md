# Coming from TanStack Query

Most of what you know carries over. The query key, `staleTime`, `gcTime`,
invalidation, infinite queries, and the refetch triggers mean the same
things here. The differences come from Rust and GPUI, not from a new model.

## The key is the value

There is no `queryKey` array. The query's own value is the key, and its
type says which data it is:

```rust,ignore
// ['post', uri]            → Post(uri)
// ['profile', did]         → Profile(did)
// ['post-feed', feed, {}]  → Infinite(Feed { feed, params })
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Post(String);

impl Query for Post {
    type Output = PostView;

    async fn fetch(&self, cx: &FetchContext) -> anyhow::Result<PostView> {
        cx.try_get::<Agent>()?.get_post(&self.0).await
    }
}
```

The `queryFn` lives on the type, so every view that asks for `Post(uri)`
fetches it the same way. A key prefix such as `['post-feed']` is the type:
`client.invalidate_all::<Infinite<Feed>>()`.

## Names side by side

| TanStack Query | cx-query |
| --- | --- |
| `useQuery({queryKey, queryFn})` | `cx.query(Post(uri))` inside `cx.with_queries` |
| `isPending` / `data` / `error` | `Loading` / `Ready(data)` / `Failed(error)` |
| `isFetching`, `isRefetching` | `data.is_refreshing()` |
| an error with data still shown | `Ready(data)` with `data.error()` |
| `enabled: false` | don't call `cx.query` in that branch |
| `select` | compute in `render`; `Query::same` keeps equal outputs |
| `placeholderData: keepPreviousData` | `cx.query_with_previous(..)` |
| `useInfiniteQuery` | `impl InfiniteQuery`, asked for as `Infinite(key)` |
| `initialPageParam`, `getNextPageParam` | `initial_page_param`, `next_page_param` |
| `fetchNextPage`, `hasNextPage` | `cx.fetch_next_page(&key)`, `data.has_next_page()` |
| `maxPages` | `InfiniteQuery::max_pages` |
| `staleTime: Infinity` | `StaleTime::Never` (stale only when invalidated) |
| `gcTime: Infinity` | `GcTime::Never` |
| `refetchInterval` | `Interval::Every(duration)` |
| `refetchOnWindowFocus` | `refetch_on_focus` and `cx_query_gpui::refetch_on_focus` |
| `refetchOnMount` | `refetch_on_use` |
| `retry`, `retryDelay` | `Retry::times(n).backoff(first, max)` |
| `useQueryClient()` | `cx_query_gpui::client(cx)` |
| `queryClient.fetchQuery` | `cx.fetch(q)` or `client.fetch(q).await` |
| `queryClient.prefetchQuery` | `client.prefetch(q)` |
| `queryClient.getQueryData` | `client.peek(&q)` |
| `queryClient.getQueriesData` | `client.peek_all::<Q>()` |
| `queryClient.setQueryData` | `client.set(&q, output)` |
| `invalidateQueries({queryKey})` | `invalidate(&q)`, `invalidate_all::<Q>()`, `invalidate_where(..)` |
| `resetQueries` | `reset(&q)`, `reset_all::<Q>()`, `reset_where(..)` |
| `QueryCache({onError})` | `cx_query_gpui::on_error` |
| `useMutation` | an async block in a listener; see below |

`query.data` in TanStack can be `undefined` while loading. Here the three
states are an enum, so the compiler asks for the loading and error
branches.

## Why `with_queries`

Hooks know which component is rendering. A GPUI `render` doesn't, so
`cx.with_queries` marks the render: the queries asked for inside it are
the ones the view uses, and a query it stops asking for is let go, as
when a component unmounts.

## Infinite lists need `Infinite(..)`

Rust can't make every `InfiniteQuery` a `Query` as well, so the list's key
is wrapped: `cx.query(Infinite(Feed { .. }))`. Forgetting the wrapper is a
compile error that says so.

## Mutations

There is no `useMutation`. A write is an async block in a click listener:
do the write, then tell the cache. What `onMutate`, `onError`, and
`onSettled` do becomes plain code around the `await`.

```rust,ignore
// onSuccess: invalidate
cx.spawn(async move |_, cx| {
    if agent.post(draft).await.is_ok() {
        cx.update(|cx| cx_query_gpui::client(cx).reset_all::<Infinite<Feed>>());
    }
})
.detach();
```

For an optimistic update of one key, `set` returns the output it replaced,
so the rollback is the same call:

```rust,ignore
// onMutate, onError
let client = cx_query_gpui::client(cx);
let old = client.set(&Profile(did.clone()), profile.with_following(true));
cx.spawn(async move |_, cx| {
    if agent.follow(&did).await.is_err() {
        if let Some(old) = old {
            client.set(&Profile(did), (*old).clone());
        }
    }
})
.detach();
```

When the same item sits inside many cached lists, such as a post that
appears in several feeds, a thread, and notifications, don't rewrite each
list. Keep what the user did in a GPUI entity and draw it over the
fetched data, as Bluesky's client does with its post shadows:

```rust,ignore
struct Likes(HashMap<PostUri, LikeState>);

// In the post row's render
let liked = likes.read(cx).0.get(&post.uri).map_or(post.viewer_liked, LikeState::liked);
```

The entity notifies every row that reads it, and the next fetch brings the
server's count.

## Showing what another screen fetched

Opening a thread from a feed can show the post at once. Find it in the
cached feeds and put it under the thread's key before the view asks:

```rust,ignore
let client = cx_query_gpui::client(cx);
let post = client
    .peek_all::<Infinite<Feed>>()
    .into_iter()
    .flat_map(|(_, feed)| feed.pages().flat_map(|page| page.posts.clone()).collect::<Vec<_>>())
    .find(|post| post.uri == uri);
if let Some(post) = post {
    client.set(&Post(uri.clone()), post);
}
```

## Where Rust idiom won

- **Typed keys instead of arrays.** A misspelled key is a compile error,
  and two features can't build the same key for different data.
- **`anyhow::Result` from `fetch`.** Errors carry their chain to the
  `on_error` hook; `?` works on any error type.
- **No `mutate` handle.** GPUI listeners already run async code with the
  app at hand, so a second way to run it would only add rules.
- **Options are methods.** `Options::new().stale_time(..)` leaves room
  for new options without breaking your code.
