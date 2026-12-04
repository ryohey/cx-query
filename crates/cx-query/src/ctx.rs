//! What a fetch sees: other queries, provided handles, its sources.

use crate::client::{DependencyFailed, Id, Inner};
use crate::flight::Flight;
use crate::{Query, Revision};
use std::any::{Any, TypeId};
use std::sync::{Arc, Mutex};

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
    /// The other query's output; it becomes a dependency of this entry.
    /// Its failure comes back as a [`DependencyFailed`], which this fetch
    /// does not retry: the query that failed retries itself.
    pub async fn query<Q: Query>(&self, query: Q) -> anyhow::Result<Arc<Q::Output>> {
        let described = format!("{query:?}");
        match self.inner.clone().fetch_from(query, Some(self.id)).await {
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
    pub fn get<T: Send + Sync + 'static>(&self) -> &T {
        self.inner
            .handles
            .get(&TypeId::of::<T>())
            .and_then(|handle| (handle.as_ref() as &dyn Any).downcast_ref::<T>())
            .unwrap_or_else(|| {
                panic!(
                    "cx-query: no {} provided to the client",
                    std::any::type_name::<T>()
                )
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

    fn reads(&self) -> std::sync::MutexGuard<'_, Reads> {
        self.reads.lock().unwrap_or_else(|e| e.into_inner())
    }
}
