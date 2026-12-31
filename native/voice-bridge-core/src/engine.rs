//! Narrow core engine: capture, STT worker lifecycle and sample clock.
//!
//! The sample clock is session-relative and resets on each `start_session()`;
//! it is monotonic across captured frames within a session. Stale STT updates
//! and finals are isolated by a monotonically increasing stream id that is
//! never reused across sessions.

use crate::capture::{frame_level, AudioFrame, Capture, BYTES_PER_SAMPLE, SAMPLE_RATE};
use crate::stt::{SttBackend, SttCallbacks};
use crate::tokens::{SttToken, TokenBuilder};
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
    SttFinal,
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

struct NoopEngineSink;

impl EngineSink for NoopEngineSink {
    fn event(&self, _event: EngineEvent) {}
}

/// Raw callbacks used by the toolkit compatibility adapter while dictation
/// still manages its own stream boundaries. New code should use the narrow
/// session event stream instead.
#[derive(Debug, Clone, PartialEq)]
pub enum RawSttEvent {
    Update {
        stream: u64,
        committed: String,
        tentative: String,
        tokens: Vec<SttToken>,
    },
    Final {
        stream: u64,
        text: String,
        tokens: Vec<SttToken>,
    },
    Error {
        message: String,
    },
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

#[derive(Default)]
struct Hooks {
    frame: Option<Arc<dyn Fn(AudioFrame) + Send + Sync>>,
    capture_error: Option<Arc<dyn Fn(String) + Send + Sync>>,
    raw_stt: Option<Arc<dyn Fn(RawSttEvent) + Send + Sync>>,
}

struct Inner {
    bridge: bool,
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
    hooks: Mutex<Hooks>,
    log: LogFn,
    self_ref: Mutex<Weak<CoreEngine>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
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
        Self::build(false, config, capture, stt, factory, sink, log)
    }

    /// Temporary toolkit adapter constructor. The adapter drives STT streams
    /// itself while the engine owns capture, worker preload/restart, the sample
    /// clock and level/error observation.
    pub fn new_adapter(
        config: EngineConfig,
        capture: Box<dyn Capture>,
        stt: Box<dyn SttBackend>,
        factory: Box<dyn Fn() -> Box<dyn SttBackend> + Send>,
        log: LogFn,
    ) -> Arc<Self> {
        Self::build(
            true,
            config,
            capture,
            stt,
            factory,
            Arc::new(NoopEngineSink),
            log,
        )
    }

    fn build(
        bridge: bool,
        config: EngineConfig,
        capture: Box<dyn Capture>,
        stt: Box<dyn SttBackend>,
        factory: Box<dyn Fn() -> Box<dyn SttBackend> + Send>,
        sink: Arc<dyn EngineSink>,
        log: LogFn,
    ) -> Arc<Self> {
        let engine = Arc::new(Self {
            inner: Mutex::new(Inner {
                bridge,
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
            hooks: Mutex::new(Hooks::default()),
            log,
            self_ref: Mutex::new(Weak::new()),
        });
        *lock(&engine.self_ref) = Arc::downgrade(&engine);
        engine
    }

    pub fn set_frame_hook(&self, hook: Arc<dyn Fn(AudioFrame) + Send + Sync>) {
        lock(&self.hooks).frame = Some(hook);
    }

    pub fn set_capture_error_hook(&self, hook: Arc<dyn Fn(String) + Send + Sync>) {
        lock(&self.hooks).capture_error = Some(hook);
    }

    pub fn set_raw_stt_hook(&self, hook: Arc<dyn Fn(RawSttEvent) + Send + Sync>) {
        lock(&self.hooks).raw_stt = Some(hook);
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
        let (closed, recording) = {
            let inner = lock(&self.inner);
            (inner.closed, inner.state == SessionState::Recording)
        };
        if closed {
            return Err(EngineError {
                message: CLOSED_ERROR.to_string(),
                source: ErrorSource::Stt,
            });
        }
        if recording {
            return Ok(());
        }
        if let Err(message) = self.ensure_stt() {
            let events = self.start_failure_events(&message, ErrorSource::Stt);
            self.emit_events(events);
            return Err(EngineError {
                message,
                source: ErrorSource::Stt,
            });
        }
        let bridge = lock(&self.inner).bridge;
        let stream = self.allocate_stream_id();
        if !bridge {
            let stt = lock(&self.stt);
            stt.backend.begin(stream, self.config.stream.clone());
        }
        if let Err(message) = self.begin_capture() {
            let stream = lock(&self.inner).stream_id;
            if !bridge {
                lock(&self.stt).backend.cancel(stream);
            }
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

    fn allocate_stream_id(&self) -> u64 {
        let mut inner = lock(&self.inner);
        let stream = inner.next_stream_id;
        inner.next_stream_id = inner.next_stream_id.saturating_add(1);
        inner.stream_id = stream;
        stream
    }

    /// Compatibility entry point for the toolkit adapter. Starts capture and
    /// resets the sample clock without taking over STT stream boundaries.
    pub fn start_capture(&self) -> Result<(), String> {
        {
            let inner = lock(&self.inner);
            if inner.closed {
                return Err(CLOSED_ERROR.to_string());
            }
            if inner.capturing {
                return Ok(());
            }
        }
        self.allocate_stream_id();
        self.begin_capture()
    }

    fn begin_capture(&self) -> Result<(), String> {
        {
            let mut inner = lock(&self.inner);
            if inner.closed {
                return Err(CLOSED_ERROR.to_string());
            }
            if inner.capturing {
                return Ok(());
            }
            inner.sample = 0;
            inner.fed_samples = 0;
            inner.feed_buffer.clear();
            inner.raw_fed.clear();
            inner.token_builder = TokenBuilder::new(0);
            inner.ending = false;
            inner.state = SessionState::Recording;
            inner.capturing = true;
        }
        let weak = lock(&self.self_ref).clone();
        let frame_engine = weak.clone();
        let on_frame = Box::new(move |frame| {
            if let Some(engine) = frame_engine.upgrade() {
                engine.on_frame(frame);
            }
        });
        let error_engine = weak;
        let on_error = Box::new(move |message| {
            if let Some(engine) = error_engine.upgrade() {
                engine.handle_capture_error(message);
            }
        });
        let result = lock(&self.capture).start(on_frame, on_error);
        if let Err(error) = result {
            let mut inner = lock(&self.inner);
            inner.capturing = false;
            inner.ending = false;
            inner.state = SessionState::Idle;
            return Err(error.to_string());
        }
        Ok(())
    }

    pub fn stop_session(&self) {
        let (bridge, active, stream, feed, at) = {
            let mut inner = lock(&self.inner);
            if inner.state != SessionState::Recording || inner.ending {
                return;
            }
            if inner.bridge {
                inner.capturing = false;
                inner.ending = false;
                inner.state = SessionState::Idle;
                (true, false, 0, Vec::new(), inner.sample)
            } else {
                inner.capturing = false;
                inner.ending = true;
                let stream = inner.stream_id;
                let feed = std::mem::take(&mut inner.feed_buffer);
                if !feed.is_empty() {
                    inner.fed_samples = inner.sample;
                }
                let at = inner.sample;
                (false, true, stream, feed, at)
            }
        };
        if bridge {
            lock(&self.capture).stop();
            self.emit_events(vec![EngineEvent::SessionState {
                state: SessionState::Idle,
                reason: None,
            }]);
            return;
        }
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

    fn handle_stop_timeout(&self, stream: u64) {
        let events = {
            let mut inner = lock(&self.inner);
            if inner.closed
                || inner.state != SessionState::Recording
                || !inner.ending
                || inner.stream_id != stream
            {
                return;
            }
            let message = "stt final timed out".to_string();
            inner.stt_error = Some(message.clone());
            inner.ending = false;
            inner.capturing = false;
            inner.feed_buffer.clear();
            inner.state = SessionState::Idle;
            let at = inner.sample;
            let committed = inner.raw_fed.clone();
            vec![
                EngineEvent::Error {
                    message: message.clone(),
                    source: ErrorSource::Stt,
                },
                EngineEvent::Tokens {
                    committed,
                    tentative: String::new(),
                    timings: Vec::new(),
                },
                EngineEvent::Level {
                    level: 0.0,
                    at_sample: at,
                },
                EngineEvent::SessionState {
                    state: SessionState::Error,
                    reason: Some(message.clone()),
                },
                EngineEvent::SessionState {
                    state: SessionState::Idle,
                    reason: Some(message),
                },
            ]
        };
        (self.log)("error: stt final timed out");
        self.emit_events(events);
    }

    /// Compatibility entry point for the toolkit adapter.
    pub fn stop_capture(&self) {
        let events = {
            let mut inner = lock(&self.inner);
            inner.capturing = false;
            inner.ending = false;
            let was_recording = inner.state == SessionState::Recording;
            inner.state = SessionState::Idle;
            if was_recording {
                vec![EngineEvent::Level {
                    level: 0.0,
                    at_sample: inner.sample,
                }]
            } else {
                Vec::new()
            }
        };
        lock(&self.capture).stop();
        self.emit_events(events);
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

    // Compatibility stream control for the toolkit adapter.
    pub fn stt_begin(&self, stream: u64, spec: Value) {
        lock(&self.stt).backend.begin(stream, spec);
    }

    pub fn stt_feed(&self, stream: u64, samples: &[u8]) {
        lock(&self.stt).backend.feed(stream, samples);
    }

    pub fn stt_end(&self, stream: u64) {
        lock(&self.stt).backend.end(stream);
    }

    pub fn stt_cancel(&self, stream: u64) {
        lock(&self.stt).backend.cancel(stream);
    }

    fn on_frame(&self, frame: AudioFrame) {
        let (events, feed, hook) = {
            let mut inner = lock(&self.inner);
            if inner.closed || inner.state != SessionState::Recording || !inner.capturing {
                return;
            }
            inner.sample = inner.sample.max(frame.end_sample());
            let level = frame_level(&frame.samples);
            let at_sample = inner.sample;
            let events = vec![EngineEvent::Level { level, at_sample }];
            let mut feed = None;
            if !inner.bridge {
                inner.feed_buffer.extend_from_slice(&frame.samples);
                let feed_ms = self.config.feed_ms;
                let feed_bytes = if feed_ms <= 0 {
                    0
                } else {
                    (feed_ms as usize)
                        .saturating_mul(SAMPLE_RATE as usize)
                        .saturating_mul(BYTES_PER_SAMPLE)
                        / 1000
                };
                if feed_bytes == 0 || inner.feed_buffer.len() >= feed_bytes {
                    let data = std::mem::take(&mut inner.feed_buffer);
                    if !data.is_empty() {
                        inner.fed_samples = inner.sample;
                        feed = Some((inner.stream_id, data));
                    }
                }
            }
            let hook = lock(&self.hooks).frame.clone();
            (events, feed, hook)
        };
        self.emit_events(events);
        if let Some((stream, data)) = feed {
            let stt = lock(&self.stt);
            stt.backend.feed(stream, &data);
        }
        if let Some(hook) = hook {
            hook(frame);
        }
    }

    fn emit_events(&self, events: Vec<EngineEvent>) {
        for event in events {
            self.sink.event(event);
        }
    }

    fn start_failure_events(&self, message: &str, source: ErrorSource) -> Vec<EngineEvent> {
        let at = {
            let mut inner = lock(&self.inner);
            inner.capturing = false;
            inner.ending = false;
            inner.state = SessionState::Idle;
            inner.sample
        };
        (self.log)(&format!("error: {message}"));
        Self::failure_events(message, source, at)
    }

    fn failure_events(message: &str, source: ErrorSource, at_sample: i64) -> Vec<EngineEvent> {
        vec![
            EngineEvent::Error {
                message: message.to_string(),
                source,
            },
            EngineEvent::SessionState {
                state: SessionState::Error,
                reason: Some(message.to_string()),
            },
            EngineEvent::Level {
                level: 0.0,
                at_sample,
            },
            EngineEvent::SessionState {
                state: SessionState::Idle,
                reason: Some(message.to_string()),
            },
        ]
    }

    fn fail_session(&self, message: &str, source: ErrorSource) -> Vec<EngineEvent> {
        let (events, stream) = {
            let mut inner = lock(&self.inner);
            inner.capturing = false;
            inner.ending = false;
            inner.state = SessionState::Idle;
            inner.feed_buffer.clear();
            let at = inner.sample;
            let stream = inner.stream_id;
            (Self::failure_events(message, source, at), stream)
        };
        (self.log)(&format!("error: {message}"));
        lock(&self.capture).stop();
        lock(&self.stt).backend.cancel(stream);
        events
    }

    fn handle_update(
        &self,
        stream: u64,
        committed: String,
        tentative: String,
        tokens: Vec<SttToken>,
    ) {
        if lock(&self.inner).bridge {
            let hook = lock(&self.hooks).raw_stt.clone();
            if let Some(hook) = hook {
                hook(RawSttEvent::Update {
                    stream,
                    committed,
                    tentative,
                    tokens,
                });
            }
            return;
        }
        let event = {
            let mut inner = lock(&self.inner);
            if inner.closed
                || inner.state != SessionState::Recording
                || stream != inner.stream_id
            {
                return;
            }
            if !committed.starts_with(&inner.raw_fed) {
                (self.log)(&format!(
                    "ignoring non-append committed text for stream {stream}"
                ));
                return;
            }
            let delta = committed[inner.raw_fed.len()..].to_string();
            inner.raw_fed = committed.clone();
            let fed = inner.fed_samples;
            let timings = if delta.is_empty() {
                Vec::new()
            } else {
                inner
                    .token_builder
                    .feed(&delta, &tokens, fed)
                    .into_iter()
                    .map(|token| (token.text, token.t0_sample, token.t1_sample))
                    .collect()
            };
            EngineEvent::Tokens {
                committed,
                tentative,
                timings,
            }
        };
        self.emit_events(vec![event]);
    }

    fn handle_final(&self, stream: u64, text: String, tokens: Vec<SttToken>) {
        if lock(&self.inner).bridge {
            let hook = lock(&self.hooks).raw_stt.clone();
            if let Some(hook) = hook {
                hook(RawSttEvent::Final {
                    stream,
                    text,
                    tokens,
                });
            }
            return;
        }
        let mut events = Vec::new();
        {
            let mut inner = lock(&self.inner);
            if inner.closed
                || inner.state != SessionState::Recording
                || !inner.ending
                || stream != inner.stream_id
            {
                return;
            }
            let raw_fed = inner.raw_fed.clone();
            let fed = inner.fed_samples;
            let mut delta = String::new();
            if raw_fed.is_empty() {
                delta = text.clone();
            } else {
                let stable = raw_fed.trim().to_string();
                if text.starts_with(&stable) {
                    delta = text[stable.len()..].to_string();
                } else {
                    let message = format!(
                        "stream {stream} final text revised the typed prefix; leaving already typed text"
                    );
                    (self.log)(&message);
                    events.push(EngineEvent::Error {
                        message,
                        source: ErrorSource::SttFinal,
                    });
                }
            }
            inner.raw_fed = text.clone();
            let timings = if delta.is_empty() {
                Vec::new()
            } else {
                inner
                    .token_builder
                    .feed(&delta, &tokens, fed)
                    .into_iter()
                    .map(|token| (token.text, token.t0_sample, token.t1_sample))
                    .collect()
            };
            events.push(EngineEvent::Tokens {
                committed: text,
                tentative: String::new(),
                timings,
            });
            inner.ending = false;
            inner.capturing = false;
            inner.state = SessionState::Idle;
            events.push(EngineEvent::SessionState {
                state: SessionState::Idle,
                reason: None,
            });
        }
        self.emit_events(events);
    }

    fn handle_capture_error(&self, message: String) {
        if lock(&self.inner).bridge {
            let hook = lock(&self.hooks).capture_error.clone();
            if let Some(hook) = hook {
                hook(message);
            }
            return;
        }
        if lock(&self.inner).state != SessionState::Recording {
            return;
        }
        let events = self.fail_session(&message, ErrorSource::Capture);
        self.emit_events(events);
    }

    fn handle_stt_error(&self, message: String) {
        let (bridge, recording) = {
            let mut inner = lock(&self.inner);
            inner.stt_error = Some(message.clone());
            (
                inner.bridge,
                inner.state == SessionState::Recording,
            )
        };
        if bridge {
            let hook = lock(&self.hooks).raw_stt.clone();
            if let Some(hook) = hook {
                hook(RawSttEvent::Error { message });
            }
            return;
        }
        if recording {
            let events = self.fail_session(&message, ErrorSource::Stt);
            self.emit_events(events);
        } else {
            self.emit_events(vec![EngineEvent::Error {
                message,
                source: ErrorSource::Stt,
            }]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stt::SttCallbacks;
    use std::collections::HashMap;
    use std::io;
    use std::sync::Mutex;

    struct RecordingSink {
        events: Mutex<Vec<EngineEvent>>,
    }

    impl RecordingSink {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                events: Mutex::new(Vec::new()),
            })
        }

        fn events(&self) -> Vec<EngineEvent> {
            self.events.lock().unwrap().clone()
        }
    }

    impl EngineSink for RecordingSink {
        fn event(&self, event: EngineEvent) {
            self.events.lock().unwrap().push(event);
        }
    }

    struct CaptureCallbacks {
        on_frame: Option<Box<dyn Fn(AudioFrame) + Send>>,
        on_error: Option<Box<dyn Fn(String) + Send>>,
    }

    struct CaptureState {
        running: bool,
        cursor: i64,
        starts: usize,
        stops: usize,
        fail_start: Option<String>,
    }

    #[derive(Clone)]
    struct FakeCapture {
        callbacks: Arc<Mutex<CaptureCallbacks>>,
        state: Arc<Mutex<CaptureState>>,
    }

    impl FakeCapture {
        fn new() -> Self {
            Self {
                callbacks: Arc::new(Mutex::new(CaptureCallbacks {
                    on_frame: None,
                    on_error: None,
                })),
                state: Arc::new(Mutex::new(CaptureState {
                    running: false,
                    cursor: 0,
                    starts: 0,
                    stops: 0,
                    fail_start: None,
                })),
            }
        }

        fn fail_start(&self, message: &str) {
            self.state.lock().unwrap().fail_start = Some(message.to_string());
        }

        fn emit_samples(&self, value: f32, samples: usize) {
            let start = {
                let mut state = self.state.lock().unwrap();
                let start = state.cursor;
                state.cursor += samples as i64;
                start
            };
            let mut data = Vec::with_capacity(samples * 4);
            for _ in 0..samples {
                data.extend_from_slice(&value.to_le_bytes());
            }
            self.deliver(AudioFrame::new(start, data));
        }

        fn emit_frame(&self, frame: AudioFrame) {
            let callbacks = self.callbacks.lock().unwrap();
            if let Some(on_frame) = &callbacks.on_frame {
                on_frame(frame);
            } else {
                panic!("capture has no on_frame");
            }
        }

        fn deliver(&self, frame: AudioFrame) {
            let callbacks = self.callbacks.lock().unwrap();
            if let Some(on_frame) = &callbacks.on_frame {
                on_frame(frame);
            } else {
                panic!("capture has no on_frame");
            }
        }

        fn error(&self, message: &str) {
            let callbacks = self.callbacks.lock().unwrap();
            if let Some(on_error) = &callbacks.on_error {
                on_error(message.to_string());
            } else {
                panic!("capture has no on_error");
            }
        }

        fn is_running(&self) -> bool {
            self.state.lock().unwrap().running
        }

        fn starts(&self) -> usize {
            self.state.lock().unwrap().starts
        }
    }

    impl Capture for FakeCapture {
        fn start(
            &mut self,
            on_frame: Box<dyn Fn(AudioFrame) + Send>,
            on_error: Box<dyn Fn(String) + Send>,
        ) -> io::Result<()> {
            if let Some(message) = self.state.lock().unwrap().fail_start.clone() {
                return Err(io::Error::new(io::ErrorKind::Other, message));
            }
            {
                let mut callbacks = self.callbacks.lock().unwrap();
                callbacks.on_frame = Some(on_frame);
                callbacks.on_error = Some(on_error);
            }
            let mut state = self.state.lock().unwrap();
            state.running = true;
            state.cursor = 0;
            state.starts += 1;
            Ok(())
        }

        fn stop(&mut self) {
            let mut state = self.state.lock().unwrap();
            state.running = false;
            state.stops += 1;
        }
    }

    struct SttState {
        callbacks: Option<SttCallbacks>,
        calls: Vec<String>,
        fail_start: Option<String>,
        final_on_end: Option<String>,
        samples: HashMap<u64, usize>,
    }

    #[derive(Clone)]
    struct FakeStt {
        state: Arc<Mutex<SttState>>,
    }

    impl FakeStt {
        fn new() -> Self {
            Self {
                state: Arc::new(Mutex::new(SttState {
                    callbacks: None,
                    calls: Vec::new(),
                    fail_start: None,
                    final_on_end: None,
                    samples: HashMap::new(),
                })),
            }
        }

        fn fail_start(&self, message: &str) {
            self.state.lock().unwrap().fail_start = Some(message.to_string());
        }

        fn final_on_end(&self, text: &str) {
            self.state.lock().unwrap().final_on_end = Some(text.to_string());
        }

        fn calls(&self) -> Vec<String> {
            self.state.lock().unwrap().calls.clone()
        }

        fn samples(&self, stream: u64) -> usize {
            *self.state.lock().unwrap().samples.get(&stream).unwrap_or(&0)
        }

        fn callbacks(&self) -> SttCallbacks {
            self.state
                .lock()
                .unwrap()
                .callbacks
                .clone()
                .expect("stt has no callbacks")
        }

        fn update(&self, committed: &str, tentative: &str, tokens: Vec<SttToken>) {
            self.update_stream(0, committed, tentative, tokens);
        }

        fn update_stream(
            &self,
            stream: u64,
            committed: &str,
            tentative: &str,
            tokens: Vec<SttToken>,
        ) {
            (self.callbacks().on_update)(
                stream,
                committed.to_string(),
                tentative.to_string(),
                tokens,
            );
        }

        fn final_stream(&self, stream: u64, text: &str, tokens: Vec<SttToken>) {
            (self.callbacks().on_final)(stream, text.to_string(), tokens);
        }

        fn error(&self, message: &str) {
            (self.callbacks().on_error)(message.to_string());
        }
    }

    impl SttBackend for FakeStt {
        fn start(&mut self, callbacks: SttCallbacks) -> io::Result<()> {
            let mut state = self.state.lock().unwrap();
            if let Some(message) = state.fail_start.clone() {
                return Err(io::Error::new(io::ErrorKind::Other, message));
            }
            state.callbacks = Some(callbacks);
            Ok(())
        }

        fn begin(&self, stream: u64, spec: Value) {
            let mut state = self.state.lock().unwrap();
            state.calls.push(format!("begin:{stream}:{spec}"));
            state.samples.insert(stream, 0);
        }

        fn feed(&self, stream: u64, samples: &[u8]) {
            let mut state = self.state.lock().unwrap();
            state.calls.push(format!("feed:{stream}"));
            *state.samples.entry(stream).or_insert(0) += samples.len() / 4;
        }

        fn end(&self, stream: u64) {
            let final_text = {
                let mut state = self.state.lock().unwrap();
                state.calls.push(format!("end:{stream}"));
                state.final_on_end.take()
            };
            if let Some(text) = final_text {
                let callbacks = self.callbacks();
                (callbacks.on_final)(stream, text, Vec::new());
            }
        }

        fn cancel(&self, stream: u64) {
            self.state.lock().unwrap().calls.push(format!("cancel:{stream}"));
        }

        fn close(&mut self) {
            self.state.lock().unwrap().calls.push("close".to_string());
        }
    }

    struct Harness {
        engine: Arc<CoreEngine>,
        capture: FakeCapture,
        stt: FakeStt,
        sink: Arc<RecordingSink>,
    }

    fn harness_with<F>(configure: F) -> Harness
    where
        F: FnOnce(&FakeCapture, &FakeStt),
    {
        harness_with_feed(0, configure)
    }

    fn harness_with_feed<F>(feed_ms: i64, configure: F) -> Harness
    where
        F: FnOnce(&FakeCapture, &FakeStt),
    {
        let capture = FakeCapture::new();
        let stt = FakeStt::new();
        configure(&capture, &stt);
        let sink = RecordingSink::new();
        let log: LogFn = Arc::new(|_| {});
        let config = EngineConfig {
            stream: serde_json::json!({"mode": "buffered"}),
            feed_ms,
        };
        let stt_clone = stt.clone();
        let factory: Box<dyn Fn() -> Box<dyn SttBackend> + Send> =
            Box::new(move || Box::new(stt_clone.clone()));
        let engine = CoreEngine::new(
            config,
            Box::new(capture.clone()),
            Box::new(stt.clone()),
            factory,
            sink.clone(),
            log,
        );
        Harness {
            engine,
            capture,
            stt,
            sink,
        }
    }

    fn harness() -> Harness {
        harness_with(|_, _| {})
    }

    fn stt_token(text: &str, t0_ms: i64, t1_ms: i64) -> SttToken {
        SttToken {
            text: text.to_string(),
            t0_ms: Some(t0_ms),
            t1_ms: Some(t1_ms),
        }
    }

    #[test]
    fn session_start_stop_lifecycle_finalizes_stt_and_emits_final_tokens() {
        let h = harness_with(|_, stt| stt.final_on_end("hello world"));
        assert_eq!(h.engine.session_state(), SessionState::Idle);
        h.engine.start_session().unwrap();
        assert_eq!(h.engine.session_state(), SessionState::Recording);
        assert!(h.capture.is_running());
        assert_eq!(h.capture.starts(), 1);
        assert!(h.stt.calls()[0].starts_with("begin:0:"));
        h.capture.emit_samples(0.0, 8000);
        h.stt.update("hello ", "", vec![]);
        h.engine.stop_session();
        assert_eq!(h.engine.session_state(), SessionState::Idle);
        assert!(!h.capture.is_running());
        assert!(h.stt.calls().iter().any(|call| call == "end:0"));
        let events = h.sink.events();
        assert!(events.contains(&EngineEvent::SessionState {
            state: SessionState::Recording,
            reason: None,
        }));
        assert!(matches!(
            events.last(),
            Some(EngineEvent::SessionState {
                state: SessionState::Idle,
                ..
            })
        ));
        assert!(events.iter().any(|event| matches!(
            event,
            EngineEvent::Tokens { committed, .. } if committed == "hello world"
        )));
    }

    #[test]
    fn token_timing_is_reported_in_samples() {
        let h = harness();
        h.engine.start_session().unwrap();
        h.capture.emit_samples(0.0, 500);
        h.stt.update(
            "Hello world",
            "there",
            vec![
                stt_token("Hello", 0, 10),
                stt_token("world", 10, 20),
            ],
        );
        let events = h.sink.events();
        let tokens = events
            .iter()
            .find_map(|event| match event {
                EngineEvent::Tokens {
                    committed,
                    tentative,
                    timings,
                } => Some((committed, tentative, timings)),
                _ => None,
            })
            .expect("tokens event");
        assert_eq!(tokens.0, "Hello world");
        assert_eq!(tokens.1, "there");
        assert_eq!(
            tokens.2.as_slice(),
            &[
                ("Hello ".to_string(), 0, 160),
                ("world".to_string(), 160, 320),
            ]
        );
    }

    #[test]
    fn level_frames_are_reported_while_recording_and_zero_while_idle() {
        let h = harness_with(|_, stt| stt.final_on_end("x"));
        h.engine.start_session().unwrap();
        h.capture.emit_samples(0.1, 1280);
        h.capture.emit_samples(0.0, 1280);
        h.engine.stop_session();
        assert_eq!(h.engine.session_state(), SessionState::Idle);
        let events = h.sink.events();
        let levels: Vec<(f32, i64)> = events
            .iter()
            .filter_map(|event| match event {
                EngineEvent::Level { level, at_sample } => Some((*level, *at_sample)),
                _ => None,
            })
            .collect();
        assert!(levels[0].0 > 0.3, "loud level was {}", levels[0].0);
        assert_eq!(levels[0].1, 1280);
        assert_eq!(levels[1].0, 0.0);
        let last = levels.last().unwrap();
        assert_eq!(last.0, 0.0);
        assert_eq!(last.1, 2560);
    }

    #[test]
    fn sample_clock_is_monotonic() {
        let h = harness();
        h.engine.start_session().unwrap();
        let mut previous = h.engine.sample();
        for _ in 0..4 {
            h.capture.emit_samples(0.0, 1280);
            let current = h.engine.sample();
            assert!(current >= previous);
            previous = current;
        }
        assert_eq!(previous, 4 * 1280);
        // An overlapping or out-of-order frame never moves the clock backward.
        h.capture.emit_frame(AudioFrame::new(500, vec![0u8; 400]));
        assert_eq!(h.engine.sample(), 4 * 1280);
    }

    #[test]
    fn capture_start_failure_emits_error_and_idle() {
        let h = harness_with(|capture, _| capture.fail_start("no mic"));
        let error = h.engine.start_session().unwrap_err();
        assert_eq!(error.source, ErrorSource::Capture);
        assert_eq!(error.message, "no mic");
        assert_eq!(h.engine.session_state(), SessionState::Idle);
        assert!(!h.capture.is_running());
        let events = h.sink.events();
        assert!(events.contains(&EngineEvent::Error {
            message: "no mic".to_string(),
            source: ErrorSource::Capture,
        }));
        assert!(matches!(
            events.last(),
            Some(EngineEvent::SessionState {
                state: SessionState::Idle,
                ..
            })
        ));
    }

    #[test]
    fn worker_start_failure_emits_error_and_idle() {
        let h = harness_with(|_, stt| stt.fail_start("no worker"));
        let error = h.engine.start_session().unwrap_err();
        assert_eq!(error.source, ErrorSource::Stt);
        assert_eq!(error.message, "no worker");
        assert_eq!(h.engine.session_state(), SessionState::Idle);
        assert!(!h.capture.is_running());
        let events = h.sink.events();
        assert!(events.contains(&EngineEvent::Error {
            message: "no worker".to_string(),
            source: ErrorSource::Stt,
        }));
        assert!(matches!(
            events.last(),
            Some(EngineEvent::SessionState {
                state: SessionState::Idle,
                ..
            })
        ));
    }

    #[test]
    fn runtime_capture_failure_emits_error_and_idle() {
        let h = harness();
        h.engine.start_session().unwrap();
        h.capture.emit_samples(0.0, 1280);
        h.capture.error("no mic");
        assert_eq!(h.engine.session_state(), SessionState::Idle);
        assert!(!h.capture.is_running());
        let events = h.sink.events();
        assert!(events.contains(&EngineEvent::Error {
            message: "no mic".to_string(),
            source: ErrorSource::Capture,
        }));
        assert!(matches!(
            events.last(),
            Some(EngineEvent::SessionState {
                state: SessionState::Idle,
                ..
            })
        ));
    }

    #[test]
    fn runtime_worker_failure_emits_error_and_idle() {
        let h = harness();
        h.engine.start_session().unwrap();
        h.capture.emit_samples(0.0, 1280);
        h.stt.error("worker died");
        assert_eq!(h.engine.session_state(), SessionState::Idle);
        assert!(!h.capture.is_running());
        let events = h.sink.events();
        assert!(events.contains(&EngineEvent::Error {
            message: "worker died".to_string(),
            source: ErrorSource::Stt,
        }));
        assert!(matches!(
            events.last(),
            Some(EngineEvent::SessionState {
                state: SessionState::Idle,
                ..
            })
        ));
    }

    #[test]
    fn closed_engine_rejects_ensure_stt_and_start_session_without_respawning() {
        let capture = FakeCapture::new();
        let stt = FakeStt::new();
        let created: Arc<Mutex<Vec<FakeStt>>> = Arc::new(Mutex::new(Vec::new()));
        let created_factory = created.clone();
        let factory: Box<dyn Fn() -> Box<dyn SttBackend> + Send> = Box::new(move || {
            let fresh = FakeStt::new();
            created_factory.lock().unwrap().push(fresh.clone());
            Box::new(fresh)
        });
        let sink = RecordingSink::new();
        let log: LogFn = Arc::new(|_| {});
        let engine = CoreEngine::new(
            EngineConfig {
                stream: serde_json::json!({}),
                feed_ms: 0,
            },
            Box::new(capture),
            Box::new(stt.clone()),
            factory,
            sink,
            log,
        );
        engine.ensure_stt().unwrap();
        stt.error("worker died");
        engine.close();
        let calls_after_close = stt.calls().len();

        let error = engine.ensure_stt().unwrap_err();
        assert_eq!(error, CLOSED_ERROR);
        let error = engine.start_session().unwrap_err();
        assert_eq!(error.message, CLOSED_ERROR);
        assert_eq!(error.source, ErrorSource::Stt);
        assert!(created.lock().unwrap().is_empty());
        assert_eq!(stt.calls().len(), calls_after_close);
    }

    #[test]
    fn stale_stream_updates_and_finals_from_previous_stream_are_ignored() {
        let h = harness_with(|_, stt| stt.final_on_end("first"));
        h.engine.start_session().unwrap();
        h.capture.emit_samples(0.0, 1280);
        h.stt.update("first ", "", vec![]);
        h.engine.stop_session();
        assert_eq!(h.engine.session_state(), SessionState::Idle);

        h.engine.start_session().unwrap();
        assert!(h.stt.calls().iter().any(|call| call.starts_with("begin:1:")));
        h.capture.emit_samples(0.0, 1280);
        let before = h.sink.events().len();
        h.stt.update_stream(0, "stale ", "", vec![]);
        h.stt.final_stream(0, "stale", vec![]);
        assert_eq!(h.sink.events().len(), before);
        assert_eq!(h.engine.session_state(), SessionState::Recording);

        h.stt.update_stream(1, "fresh", "", vec![]);
        let events = h.sink.events();
        assert!(events.iter().skip(before).any(|event| matches!(
            event,
            EngineEvent::Tokens { committed, .. } if committed == "fresh"
        )));
        h.engine.stop_session();
        h.stt.final_stream(1, "fresh.", vec![]);
        assert_eq!(h.engine.session_state(), SessionState::Idle);
    }

    #[test]
    fn stop_session_times_out_and_returns_to_idle_when_final_never_arrives() {
        let h = harness();
        h.engine.start_session().unwrap();
        h.capture.emit_samples(0.0, 1280);
        h.stt.update("partial ", "", vec![]);
        let before_stop = h.sink.events().len();
        h.engine.stop_session();
        assert_eq!(h.engine.session_state(), SessionState::Recording);

        let deadline = std::time::Instant::now() + STOP_TIMEOUT + Duration::from_secs(2);
        while h.engine.session_state() != SessionState::Idle
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(h.engine.session_state(), SessionState::Idle);
        let events = h.sink.events();
        let terminal = &events[before_stop..];
        assert!(terminal.iter().any(|event| matches!(
            event,
            EngineEvent::Error { message, source: ErrorSource::Stt }
                if message.contains("timed out")
        )));
        assert!(terminal.iter().any(|event| matches!(
            event,
            EngineEvent::Tokens { committed, .. } if committed == "partial "
        )));
        assert!(matches!(
            terminal.last(),
            Some(EngineEvent::SessionState {
                state: SessionState::Idle,
                ..
            })
        ));

        h.engine.start_session().unwrap();
        assert_eq!(h.engine.session_state(), SessionState::Recording);
        h.engine.close();
    }

    #[test]
    fn worker_error_restart_recreates_worker_and_clears_stt_error() {
        let capture = FakeCapture::new();
        let first = FakeStt::new();
        let created: Arc<Mutex<Vec<FakeStt>>> = Arc::new(Mutex::new(Vec::new()));
        let created_factory = created.clone();
        let factory: Box<dyn Fn() -> Box<dyn SttBackend> + Send> = Box::new(move || {
            let fresh = FakeStt::new();
            created_factory.lock().unwrap().push(fresh.clone());
            Box::new(fresh)
        });
        let sink = RecordingSink::new();
        let log: LogFn = Arc::new(|_| {});
        let engine = CoreEngine::new(
            EngineConfig {
                stream: serde_json::json!({}),
                feed_ms: 0,
            },
            Box::new(capture.clone()),
            Box::new(first.clone()),
            factory,
            sink,
            log,
        );
        engine.start_session().unwrap();
        capture.emit_samples(0.0, 1280);
        first.error("worker died");
        assert_eq!(engine.session_state(), SessionState::Idle);
        assert!(created.lock().unwrap().is_empty());

        engine.start_session().unwrap();
        let created_fakes = created.lock().unwrap().clone();
        assert_eq!(created_fakes.len(), 1);
        assert!(first.calls().iter().any(|call| call == "close"));
        assert!(created_fakes[0]
            .calls()
            .iter()
            .any(|call| call.starts_with("begin:1:")));

        engine.ensure_stt().unwrap();
        assert_eq!(created.lock().unwrap().len(), 1);
        engine.close();
    }

    #[test]
    fn stop_session_flushes_buffered_audio_when_feed_ms_is_positive() {
        let h = harness_with_feed(160, |_, stt| stt.final_on_end("x"));
        h.engine.start_session().unwrap();
        h.capture.emit_samples(0.0, 1280);
        assert_eq!(h.stt.samples(0), 0);
        h.engine.stop_session();
        assert_eq!(h.stt.samples(0), 1280);
        assert!(h.stt.calls().iter().any(|call| call == "feed:0"));
        assert!(h.stt.calls().iter().any(|call| call == "end:0"));
        assert_eq!(h.engine.session_state(), SessionState::Idle);
    }
}
