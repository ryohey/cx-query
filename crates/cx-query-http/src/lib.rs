//! A shared HTTP client for JSON reads inside typed queries. Provide an
//! [`Http`] once to the query client and get it from the fetch context.

use serde::de::DeserializeOwned;
use std::time::Duration;

/// A shareable HTTP client. JSON reads block the calling thread, so use
/// them inside a query fetch on a background runtime.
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

    /// GET an absolute HTTP or HTTPS URL and deserialize a successful JSON response.
    pub fn get_json<T: DeserializeOwned>(&self, url: &str) -> anyhow::Result<T> {
        let mut response = self
            .0
            .get(url)
            .header("Accept", "application/json")
            .call()?;
        anyhow::ensure!(
            response.status().is_success(),
            "HTTP status {}",
            response.status()
        );
        Ok(serde_json::from_slice(&response.body_mut().read_to_vec()?)?)
    }
}
