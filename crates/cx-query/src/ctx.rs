//! What a fetch sees: other queries, provided handles, its sources.

use crate::client::{Inner, QueryId};
use crate::error::{CycleError, DependencyError, MissingHandleError};
use crate::flight::Flight;
use crate::{Query, Source};
use std::any::{TypeId, type_name};
use std::fmt;

use std::sync::{Arc, Mutex};

/// A fetch's view of its client.
pub struct FetchContext {
    pub(crate) inner: Arc<Inner>,
    pub(crate) id: QueryId,
    pub(crate) flight: Arc<Flight>,
    pub(crate) reads: Mutex<Reads>,
}

/// What a fetch read, to tell later whether it moved.
#[derive(Default)]
pub(crate) struct Reads {
    pub sources: Vec<(Source, u64)>,
    pub deps: Vec<(QueryId, u64)>,
}

impl FetchContext {
    pub(crate) fn for_page(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            id: self.id,
            flight: self.flight.clone(),
            reads: Mutex::default(),
        }
    }

    pub(crate) fn into_reads(self) -> Reads {
        self.reads.into_inner().unwrap_or_else(|e| e.into_inner())
    }

    /// The other query's output; it becomes a dependency of this entry.
    /// Its failure comes back as a [`DependencyError`], which this fetch
    /// does not retry: the query that failed retries itself.
    pub async fn query<Q: Query>(&self, query: Q) -> anyhow::Result<Arc<Q::Output>> {
        let described = format!("{query:?}");
        match self
            .inner
            .clone()
            .fetch_from(query, Some((self.id, self.flight.clone())))
            .await
        {
            Ok((output, id, changed)) => {
                self.reads().deps.push((id, changed));
                Ok(output)
            }
            Err(error) if error.is::<CycleError>() => Err(error),
            Err(error) => Err(anyhow::Error::new(DependencyError {
                query: described,
                error: Arc::new(error),
            })),
        }
    }

    /// The handle of type `T` provided to the client.
    ///
    /// # Panics
    ///
    /// Panics if no handle of that type was provided. Use [`Self::try_get`]
    /// to report missing configuration as a fetch error.
    pub fn get<T: Send + Sync + 'static>(&self) -> &T {
        self.try_get::<T>()
            .unwrap_or_else(|error| panic!("{error}"))
    }

    /// Get a provided handle or return its missing type as an error.
    pub fn try_get<T: Send + Sync + 'static>(&self) -> Result<&T, MissingHandleError> {
        self.inner
            .handles
            .get(&TypeId::of::<T>())
            .and_then(|handle| handle.downcast_ref::<T>())
            .ok_or(MissingHandleError {
                type_name: type_name::<T>(),
            })
    }

    /// A source this entry is read from, with its stamp now.
    pub fn depends_on(&self, revision: Source) {
        let stamp = revision.read();
        self.reads().sources.push((revision, stamp));
    }

    /// Whether nobody waits for this fetch any more, for long synchronous
    /// work that stops early.
    pub fn is_cancelled(&self) -> bool {
        !self.flight.wanted()
    }

    pub(crate) fn reads(&self) -> std::sync::MutexGuard<'_, Reads> {
        self.reads.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl fmt::Debug for FetchContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FetchContext")
            .field("query", &self.id)
            .finish_non_exhaustive()
    }
}
