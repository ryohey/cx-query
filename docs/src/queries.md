# Writing queries

## Put every input in the key

The query value is the cache key. Include everything the fetch reads:
the user id, the folder, the filters, the page. When an input changes,
the key changes, so a view never shows a result made for something else.
There is no generation counter to keep.

Use enum variants for related keys.

```rust,ignore
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Timeline {
    Latest,
    User(u64),
}
```

`client.invalidate_all::<Timeline>()` then marks every timeline at once.

## Provide your app's clients

Pass shared handles to the client at startup. A fetch reads them by type.

```rust,ignore
let client = Client::builder()
    .provide(api.clone())
    .build();
```

```rust,ignore
impl Query for Catalog {
    type Output = Vec<Item>;

    async fn fetch(&self, ctx: &FetchContext) -> anyhow::Result<Vec<Item>> {
        ctx.try_get::<CatalogApi>()?.items(self.0).await
    }
}
```

`try_get` returns an error when the handle is missing, and the client
doesn't retry that error. `get` panics instead. Keep credentials in the
handle, not in the key, and give each signed-in session its own client.

## Build on other queries

A fetch can await another query. The call joins or starts that query and
records it as a dependency.

```rust,ignore
impl Query for Repos {
    type Output = Vec<Repo>;

    async fn fetch(&self, ctx: &FetchContext) -> anyhow::Result<Vec<Repo>> {
        let user = ctx.query(User { id: self.user }).await?;
        ctx.try_get::<Api>()?.repos(&user.login).await
    }
}
```

Every view that shows the user shares the same `User` entry. When `User`
is invalidated, `Repos` is checked too.

Use this for heavy resources as well. If several lists read one large
archive, make opening the archive a query of its own. It's read once no
matter how many lists use it.

## Name your sources

When a fetch reads files, name them to the client as sources.

```rust,ignore
async fn fetch(&self, ctx: &FetchContext) -> anyhow::Result<Vec<Part>> {
    ctx.depends_on(Source::folder(&self.folder));
    read_parts(&self.folder)
}
```

| Source | Changes when |
| --- | --- |
| `Source::file(path)` | the file's size or modification time changes |
| `Source::folder(path)` | an entry in the folder is added, removed, or changed |
| `Source::fixed()` | never; the output depends only on the key |

A check of a stale entry stamps its sources again and fetches only if
one moved, like an HTTP `304 Not Modified`. A fetch that names no source
is fetched again on every check. That's fine to start with.

## Skip updates that change nothing

Implement `same` when outputs can be compared.

```rust,ignore
fn same(old: &Self::Output, new: &Self::Output) -> bool {
    old == new
}
```

When a refetch returns an equal value, the entry keeps the old one. No
dependent goes stale and no view redraws.

## Shape the output for the view

Return the data the way the view shows it, grouped and with any values
the source lacks. Render then only reads. Keep sorting and filtering
that the user controls in the view.

## Keep app state out

Queries hold data read from elsewhere: a server, files, an install
folder. What the app owns and edits, such as the selection or a document
being written, stays in the app. Writes are your own code followed by an
[invalidation](freshness.md#invalidate-after-a-write).
