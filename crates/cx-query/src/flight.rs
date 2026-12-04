//! A fetch in flight and the callers waiting on it.

use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};

pub(crate) type Outcome = Result<(), Arc<anyhow::Error>>;

/// One fetch (or check) of one entry, shared by everyone waiting on it.
#[derive(Default)]
pub(crate) struct Flight {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    outcome: Option<Outcome>,
    wakers: Vec<Waker>,
    waiters: usize,
    /// Run to the end even when nobody waits (views, prefetches).
    kept: bool,
}

impl Flight {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn keep(&self) {
        self.state().kept = true;
    }

    /// Whether anyone still wants the outcome.
    pub(crate) fn wanted(&self) -> bool {
        let state = self.state();
        state.waiters > 0 || state.kept
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.state().outcome.is_some()
    }

    pub(crate) fn finish(&self, outcome: Outcome) {
        let mut state = self.state();
        state.outcome = Some(outcome);
        let wakers = std::mem::take(&mut state.wakers);
        drop(state);
        for waker in wakers {
            waker.wake();
        }
    }
}

/// A wait on a flight; dropping every wait of a flight not yet started
/// skips it.
pub(crate) struct Wait {
    flight: Arc<Flight>,
}

impl Wait {
    /// Join `flight`; call with the store locked, so it is not skipped
    /// between its start and this join.
    pub(crate) fn join(flight: Arc<Flight>) -> Self {
        flight.state().waiters += 1;
        Self { flight }
    }
}

impl Future for Wait {
    type Output = Outcome;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Outcome> {
        let mut state = self.flight.state();
        match &state.outcome {
            Some(outcome) => Poll::Ready(outcome.clone()),
            None => {
                state.wakers.push(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

impl Drop for Wait {
    fn drop(&mut self) {
        self.flight.state().waiters -= 1;
    }
}
