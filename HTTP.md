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
client that wraps it. Async reqwest needs Tokio. Create the query client
with a `Runtime` adapter so its fetch futures and timers run on your
Tokio runtime. In a GUI, keep the runtime alive for as long as your query
client needs it.

```rust,ignore
use cx_query::{BoxFuture, Client, Runtime};
use std::time::Duration;
use tokio::runtime::Handle;

struct TokioRuntime(Handle);

impl Runtime for TokioRuntime {
    fn spawn(&self, future: BoxFuture) {
        self.0.spawn(future);
    }

    fn sleep(&self, duration: Duration) -> BoxFuture {
        Box::pin(async move { tokio::time::sleep(duration).await })
    }
}

fn query_client<A: Send + Sync + 'static>(handle: Handle, api: A) -> Client {
    Client::builder()
        .runtime(TokioRuntime(handle))
        .provide(api)
        .build()
}
```

Use Tokio's `rt` and `time` features for the adapter. Pass
`tokio_runtime.handle().clone()` from the application's existing runtime.
Inside the query, await the provided client's API method in `Query::fetch`.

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

## Use the JSON helper

`cx-query-http` provides a ureq-based JSON GET helper. For a one-off
header, configure the request with `get_json_with`.

```rust,ignore
let data: TodoData = ctx.try_get::<cx_query_http::Http>()?
    .get_json_with(url, |request| request.header("Authorization", authorization))
    .await?;
```

To inspect response metadata with the helper, put your middleware on a
ureq agent and pass it to `Http::from_agent`. Configure
`http_status_as_error(false)` so that the middleware can inspect
non-success responses. The helper still returns a status error after
the middleware runs. See the
[ureq middleware API](https://docs.rs/ureq/3.5.2/ureq/middleware/index.html).
