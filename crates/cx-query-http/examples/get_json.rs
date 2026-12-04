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

fn main() -> anyhow::Result<()> {
    let url = std::env::args()
        .nth(1)
        .ok_or_else(|| anyhow::anyhow!("usage: get_json <todo-api-url>"))?;
    let client = Client::builder().provide(Http::new()).build();
    let todo = cx_query::block_on(client.fetch(Todo(url)))?;
    println!("{}: {}", todo.id, todo.title);
    Ok(())
}
