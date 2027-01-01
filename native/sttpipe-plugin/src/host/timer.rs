use serde_json::{Map, Value as JsonValue};
use std::cmp::{Ordering as CmpOrdering, Reverse};
use std::collections::BinaryHeap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use sttpipe_dictation::stream::Action;

/// Emits a scheduled event for the session that scheduled it.
type Emitter = Arc<dyn Fn(u64, Action) + Send + Sync>;

struct Scheduled {
    at: Instant,
    id: u64,
    session: u64,
    name: String,
    data: Map<String, JsonValue>,
}

impl PartialEq for Scheduled {
    fn eq(&self, other: &Self) -> bool {
        self.at == other.at && self.id == other.id
    }
}
impl Eq for Scheduled {}
impl PartialOrd for Scheduled {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}
impl Ord for Scheduled {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        self.at.cmp(&other.at).then(self.id.cmp(&other.id))
    }
}

struct Scheduler {
    timers: BinaryHeap<Reverse<Scheduled>>,
    next_id: u64,
}

struct Shared {
    state: Mutex<Scheduler>,
    cv: Condvar,
    emitter: Mutex<Option<Emitter>>,
    shutdown: AtomicBool,
}

/// Daemon-owned timer service.
///
/// A plugin schedules a one-shot timer with `vb.timer.after(ms, name, data?)`.
/// A single scheduler thread wakes at the earliest deadline and emits a generic
/// event `name` through the emitter, which the binary wires to the daemon's
/// action sink for the scheduling session. Scheduling is fire-and-forget; a
/// timer that fires after the daemon closes is dropped by the sink.
pub struct TimerService {
    shared: Arc<Shared>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl TimerService {
    pub fn new() -> Arc<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::new(Scheduler {
                timers: BinaryHeap::new(),
                next_id: 0,
            }),
            cv: Condvar::new(),
            emitter: Mutex::new(None),
            shutdown: AtomicBool::new(false),
        });
        let worker_shared = Arc::clone(&shared);
        let worker = std::thread::Builder::new()
            .name("plugin-timer".to_string())
            .spawn(move || run_scheduler(worker_shared))
            .ok();
        Arc::new(Self {
            shared,
            worker: Mutex::new(worker),
        })
    }

    pub fn set_emitter(&self, emitter: Emitter) {
        *self
            .shared
            .emitter
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(emitter);
    }

    /// Schedules a one-shot event `name` after `ms` milliseconds for `session`.
    pub fn after(&self, ms: u64, session: u64, name: String, data: Map<String, JsonValue>) {
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        let id = state.next_id;
        state.next_id = state.next_id.wrapping_add(1);
        state.timers.push(Reverse(Scheduled {
            at: Instant::now() + Duration::from_millis(ms),
            id,
            session,
            name,
            data,
        }));
        drop(state);
        self.shared.cv.notify_all();
    }
}

impl Drop for TimerService {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::SeqCst);
        self.shared.cv.notify_all();
        if let Some(handle) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
    }
}

fn run_scheduler(shared: Arc<Shared>) {
    loop {
        let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if shared.shutdown.load(Ordering::SeqCst) {
            return;
        }
        let now = Instant::now();
        match state.timers.peek() {
            Some(Reverse(next)) if next.at <= now => {
                let Reverse(timer) = state.timers.pop().unwrap();
                drop(state);
                let emitter = shared
                    .emitter
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if let Some(emitter) = emitter {
                    emitter(
                        timer.session,
                        Action::Event {
                            name: timer.name,
                            data: timer.data,
                            at_sample: None,
                        },
                    );
                }
            }
            Some(Reverse(next)) => {
                let wait = next.at.saturating_duration_since(now);
                drop(shared.cv.wait_timeout(state, wait));
            }
            None => {
                drop(shared.cv.wait(state));
            }
        }
    }
}
