//! A fetch in flight and the result shared by its callers.

use event_listener::Event;
use std::any::Any;
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Clone)]
pub(crate) struct Snapshot {
    pub(crate) output: Arc<dyn Any + Send + Sync>,
    pub(crate) changed: u64,
}

pub(crate) type Outcome = Result<Snapshot, Arc<anyhow::Error>>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FetchKind {
    Initial,
    Refresh,
    NextPage,
}

pub(crate) struct Flight {
    pub(crate) kind: FetchKind,
    state: Mutex<State>,
    finished: Event,
}

#[derive(Default)]
struct State {
    outcome: Option<Outcome>,
    retry_state: Option<Box<dyn Any + Send>>,
    waiters: usize,
    /// Run to the end even when nobody waits (views, prefetches).
    kept: bool,
}

impl Flight {
    pub(crate) fn new(kind: FetchKind) -> Self {
        Self {
            kind,
            state: Mutex::default(),
            finished: Event::new(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn keep(&self) {
        self.state().kept = true;
    }

    pub(crate) fn add_waiter(&self) {
        self.state().waiters += 1;
    }

    pub(crate) fn remove_waiter(&self) {
        self.state().waiters -= 1;
    }

    pub(crate) fn wanted(&self) -> bool {
        let state = self.state();
        state.outcome.is_none() && (state.waiters > 0 || state.kept)
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.state().outcome.is_some()
    }

    pub(crate) fn finish(&self, outcome: Outcome) {
        let retry_state = {
            let mut state = self.state();
            if state.outcome.is_some() {
                return;
            }
            state.outcome = Some(outcome);
            state.retry_state.take()
        };
        self.finished.notify(usize::MAX);
        drop(retry_state);
    }

    pub(crate) fn take_retry_state<T: Any + Send>(&self) -> Option<T> {
        let state = self.state().retry_state.take()?;
        Some(*state.downcast().expect("a flight retries the same query"))
    }

    pub(crate) fn save_retry_state(&self, value: impl Any + Send) {
        let mut state = self.state();
        if state.outcome.is_none() {
            state.retry_state = Some(Box::new(value));
        }
    }

    pub(crate) async fn outcome(&self) -> Outcome {
        let listener = {
            let state = self.state();
            if let Some(outcome) = &state.outcome {
                return outcome.clone();
            }
            self.finished.listen()
        };
        listener.await;
        self.state()
            .outcome
            .clone()
            .expect("a finished flight has an outcome")
    }
}
