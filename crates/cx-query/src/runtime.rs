//! Where fetches run and how they wait: any runtime that spawns and
//! sleeps, and [`Threads`], a small one of its own.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

pub type BoxFuture = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

/// Runs the client's fetches.
pub trait Runtime: Send + Sync + 'static {
    /// Schedule a future without polling it inline.
    fn spawn(&self, future: BoxFuture);
    fn sleep(&self, duration: Duration) -> BoxFuture;
}

/// `width` threads that poll fetches, and one that keeps the timers.
///
/// Dropping the runtime wakes its idle threads so they can exit.
pub struct Threads {
    pool: Arc<Pool>,
    timer: Arc<Timer>,
}

impl Threads {
    pub fn new(width: usize) -> Self {
        let pool = Arc::new(Pool {
            queue: Mutex::new(Some(VecDeque::new())),
            ready: Condvar::new(),
        });
        for i in 0..width.max(1) {
            let pool = pool.clone();
            std::thread::Builder::new()
                .name(format!("cx-query-{i}"))
                .spawn(move || pool.serve())
                .expect("spawn a cx-query thread");
        }
        let timer = Arc::new(Timer {
            waiting: Mutex::new(Some(Vec::new())),
            changed: Condvar::new(),
        });
        let keeper = timer.clone();
        std::thread::Builder::new()
            .name("cx-query-timer".into())
            .spawn(move || keeper.serve())
            .expect("spawn the cx-query timer");
        Self { pool, timer }
    }
}

impl Default for Threads {
    fn default() -> Self {
        Self::new(4)
    }
}

impl Drop for Threads {
    fn drop(&mut self) {
        let jobs = self
            .pool
            .queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        self.pool.ready.notify_all();
        let timers = self
            .timer
            .waiting
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        self.timer.changed.notify_all();
        drop((jobs, timers));
    }
}

impl Runtime for Threads {
    fn spawn(&self, future: BoxFuture) {
        let job = Arc::new(Job {
            future: Mutex::new(Some(future)),
            pool: Arc::downgrade(&self.pool),
            queued: AtomicBool::new(false),
        });
        job.wake_by_ref();
    }

    fn sleep(&self, duration: Duration) -> BoxFuture {
        Box::pin(Sleep {
            until: Instant::now() + duration,
            timer: self.timer.clone(),
        })
    }
}

struct Pool {
    queue: Mutex<Option<VecDeque<Arc<Job>>>>,
    ready: Condvar,
}

impl Pool {
    fn serve(&self) {
        loop {
            let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            let job = loop {
                let Some(jobs) = queue.as_mut() else { return };
                if let Some(job) = jobs.pop_front() {
                    break job;
                }
                queue = self.ready.wait(queue).unwrap_or_else(|e| e.into_inner());
            };
            drop(queue);
            job.queued.store(false, Ordering::SeqCst);
            let mut slot = job.future.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(future) = slot.as_mut() {
                let waker = Waker::from(job.clone());
                let result = catch_unwind(AssertUnwindSafe(|| {
                    future.as_mut().poll(&mut Context::from_waker(&waker))
                }));
                if !matches!(result, Ok(Poll::Pending)) {
                    *slot = None;
                }
            }
        }
    }
}

struct Job {
    future: Mutex<Option<BoxFuture>>,
    pool: Weak<Pool>,
    queued: AtomicBool,
}

impl Wake for Job {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        if let Some(pool) = self.pool.upgrade()
            && !self.queued.swap(true, Ordering::SeqCst)
        {
            let mut queue = pool.queue.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(jobs) = queue.as_mut() {
                jobs.push_back(self.clone());
                pool.ready.notify_one();
            }
        }
    }
}

struct Timer {
    waiting: Mutex<Option<Vec<(Instant, Waker)>>>,
    changed: Condvar,
}

impl Timer {
    fn serve(&self) {
        let mut waiting = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let Some(timers) = waiting.as_mut() else {
                return;
            };
            let now = Instant::now();
            let (due, later): (Vec<_>, Vec<_>) = timers.drain(..).partition(|(at, _)| *at <= now);
            *timers = later;
            if !due.is_empty() {
                drop(waiting);
                for (_, waker) in due {
                    waker.wake();
                }
                waiting = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
                continue;
            }
            waiting = match timers.iter().map(|(at, _)| *at).min() {
                Some(next) => {
                    self.changed
                        .wait_timeout(waiting, next - now)
                        .unwrap_or_else(|e| e.into_inner())
                        .0
                }
                None => self
                    .changed
                    .wait(waiting)
                    .unwrap_or_else(|e| e.into_inner()),
            };
        }
    }
}

struct Sleep {
    until: Instant,
    timer: Arc<Timer>,
}

impl Future for Sleep {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if Instant::now() >= self.until {
            return Poll::Ready(());
        }
        let mut waiting = self.timer.waiting.lock().unwrap_or_else(|e| e.into_inner());
        let Some(timers) = waiting.as_mut() else {
            return Poll::Ready(());
        };
        timers.push((self.until, cx.waker().clone()));
        self.timer.changed.notify_one();
        Poll::Pending
    }
}

/// Run `future` to its end on this thread.
pub fn block_on<F: Future>(future: F) -> F::Output {
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
            return output;
        }
        std::thread::park();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_threads_releases_the_pool_and_timer() {
        let runtime = Threads::new(2);
        let pool = Arc::downgrade(&runtime.pool);
        let timer = Arc::downgrade(&runtime.timer);
        let (send, receive) = std::sync::mpsc::channel();
        let mut sleep = runtime.sleep(Duration::from_secs(3600));
        runtime.spawn(Box::pin(std::future::poll_fn(move |cx| {
            assert!(sleep.as_mut().poll(cx).is_pending());
            send.send(()).unwrap();
            Poll::Pending
        })));
        receive.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(runtime);
        let deadline = Instant::now() + Duration::from_secs(5);
        while (pool.strong_count() != 0 || timer.strong_count() != 0) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(pool.strong_count(), 0);
        assert_eq!(timer.strong_count(), 0);
    }
}
