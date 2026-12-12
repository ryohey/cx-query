//! Where fetches run and how they wait.

use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
mod browser;
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
mod native;

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
pub use browser::Browser;
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub use native::{ThreadPool, block_on};

/// A boxed future a [`Runtime`] runs or sleeps with.
pub type BoxFuture = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

/// Runs the client's fetches.
pub trait Runtime: Send + Sync + 'static {
    /// Schedule a future without polling it inline.
    fn spawn(&self, future: BoxFuture);
    /// A future that completes after `duration`.
    fn sleep(&self, duration: Duration) -> BoxFuture;
}

pub(crate) fn default_runtime() -> Arc<dyn Runtime> {
    #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
    let runtime = Browser;
    #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
    let runtime = ThreadPool::default();
    Arc::new(runtime)
}
