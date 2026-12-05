//! What a fetch sees: other queries, provided handles, its sources.

use crate::client::{DependencyFailed, Id, Inner};
use crate::flight::Flight;
use crate::{Query, Revision};
use std::any::{TypeId, type_name};
use std::fmt;
use std::sync::{Arc, Mutex};

/// A handle that was not provided when building the client.
#[derive(Debug)]
pub struct MissingDependency {
    type_name: &'static str,
}

impl MissingDependency {
    pub fn type_name(&self) -> &'static str {
        self.type_name
    }
}

impl fmt::Display for MissingDependency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "cx-query: no {} provided to the client", self.type_name)
    }
}

impl std::error::Error for MissingDependency {}

/// A fetch's view of its client.
pub struct FetchCtx {
    pub(crate) inner: Arc<Inner>,
    pub(crate) id: Id,
    pub(crate) flight: Arc<Flight>,
    pub(crate) reads: Mutex<Reads>,
}

/// What a fetch read, to tell later whether it moved.
#[derive(Default)]
pub(crate) struct Reads {
    pub sources: Vec<(Revision, u64)>,
    pub deps: Vec<(Id, u64)>,
}

impl FetchCtx {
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
    /// Its failure comes back as a [`DependencyFailed`], which this fetch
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
            Err(error) if error.is::<crate::Cycle>() => Err(error),
            Err(error) => Err(anyhow::Error::new(DependencyFailed {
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
    pub fn try_get<T: Send + Sync + 'static>(&self) -> Result<&T, MissingDependency> {
        self.inner
            .handles
            .get(&TypeId::of::<T>())
            .and_then(|handle| handle.downcast_ref::<T>())
            .ok_or(MissingDependency {
                type_name: type_name::<T>(),
            })
    }

    /// A source this entry is read from, with its stamp now.
    pub fn depends_on(&self, revision: Revision) {
        let stamp = revision.read();
        self.reads().sources.push((revision, stamp));
    }

    /// Whether nobody waits for this fetch any more, for long synchronous
    /// work that stops early.
    pub fn cancelled(&self) -> bool {
        !self.flight.wanted()
    }

    pub(crate) fn reads(&self) -> std::sync::MutexGuard<'_, Reads> {
        self.reads.lock().unwrap_or_else(|e| e.into_inner())
    }
}
