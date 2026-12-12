//! The errors the client adds to a fetch's own, and the report of a fetch
//! that failed.
//!
//! [`Client::fetch`](crate::Client::fetch) shares one fetch between its
//! callers, so the error it returns wraps the fetch's error: find these
//! with [`anyhow::Error::chain`] and `downcast_ref`.

use std::fmt;
use std::sync::Arc;

/// A fetch that failed after its retries, as the client reports it to
/// [`ClientBuilder::on_error`](crate::ClientBuilder::on_error).
#[derive(Clone)]
pub struct Failure {
    pub(crate) query: String,
    pub(crate) error: Arc<anyhow::Error>,
    pub(crate) kept_output: bool,
}

impl Failure {
    /// The query, by `Debug`.
    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn error(&self) -> &Arc<anyhow::Error> {
        &self.error
    }

    /// A refresh failed: the entry keeps its earlier output, so views go
    /// on showing that (`Ready`) and not the error.
    pub fn kept_output(&self) -> bool {
        self.kept_output
    }
}

impl fmt::Debug for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Failure")
            .field("query", &self.query)
            .field("error", &format_args!("{:#}", self.error))
            .field("kept_output", &self.kept_output)
            .finish()
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} failed: {:#}", self.query, self.error)
    }
}

/// A query a fetch awaited with
/// [`FetchContext::query`](crate::FetchContext::query) failed; the fetch is
/// not retried for it, since the query that failed retries itself.
#[derive(Debug)]
pub struct DependencyError {
    pub(crate) query: String,
    pub(crate) error: Arc<anyhow::Error>,
}

impl DependencyError {
    /// The query that failed, by `Debug`.
    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn error(&self) -> &Arc<anyhow::Error> {
        &self.error
    }
}

impl fmt::Display for DependencyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} failed: {:#}", self.query, self.error)
    }
}

impl std::error::Error for DependencyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.error.as_ref().as_ref())
    }
}

/// A fetch waited, directly or through others, on itself.
#[derive(Debug)]
pub struct CycleError {
    pub(crate) chain: Vec<String>,
}

impl CycleError {
    /// The queries in the cycle, by `Debug`, from the one that asked back
    /// to itself.
    pub fn chain(&self) -> &[String] {
        &self.chain
    }
}

impl fmt::Display for CycleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a query waits on itself: {}", self.chain.join(" -> "))
    }
}

impl std::error::Error for CycleError {}

/// Query code panicked while a fetch was running.
#[derive(Debug)]
pub struct PanicError {
    pub(crate) message: String,
}

impl PanicError {
    /// The panic's message, when it was a string.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for PanicError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "query fetch panicked: {}", self.message)
    }
}

impl std::error::Error for PanicError {}

/// [`Client::reset`](crate::Client::reset) superseded the fetch this
/// caller was waiting for.
#[derive(Debug)]
#[non_exhaustive]
pub struct ResetError;

impl fmt::Display for ResetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("query was reset while fetching")
    }
}

impl std::error::Error for ResetError {}

/// A handle that was not provided when building the client, asked for
/// with [`FetchContext::try_get`](crate::FetchContext::try_get).
#[derive(Debug)]
pub struct MissingHandleError {
    pub(crate) type_name: &'static str,
}

impl MissingHandleError {
    /// The handle's type, by [`std::any::type_name`].
    pub fn type_name(&self) -> &'static str {
        self.type_name
    }
}

impl fmt::Display for MissingHandleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "cx-query: no {} provided to the client", self.type_name)
    }
}

impl std::error::Error for MissingHandleError {}
