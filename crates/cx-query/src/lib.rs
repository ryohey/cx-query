//! Typed, deduplicated queries for the data views show, in the manner of
//! TanStack Query. A query is a value that names data and fetches it:
//!
//! ```
//! use cx_query::prelude::*;
//!
//! #[derive(Clone, Debug, PartialEq, Eq, Hash)]
//! struct Square(u64);
//!
//! impl Query for Square {
//!     type Output = u64;
//!     async fn fetch(&self, ctx: &FetchCtx) -> anyhow::Result<u64> {
//!         ctx.depends_on(Revision::fixed());
//!         Ok(self.0 * self.0)
//!     }
//! }
//!
//! let client = Client::builder().build();
//! # #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
//! assert_eq!(*cx_query::block_on(client.fetch(Square(3))).unwrap(), 9);
//! ```
//!
//! One fetch runs per key at a time and every caller of that key shares it.
//! Freshness follows TanStack Query's stale time and invalidation; a
//! check of an entry whose fetch named its sources ([`Revision`]) reads
//! them again and fetches only when one moved.

mod client;
mod ctx;
mod fetched;
mod flight;
mod infinite;
mod options;
mod revision;
mod runtime;

pub use client::{
    Client, ClientBuilder, Cycle, DependencyFailed, Failure, FetchPanicked, Id, Observer,
    QueryReset,
};
pub use ctx::{FetchCtx, MissingDependency};
pub use fetched::{Data, Fetched};
pub use infinite::{Infinite, InfiniteData, InfiniteQuery, NextPageResult};
pub use options::{GcTime, Interval, Options, Retry, StaleTime};
pub use revision::Revision;
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
pub use runtime::Browser;
pub use runtime::{BoxFuture, Runtime};
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub use runtime::{Threads, block_on};

use std::fmt::Debug;
use std::hash::Hash;

/// A value that names data and fetches it. The value is the key.
pub trait Query: Clone + Eq + Hash + Debug + Send + Sync + 'static {
    type Output: Send + Sync + 'static;

    /// Fetch the data. An error from [`FetchCtx::query`] passes up with `?`.
    fn fetch(&self, ctx: &FetchCtx) -> impl Future<Output = anyhow::Result<Self::Output>> + Send;

    /// How fresh this query's data stays; a field left `None` takes the
    /// client's.
    fn options(&self) -> Options {
        Options::INHERIT
    }

    /// Whether a fetched output is the one already kept, so nothing
    /// downstream changes (`old == new` for a `PartialEq` output).
    fn same(old: &Self::Output, new: &Self::Output) -> bool {
        let _ = (old, new);
        false
    }

    /// The output's weight against the client's capacity.
    fn weight(output: &Self::Output) -> u64 {
        let _ = output;
        1
    }
}

pub mod prelude {
    pub use crate::Fetched::{self, Failed, Loading, Ready};
    pub use crate::{
        Client, FetchCtx, GcTime, Infinite, InfiniteData, InfiniteQuery, NextPageResult, Options,
        Query, Revision, StaleTime,
    };
}

#[cfg(all(test, not(all(target_arch = "wasm32", target_os = "unknown"))))]
mod tests;

#[cfg(all(test, not(all(target_arch = "wasm32", target_os = "unknown"))))]
mod pagination_tests;
