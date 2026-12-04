//! Where fetches run and how they wait.

use async_channel::Sender;
use async_executor::Executor;
use async_io::Timer;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

pub use futures_lite::future::block_on;

pub type BoxFuture = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

/// Runs the client's fetches.
pub trait Runtime: Send + Sync + 'static {
    /// Schedule a future without polling it inline.
    fn spawn(&self, future: BoxFuture);
    fn sleep(&self, duration: Duration) -> BoxFuture;
}

/// A pool of worker threads backed by an async executor.
///
/// Dropping the runtime signals all workers to exit.
pub struct Threads {
    executor: Arc<Executor<'static>>,
    _shutdown: Sender<()>,
}

impl Threads {
    pub fn new(width: usize) -> Self {
        let executor = Arc::new(Executor::new());
        let (shutdown, closed) = async_channel::bounded(1);
        for i in 0..width.max(1) {
            let executor = executor.clone();
            let closed = closed.clone();
            std::thread::Builder::new()
                .name(format!("cx-query-{i}"))
                .spawn(move || {
                    // A detached task can panic. Keep its worker available for other tasks.
                    while catch_unwind(AssertUnwindSafe(|| {
                        let _ = block_on(executor.run(closed.recv()));
                    }))
                    .is_err()
                    {}
                })
                .expect("spawn a cx-query thread");
        }
        Self {
            executor,
            _shutdown: shutdown,
        }
    }
}

impl Default for Threads {
    fn default() -> Self {
        Self::new(4)
    }
}

impl Runtime for Threads {
    fn spawn(&self, future: BoxFuture) {
        self.executor.spawn(future).detach();
    }

    fn sleep(&self, duration: Duration) -> BoxFuture {
        let timer = Timer::after(duration);
        Box::pin(async move {
            timer.await;
        })
    }
}

/// Available with the `tokio` feature. Keep the time-enabled runtime alive
/// while the query client uses its handle.
#[cfg(feature = "tokio")]
impl Runtime for tokio::runtime::Handle {
    fn spawn(&self, future: BoxFuture) {
        tokio::runtime::Handle::spawn(self, future);
    }

    fn sleep(&self, duration: Duration) -> BoxFuture {
        let handle = self.clone();
        Box::pin(async move {
            let timer = {
                let _entered = handle.enter();
                tokio::time::sleep(duration)
            };
            timer.await;
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_threads_releases_the_executor_with_pending_tasks() {
        let runtime = Threads::new(2);
        let executor = Arc::downgrade(&runtime.executor);
        let (started, receive) = std::sync::mpsc::channel();
        let mut sleep = runtime.sleep(Duration::from_secs(3600));
        runtime.spawn(Box::pin(std::future::poll_fn(move |cx| {
            assert!(sleep.as_mut().poll(cx).is_pending());
            started.send(()).unwrap();
            std::task::Poll::Pending
        })));
        receive.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(runtime);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while executor.strong_count() != 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(executor.strong_count(), 0);
    }
}
