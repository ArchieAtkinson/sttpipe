use super::Message;
use crate::host::HostShared;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use sttpipe_dictation::stream::OutputOp;

#[derive(Default)]
struct QueueState {
    deque: VecDeque<Message>,
    in_flight: usize,
}

pub(super) struct WorkerQueue {
    state: Mutex<QueueState>,
    cv: Condvar,
}

impl WorkerQueue {
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::new(QueueState::default()),
            cv: Condvar::new(),
        }
    }

    pub(super) fn enqueue(&self, message: Message) {
        let mut state = self.state.lock().unwrap();
        state.deque.push_back(message);
        self.cv.notify_all();
    }

    pub(super) fn pop_wait(&self) -> Message {
        let mut state = self.state.lock().unwrap();
        loop {
            if let Some(message) = state.deque.pop_front() {
                state.in_flight += 1;
                return message;
            }
            state = self.cv.wait(state).unwrap();
        }
    }

    pub(super) fn drain_consecutive_ops(
        &self,
        first: Vec<OutputOp>,
        session: u64,
    ) -> Vec<OutputOp> {
        let mut ops = Vec::new();
        let mut state = self.state.lock().unwrap();
        let mut pending = Some(first);
        loop {
            let batch = match pending.take() {
                Some(batch) => batch,
                None => match state.deque.front() {
                    Some(Message::Ops {
                        session: next_session,
                        ..
                    }) if *next_session == session => match state.deque.pop_front() {
                        Some(Message::Ops { ops: batch, .. }) => batch,
                        _ => break,
                    },
                    _ => break,
                },
            };
            ops.extend(batch);
        }
        ops
    }

    pub(super) fn complete(&self) {
        let mut state = self.state.lock().unwrap();
        state.in_flight = state.in_flight.saturating_sub(1);
        if state.deque.is_empty() && state.in_flight == 0 {
            self.cv.notify_all();
        }
    }

    pub(super) fn wait_idle(&self, deadline: Instant, shared: &HostShared) -> bool {
        let mut state = self.state.lock().unwrap();
        loop {
            let active = shared.active_jobs() > 0;
            if state.deque.is_empty() && state.in_flight == 0 && !active {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let remaining = deadline - now;
            let wait = if active {
                remaining.min(Duration::from_millis(5))
            } else {
                remaining
            };
            let (guard, _) = self.cv.wait_timeout(state, wait).unwrap();
            state = guard;
        }
    }
}

pub(super) const CLOSE_WAIT: Duration = Duration::from_secs(5);
pub(super) const SHUTDOWN_WAIT: Duration = Duration::from_secs(2);

pub struct BarrierSignal {
    remaining: Mutex<usize>,
    cv: Condvar,
}

impl BarrierSignal {
    pub(super) fn new(count: usize) -> Self {
        Self {
            remaining: Mutex::new(count),
            cv: Condvar::new(),
        }
    }

    pub(super) fn arrive(&self) {
        let mut remaining = self.remaining.lock().unwrap();
        *remaining = remaining.saturating_sub(1);
        self.cv.notify_all();
    }

    pub(super) fn wait(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut remaining = self.remaining.lock().unwrap();
        while *remaining > 0 {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (guard, _) = self.cv.wait_timeout(remaining, deadline - now).unwrap();
            remaining = guard;
        }
        true
    }
}

pub(super) struct FinishSignal {
    done: Mutex<bool>,
    cv: Condvar,
}

impl FinishSignal {
    pub(super) fn new() -> Self {
        Self {
            done: Mutex::new(false),
            cv: Condvar::new(),
        }
    }

    pub(super) fn mark(&self) {
        *self.done.lock().unwrap() = true;
        self.cv.notify_all();
    }

    pub(super) fn wait_until(&self, deadline: Instant) -> bool {
        let mut done = self.done.lock().unwrap();
        while !*done {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (guard, _) = self.cv.wait_timeout(done, deadline - now).unwrap();
            done = guard;
        }
        true
    }
}

pub(super) struct FinishGuard(pub(super) Arc<FinishSignal>);

impl Drop for FinishGuard {
    fn drop(&mut self) {
        self.0.mark();
    }
}
