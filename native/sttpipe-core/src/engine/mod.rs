//! Narrow core engine: capture, STT worker lifecycle and sample clock.
//!
//! The sample clock is session-relative and resets on each `start_session()`;
//! it is monotonic across captured frames within a session. Stale STT updates
//! and finals are isolated by a monotonically increasing stream id that is
//! never reused across sessions.

mod session;
mod stream;

use crate::capture::Capture;
use crate::stt::{SttBackend, SttCallbacks};
use crate::tokens::TokenBuilder;
use serde_json::Value;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

pub type LogFn = Arc<dyn Fn(&str) + Send + Sync>;

pub const CLOSED_ERROR: &str = "engine is closed";
pub const STOP_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    Idle,
    Recording,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorSource {
    Stt,
    Capture,
}

#[derive(Debug, Clone, PartialEq)]
pub enum EngineEvent {
    SessionState {
        state: SessionState,
        reason: Option<String>,
    },
    Tokens {
        committed: String,
        tentative: String,
        timings: Vec<(String, i64, i64)>,
        final_text: Option<String>,
        final_timings: Vec<(String, i64, i64)>,
    },
    Level {
        level: f32,
        at_sample: i64,
    },
    Error {
        message: String,
        source: ErrorSource,
    },
}

pub trait EngineSink: Send + Sync {
    fn event(&self, event: EngineEvent);
}

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub stream: Value,
    pub feed_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineError {
    pub message: String,
    pub source: ErrorSource,
}

struct Inner {
    closed: bool,
    state: SessionState,
    sample: i64,
    capturing: bool,
    ending: bool,
    stream_id: u64,
    next_stream_id: u64,
    token_builder: TokenBuilder,
    raw_fed: String,
    feed_buffer: Vec<u8>,
    fed_samples: i64,
    stt_error: Option<String>,
}

struct SttWorker {
    backend: Box<dyn SttBackend>,
    factory: Box<dyn Fn() -> Box<dyn SttBackend> + Send>,
    started: bool,
}

pub struct CoreEngine {
    inner: Mutex<Inner>,
    stt: Mutex<SttWorker>,
    capture: Mutex<Box<dyn Capture>>,
    config: EngineConfig,
    sink: Arc<dyn EngineSink>,
    start_lock: Mutex<()>,
    log: LogFn,
    self_ref: Mutex<Weak<CoreEngine>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl CoreEngine {
    pub fn new(
        config: EngineConfig,
        capture: Box<dyn Capture>,
        stt: Box<dyn SttBackend>,
        factory: Box<dyn Fn() -> Box<dyn SttBackend> + Send>,
        sink: Arc<dyn EngineSink>,
        log: LogFn,
    ) -> Arc<Self> {
        let engine = Arc::new(Self {
            inner: Mutex::new(Inner {
                closed: false,
                state: SessionState::Idle,
                sample: 0,
                capturing: false,
                ending: false,
                stream_id: 0,
                next_stream_id: 0,
                token_builder: TokenBuilder::new(0),
                raw_fed: String::new(),
                feed_buffer: Vec::new(),
                fed_samples: 0,
                stt_error: None,
            }),
            stt: Mutex::new(SttWorker {
                backend: stt,
                factory,
                started: false,
            }),
            capture: Mutex::new(capture),
            config,
            sink,
            start_lock: Mutex::new(()),
            log,
            self_ref: Mutex::new(Weak::new()),
        });
        *lock(&engine.self_ref) = Arc::downgrade(&engine);
        engine
    }

    pub fn session_state(&self) -> SessionState {
        lock(&self.inner).state
    }

    pub fn sample(&self) -> i64 {
        lock(&self.inner).sample
    }

    pub fn ensure_stt(&self) -> Result<(), String> {
        let previous = {
            let inner = lock(&self.inner);
            if inner.closed {
                return Err(CLOSED_ERROR.to_string());
            }
            inner.stt_error.clone()
        };
        let mut stt = lock(&self.stt);
        if lock(&self.inner).closed {
            return Err(CLOSED_ERROR.to_string());
        }
        if let Some(previous) = previous {
            (self.log)(&format!("restarting stt worker after: {previous}"));
            stt.backend.close();
            stt.backend = (stt.factory)();
            stt.started = false;
            lock(&self.inner).stt_error = None;
        }
        if !stt.started {
            let callbacks = self.callbacks();
            if let Err(error) = stt.backend.start(callbacks) {
                let message = error.to_string();
                lock(&self.inner).stt_error = Some(message.clone());
                return Err(message);
            }
            stt.started = true;
        }
        Ok(())
    }

    fn callbacks(&self) -> SttCallbacks {
        let weak = lock(&self.self_ref).clone();
        let update_engine = weak.clone();
        let on_update = Arc::new(move |stream, committed, tentative, tokens| {
            if let Some(engine) = update_engine.upgrade() {
                engine.handle_update(stream, committed, tentative, tokens);
            }
        });
        let final_engine = weak.clone();
        let on_final = Arc::new(move |stream, text, tokens| {
            if let Some(engine) = final_engine.upgrade() {
                engine.handle_final(stream, text, tokens);
            }
        });
        let error_engine = weak.clone();
        let on_error = Arc::new(move |message| {
            if let Some(engine) = error_engine.upgrade() {
                engine.handle_stt_error(message);
            }
        });
        let ready_engine = weak;
        let on_ready: Option<Arc<dyn Fn() + Send + Sync>> = Some(Arc::new(move || {
            if let Some(engine) = ready_engine.upgrade() {
                (engine.log)("stt worker ready");
            }
        }));
        SttCallbacks {
            on_update,
            on_final,
            on_error,
            on_ready,
        }
    }

    pub fn start_session(&self) -> Result<(), EngineError> {
        let _start = lock(&self.start_lock);
        {
            let inner = lock(&self.inner);
            if inner.closed {
                return Err(EngineError {
                    message: CLOSED_ERROR.to_string(),
                    source: ErrorSource::Stt,
                });
            }
            if inner.state == SessionState::Recording {
                return Ok(());
            }
        }
        if let Err(message) = self.ensure_stt() {
            let events = self.start_failure_events(&message, ErrorSource::Stt);
            self.emit_events(events);
            return Err(EngineError {
                message,
                source: ErrorSource::Stt,
            });
        }
        let stream = {
            let mut inner = lock(&self.inner);
            if inner.closed {
                return Err(EngineError {
                    message: CLOSED_ERROR.to_string(),
                    source: ErrorSource::Stt,
                });
            }
            if inner.state == SessionState::Recording {
                return Ok(());
            }
            let stream = inner.next_stream_id;
            inner.next_stream_id = inner.next_stream_id.saturating_add(1);
            inner.stream_id = stream;
            stream
        };
        {
            let stt = lock(&self.stt);
            stt.backend.begin(stream, self.config.stream.clone());
        }
        if let Err(message) = self.begin_capture() {
            lock(&self.stt).backend.cancel(stream);
            let events = self.start_failure_events(&message, ErrorSource::Capture);
            self.emit_events(events);
            return Err(EngineError {
                message,
                source: ErrorSource::Capture,
            });
        }
        self.emit_events(vec![EngineEvent::SessionState {
            state: SessionState::Recording,
            reason: None,
        }]);
        Ok(())
    }

    pub fn stop_session(&self) {
        let (active, stream, feed, at) = {
            let mut inner = lock(&self.inner);
            if inner.state != SessionState::Recording || inner.ending {
                return;
            }
            inner.capturing = false;
            inner.ending = true;
            let stream = inner.stream_id;
            let feed = std::mem::take(&mut inner.feed_buffer);
            if !feed.is_empty() {
                inner.fed_samples = inner.sample;
            }
            let at = inner.sample;
            (true, stream, feed, at)
        };
        if !active {
            return;
        }
        self.emit_events(vec![EngineEvent::Level {
            level: 0.0,
            at_sample: at,
        }]);
        lock(&self.capture).stop();
        {
            let stt = lock(&self.stt);
            if !feed.is_empty() {
                stt.backend.feed(stream, &feed);
            }
            stt.backend.end(stream);
        }
        let still_ending = {
            let inner = lock(&self.inner);
            inner.ending && inner.stream_id == stream
        };
        if still_ending {
            let weak = lock(&self.self_ref).clone();
            std::thread::spawn(move || {
                std::thread::sleep(STOP_TIMEOUT);
                if let Some(engine) = weak.upgrade() {
                    engine.handle_stop_timeout(stream);
                }
            });
        }
    }

    /// Immediately abort the active session without waiting for an STT final.
    /// Used by the toolkit when a failure makes the current session unusable.
    pub fn cancel_session(&self) {
        let (active, stream, at) = {
            let mut inner = lock(&self.inner);
            if inner.state != SessionState::Recording {
                return;
            }
            inner.capturing = false;
            inner.ending = false;
            inner.feed_buffer.clear();
            inner.state = SessionState::Idle;
            let at = inner.sample;
            (true, inner.stream_id, at)
        };
        if !active {
            return;
        }
        lock(&self.capture).stop();
        lock(&self.stt).backend.cancel(stream);
        self.emit_events(vec![
            EngineEvent::Level {
                level: 0.0,
                at_sample: at,
            },
            EngineEvent::SessionState {
                state: SessionState::Idle,
                reason: None,
            },
        ]);
    }

    pub fn close(&self) {
        {
            let mut inner = lock(&self.inner);
            inner.closed = true;
            inner.capturing = false;
            inner.ending = false;
            inner.state = SessionState::Idle;
        }
        lock(&self.capture).stop();
        let mut stt = lock(&self.stt);
        stt.backend.close();
        stt.started = false;
    }
}

#[cfg(test)]
mod tests;
