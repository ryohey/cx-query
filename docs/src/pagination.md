# Pagination

## Infinite lists

An `InfiniteQuery` key names the whole list. Its page parameter can be an
API cursor, a page number, or an offset.

```rust,ignore
use cx_query::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Messages(u64);

impl InfiniteQuery for Messages {
    type Page = MessagePage;
    type PageParam = Option<String>;

    fn initial_page_param(&self) -> Self::PageParam {
        None
    }

    async fn fetch_page(&self, cx: &FetchContext, before: &Self::PageParam) -> anyhow::Result<MessagePage> {
        cx.try_get::<MessageApi>()?.history(self.0, before.as_deref()).await
    }

    fn next_page_param(&self, last: &MessagePage, _: &Self::PageParam) -> Option<Self::PageParam> {
        last.next_cursor.clone().map(Some)
    }
}
```

Wrap it in `Infinite` to get the key for the whole list. It is an
ordinary query key: in GPUI, read it with `cx.query(key.clone())` inside
`cx.with_queries`.

```rust,ignore
let key = Infinite(Messages(channel_id));

cx.with_queries(|cx| match cx.query(key.clone()) {
    Loading => loading_rows(8),
    Ready(data) => list(data.pages().flat_map(|page| &page.messages)),
    Failed(error) => error_state(error),
})
```

### Load more

To load the next page while scrolling, pass the snapshot you rendered.

```rust,ignore
let displayed = data.output().clone();
list_state.set_scroll_handler(move |event, _, cx| {
    if event.visible_range.end.saturating_add(8) >= event.count {
        cx.request_next_page(&key, &displayed);
    }
});
```

It starts only if that snapshot is still current and there's a next page.
For a Load more or Retry button, call `cx.fetch_next_page(&key)`. Outside
GPUI, await `client.fetch_next_page(&key)`. It returns `Loaded`,
`Appended`, `Refreshed`, or `End`, and concurrent calls share one request.

Use `data.is_fetching_next_page()` to show a loading row and
`data.next_page_error()` to offer a retry while the loaded pages stay on
screen.

### Refresh and reset

`client.invalidate(&key)` refreshes the loaded pages in order with fresh
cursors. If a page fails, a retry resumes from that page. Implement
`max_pages` to keep only the newest pages. `client.reset(&key)` goes back
to the first page and keeps the views that observe it.

The API follows
[TanStack Query's infinite queries](https://tanstack.com/query/latest/docs/framework/react/guides/infinite-queries).

## Numbered pages

For direct page navigation, put the page number in a regular `Query` key.
To keep the previous page on screen while the next one loads, use
`query_with_previous`.

```rust,ignore
cx.with_queries(|cx| match cx.query_with_previous("results", filters.clone(), page_key) {
    WithPrevious::Ready(page) => render_rows(&page, page.has_next),
    WithPrevious::Placeholder(page) => render_rows(&page, false),
    WithPrevious::Loading => loading(),
    WithPrevious::Failed(error) => error_view(&error),
})
```

The first argument is a slot that's unique within the view. The second is
a group. A placeholder is only shown for a key in the same group, so put
the account and filters there. The cache still stores each page under its
own key.
