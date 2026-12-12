# HTTP clients and middleware

Supply your HTTP or API client with `Client::builder().provide(api)` and
retrieve that same type in a fetch with `ctx.try_get::<AppApi>()?`.
The query client shares the fetch and caches its typed result. Your API
client owns authentication, response handling, and HTTP request budgets.

## Authorization and rate limits

Attach `Authorization` in the session's API client or middleware. That
keeps credentials out of query keys and lets all calls share the same
credential refresh policy. A client per session keeps the cached results
in the right account.

Put the rate limiter at that same boundary so both queries and writes
share it. Ask it for a permit before sending a request and pass it the
response status and headers before converting the response to an error
or decoding the body. For APIs such as Discord, this includes the
rate-limit headers on successful responses and `Retry-After` on HTTP
429. A limiter that uses the JSON `retry_after` fallback needs access to
the error body as well. Read the details in the
[Discord rate-limit documentation](https://docs.discord.com/developers/topics/rate-limits).

In this example, the reqwest transport uses the app's shared limiter
and an authorization header value. Enable reqwest's `json` feature
to decode the response.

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

This example reports the response metadata and propagates HTTP errors.
If your API client owns retries, set the query's
`Options { retry: Some(Retry::NEVER), ..Options::INHERIT }` so the query
layer uses that policy. See the [reqwest response API](https://docs.rs/reqwest/latest/reqwest/struct.Response.html).

## Use reqwest on Tokio

Provide an existing `reqwest::Client` directly, or provide an app API
client that wraps it. Enable cx-query's `tokio` feature to pass your
time-enabled Tokio runtime's handle directly. The runtime must remain
alive while the query client uses it.

```rust,ignore
use cx_query::Client;
use tokio::runtime::Handle;

fn query_client<A: Send + Sync + 'static>(handle: Handle, api: A) -> Client {
    Client::builder().runtime(handle).provide(api).build()
}
```

Pass `runtime.handle().clone()` from outside Tokio or call `Handle::current()`
inside it. In `Query::fetch`, await the provided client's API method. See the
[HTTP example](crates/cx-query/examples/http.rs) for both `Response::json`
and `Response::bytes`.

## Use reqwest in the browser

Build for `wasm32-unknown-unknown` and use the default browser runtime.
Enable reqwest's `json` feature and provide a shared `reqwest::Client`
with `Client::builder().provide(http)`. Use `Browser::run_local` around
the browser request and decoding, returning the owned model to the query.
For binary responses, return the result of `Response::bytes`.

```rust,ignore
use cx_query::runtime::Browser;

// Inside Query::fetch or InfiniteQuery::fetch_page
let http = ctx.try_get::<reqwest::Client>()?.clone();
let data: TodoData = Browser::run_local(async move {
    let response = http.get(url).send().await?.error_for_status()?;
    Ok(response.json().await?)
}).await?;
```

Browser requests use Fetch and follow the browser's origin policy.
With GPUI Web, `WebPlatform::fetch_http_client()` is another client you
can provide to queries. It exposes a `Send` future for browser requests.

## Use a generated client

Provide the generated API client or wrap its endpoint methods in an
app type. Provided handles and query results must be
`Send + Sync + 'static`, and the fetch future must be `Send`. Match the
query runtime to the client the generator uses.

If the generated method returns only the decoded model, install
authentication and rate-limit handling in its transport or middleware so
response metadata is available there. For example, OpenAPI Generator's
Rust `reqwest` and `reqwest-trait` templates support
`supportMiddleware=true`. Consult the
[Rust generator options](https://openapi-generator.tech/docs/generators/rust/).

## Use a blocking client

Provide a shared `ureq::Agent` when using ureq. Enable ureq's `json`
feature and offload blocking requests to a blocking pool so they leave
query workers free to poll other tasks.

```rust,ignore
let agent = ctx.try_get::<ureq::Agent>()?.clone();
let data: TodoData = blocking::unblock(move || {
    let mut response = agent.get(&url).call()?;
    response.body_mut().read_json()
})
.await?;
```

Put rate-limit handling in ureq's agent middleware. Configure
`http_status_as_error(false)` when the middleware or caller needs to read
the status and headers on unsuccessful responses, and check the status
before decoding a success body. See the
[ureq middleware API](https://docs.rs/ureq/3.5.2/ureq/middleware/index.html).
