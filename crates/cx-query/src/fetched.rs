//! What a view sees of a query now.

use crate::flight::FetchKind;
use std::fmt;
use std::ops::Deref;
use std::sync::Arc;

/// A query's state for a view. `Failed` only while there is no output: a
/// refresh that fails keeps `Ready`, with the error in [`Data::error`].
#[derive(Debug)]
pub enum Fetched<T> {
    Loading,
    Ready(Data<T>),
    Failed(Arc<anyhow::Error>),
}

impl<T> Fetched<T> {
    pub fn data(&self) -> Option<&Data<T>> {
        match self {
            Fetched::Ready(data) => Some(data),
            _ => None,
        }
    }
}

/// A query's output, read through `Deref`.
pub struct Data<T> {
    pub(crate) output: Arc<T>,
    pub(crate) fetching: Option<FetchKind>,
    pub(crate) error: Option<FetchError>,
}

#[derive(Clone)]
pub(crate) struct FetchError {
    pub(crate) error: Arc<anyhow::Error>,
    pub(crate) kind: FetchKind,
}

impl<T> Data<T> {
    pub fn output(&self) -> &Arc<T> {
        &self.output
    }

    /// A fetch of newer data is running.
    pub fn is_refreshing(&self) -> bool {
        self.fetching.is_some()
    }

    /// The error of the last refresh, when it failed.
    pub fn error(&self) -> Option<&Arc<anyhow::Error>> {
        self.error.as_ref().map(|failure| &failure.error)
    }
}

impl<T> Deref for Data<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.output
    }
}

impl<T> Clone for Data<T> {
    fn clone(&self) -> Self {
        Self {
            output: self.output.clone(),
            fetching: self.fetching,
            error: self.error.clone(),
        }
    }
}

impl<T: fmt::Debug> fmt::Debug for Data<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Data")
            .field("output", &self.output)
            .field("refreshing", &self.is_refreshing())
            .field("error", &self.error().map(|error| format!("{error:#}")))
            .finish()
    }
}
