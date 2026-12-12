//! Typed data queries with shared fetches, caching, and refresh, modeled on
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
//!     async fn fetch(&self, ctx: &FetchContext) -> anyhow::Result<u64> {
//!         ctx.depends_on(Source::fixed());
//!         Ok(self.0 * self.0)
//!     }
//! }
//!
//! let client = Client::new();
//! # #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
//! assert_eq!(*cx_query::runtime::block_on(client.fetch(Square(3))).unwrap(), 9);
//! ```
//!
//! One fetch runs per key at a time and every caller of that key shares it.
//! Freshness follows TanStack Query's stale time and invalidation; a
//! check of an entry whose fetch named its sources ([`Source`]) reads
//! them again and fetches only when one moved.

mod client;
mod ctx;
pub mod error;
mod fetched;
mod flight;
mod infinite;
mod options;
pub mod runtime;
mod source;

pub use client::{Client, ClientBuilder, Observer, QueryId};
pub use ctx::FetchContext;
pub use fetched::{Data, Fetched};
pub use infinite::{Infinite, InfiniteData, InfiniteQuery, NextPage};
pub use options::{GcTime, Interval, Options, Retry, StaleTime};
pub use source::Source;

use std::fmt::Debug;
use std::hash::Hash;

/// A value that names data and fetches it. The value is the key.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a `Query`",
    label = "a key here must implement `Query`",
    note = "for a paginated list, implement `InfiniteQuery` and ask for `Infinite(key)`"
)]
pub trait Query: Clone + Eq + Hash + Debug + Send + Sync + 'static {
    type Output: Send + Sync + 'static;

    /// Fetch the data. An error from [`FetchContext::query`] passes up with `?`.
    fn fetch(
        &self,
        ctx: &FetchContext,
    ) -> impl Future<Output = anyhow::Result<Self::Output>> + Send;

    /// How fresh this query's data stays; an option left unset takes the
    /// client's.
    fn options(&self) -> Options {
        Options::new()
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
        Client, FetchContext, GcTime, Infinite, InfiniteData, InfiniteQuery, Interval, NextPage,
        Options, Query, Retry, Source, StaleTime,
    };
}

#[cfg(all(test, not(all(target_arch = "wasm32", target_os = "unknown"))))]
mod tests;

#[cfg(all(test, not(all(target_arch = "wasm32", target_os = "unknown"))))]
mod pagination_tests;
