use super::{BoxFuture, Runtime};
use anyhow::Context as _;
use futures_lite::future::or;
use gloo_timers::future::TimeoutFuture;
use std::time::Duration;
use wasm_bindgen_futures::spawn_local;

/// The default runtime on `wasm32-unknown-unknown`.
///
/// Fetches run on the browser event loop and sleep with browser timers.
#[derive(Debug, Clone, Copy, Default)]
pub struct Browser;

impl Browser {
    /// Run a browser-local future and transfer its result to a query.
    ///
    /// Browser APIs can return futures that are not `Send`. Use this with
    /// Fetch or JavaScript bindings, then return an owned Rust value to
    /// the query. Dropping the returned future drops the local task.
    pub fn run_local<T: Send + 'static>(
        task: impl Future<Output = anyhow::Result<T>> + 'static,
    ) -> impl Future<Output = anyhow::Result<T>> + Send + 'static {
        let (sender, receiver) = async_channel::bounded(1);
        spawn_local(async move {
            let completed = async { Some(task.await) };
            let cancelled = async {
                sender.closed().await;
                None
            };
            if let Some(result) = or(cancelled, completed).await {
                let _ = sender.try_send(result);
            }
        });
        async move {
            receiver
                .recv()
                .await
                .context("browser task ended without a result")?
        }
    }
}

impl Runtime for Browser {
    fn spawn(&self, future: BoxFuture) {
        spawn_local(future);
    }

    fn sleep(&self, duration: Duration) -> BoxFuture {
        let timer = Self::run_local(async move {
            // Browser delays are signed 32-bit milliseconds.
            const MAX_MS: u128 = i32::MAX as u128;
            let mut millis = duration.as_nanos().div_ceil(1_000_000);
            while millis > MAX_MS {
                TimeoutFuture::new(MAX_MS as u32).await;
                millis -= MAX_MS;
            }
            TimeoutFuture::new(millis as u32).await;
            Ok(())
        });
        Box::pin(async move {
            let _ = timer.await;
        })
    }
}
