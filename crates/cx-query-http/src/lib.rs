//! A shared HTTP client for JSON reads inside typed queries. Provide an
//! [`Http`] once to the query client and get it from the fetch context.

use serde::de::DeserializeOwned;
use std::time::Duration;
use ureq::{RequestBuilder, typestate::WithoutBody};

/// A shareable HTTP client. Use [`Self::get_json_async`] in query fetches
/// so network requests leave the query runtime free to poll other work.
#[derive(Clone)]
pub struct Http(ureq::Agent);

impl Default for Http {
    fn default() -> Self {
        Self::new()
    }
}

impl Http {
    /// Create a client with a 30-second timeout per request.
    pub fn new() -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .build();
        Self::from_agent(ureq::Agent::new_with_config(config))
    }

    /// Use an agent with the application's connection and timeout settings.
    pub fn from_agent(agent: ureq::Agent) -> Self {
        Self(agent)
    }

    /// GET an absolute HTTP or HTTPS URL and decode JSON on the calling thread.
    pub fn get_json<T: DeserializeOwned>(&self, url: &str) -> anyhow::Result<T> {
        decode_json(self.get(url))
    }

    /// GET an absolute HTTP or HTTPS URL and decode JSON on a blocking pool.
    pub async fn get_json_async<T: DeserializeOwned + Send + 'static>(
        &self,
        url: &str,
    ) -> anyhow::Result<T> {
        self.get_json_with(url, |request| request).await
    }

    /// Customize a GET, for example with headers or query parameters, before
    /// sending it and decoding JSON on a blocking pool.
    pub async fn get_json_with<T: DeserializeOwned + Send + 'static>(
        &self,
        url: &str,
        configure: impl FnOnce(RequestBuilder<WithoutBody>) -> RequestBuilder<WithoutBody>,
    ) -> anyhow::Result<T> {
        let request = configure(self.get(url));
        blocking::unblock(move || decode_json(request)).await
    }

    fn get(&self, url: &str) -> RequestBuilder<WithoutBody> {
        self.0.get(url).header("Accept", "application/json")
    }
}

fn decode_json<T: DeserializeOwned>(request: RequestBuilder<WithoutBody>) -> anyhow::Result<T> {
    let mut response = request.call()?;
    if !response.status().is_success() {
        return Err(ureq::Error::StatusCode(response.status().as_u16()).into());
    }
    Ok(serde_json::from_slice(&response.body_mut().read_to_vec()?)?)
}
