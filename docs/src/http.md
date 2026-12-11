# HTTP clients

cx-query doesn't come with an HTTP client. Provide yours with
`Client::builder().provide(api)` and read it in a fetch with
`ctx.try_get::<Api>()?`. Your client owns authentication, middleware, and
connection pools, and your writes share them.

## Authorization and rate limits

Attach `Authorization` in the session's API client or middleware. That
keeps credentials out of query keys. Give each session its own query
client so cached results stay in the right account.

Put the rate limiter at the same boundary so queries and writes share it.

```rust,ignore
use reqwest::header::AUTHORIZATION;

limits.acquire(route).await?;
let response = http
    .get(url)
    .header(AUTHORIZATION, authorization)
    .send()
    .await?;
limits.observe(route, response.status(), response.headers()).await;
let data: TodoData = response.error_for_status()?.json().await?;
```

If your API client retries on its own, set
`Options { retry: Some(Retry::NEVER), ..Options::INHERIT }` on the query.

## reqwest on Tokio

Enable cx-query's `tokio` feature and pass your runtime's handle.

```toml
cx-query = { git = "https://github.com/ryohey/cx-query.git", features = ["tokio"] }
reqwest = { version = "0.12", default-features = false, features = ["json", "rustls-tls"] }
tokio = { version = "1", features = ["rt", "time"] }
```

```rust,ignore
let client = Client::builder()
    .runtime(tokio::runtime::Handle::current())
    .provide(http)
    .build();
```

The runtime must stay alive while the query client uses it. The
[HTTP example](https://github.com/ryohey/cx-query/blob/main/crates/cx-query/examples/http.rs)
fetches JSON and image bytes this way.

```sh
cargo run --locked -p cx-query --features tokio --example http -- https://jsonplaceholder.typicode.com/todos/1 https://httpbin.org/image/png
```

## Generated clients

Provide the generated client, or wrap its methods in an app type.
Provided handles and outputs must be `Send + Sync + 'static`, and the
fetch future must be `Send`. If a generated method returns only the
decoded model, handle auth and rate limits in its middleware. For
example, OpenAPI Generator's Rust `reqwest` templates support
`supportMiddleware=true`.

## Blocking clients

With a blocking client such as ureq, move the request to a blocking pool
so it doesn't hold a query worker.

```rust,ignore
let agent = ctx.try_get::<ureq::Agent>()?.clone();
let data: TodoData = blocking::unblock(move || {
    let mut response = agent.get(&url).call()?;
    response.body_mut().read_json()
})
.await?;
```

For the browser, see [WebAssembly](wasm.md).
