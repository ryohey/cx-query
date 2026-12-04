//! Where fetches run and how they wait: any runtime that spawns and
//! sleeps, and [`Threads`], a small one of its own.

use std::collections::VecDeque;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

pub type BoxFuture = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

/// Runs the client's fetches.
pub trait Runtime: Send + Sync + 'static {
    fn spawn(&self, future: BoxFuture);
    fn sleep(&self, duration: Duration) -> BoxFuture;
}

/// `width` threads that poll fetches, and one that keeps the timers.
pub struct Threads {
    pool: Arc<Pool>,
    timer: Arc<Timer>,
}

impl Threads {
    pub fn new(width: usize) -> Self {
        let pool = Arc::new(Pool {
            queue: Mutex::default(),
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
            waiting: Mutex::default(),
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

impl Runtime for Threads {
    fn spawn(&self, future: BoxFuture) {
        let job = Arc::new(Job {
            future: Mutex::new(Some(future)),
            pool: self.pool.clone(),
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
    queue: Mutex<VecDeque<Arc<Job>>>,
    ready: Condvar,
}

impl Pool {
    fn serve(&self) {
        loop {
            let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            let job = loop {
                match queue.pop_front() {
                    Some(job) => break job,
                    None => queue = self.ready.wait(queue).unwrap_or_else(|e| e.into_inner()),
                }
            };
            drop(queue);
            job.queued.store(false, Ordering::SeqCst);
            let mut slot = job.future.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(future) = slot.as_mut() {
                let waker = Waker::from(job.clone());
                if future
                    .as_mut()
                    .poll(&mut Context::from_waker(&waker))
                    .is_ready()
                {
                    *slot = None;
                }
            }
        }
    }
}

struct Job {
    future: Mutex<Option<BoxFuture>>,
    pool: Arc<Pool>,
    queued: AtomicBool,
}

impl Wake for Job {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        if !self.queued.swap(true, Ordering::SeqCst) {
            let mut queue = self.pool.queue.lock().unwrap_or_else(|e| e.into_inner());
            queue.push_back(self.clone());
            drop(queue);
            self.pool.ready.notify_one();
        }
    }
}

struct Timer {
    waiting: Mutex<Vec<(Instant, Waker)>>,
    changed: Condvar,
}

impl Timer {
    fn serve(&self) {
        let mut waiting = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let now = Instant::now();
            let (due, later): (Vec<_>, Vec<_>) = waiting.drain(..).partition(|(at, _)| *at <= now);
            *waiting = later;
            for (_, waker) in due {
                waker.wake();
            }
            waiting = match waiting.iter().map(|(at, _)| *at).min() {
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
        waiting.push((self.until, cx.waker().clone()));
        drop(waiting);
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
