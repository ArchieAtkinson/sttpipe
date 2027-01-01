use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, RwLock, Weak};

use serde_json::{json, Map, Value};
use sttpipe_core::capture::Capture;
use sttpipe_core::engine::{
    CoreEngine, EngineConfig, EngineEvent, EngineSink, ErrorSource as CoreErrorSource,
    SessionState as CoreSessionState,
};
use sttpipe_core::stt::{SttBackend, SttProcess};

use crate::display::DisplayStore;
use crate::formatting::{Formatter, Tag};
use crate::output::SegmentOutput;
use crate::server::Broadcaster;
use crate::pipeline::TextPipeline;
use crate::stream::{Action, CoreSink, ErrorSource, Event, OutputOp};
use crate::timeline::Timeline;
use crate::tokens::Token;

fn value_map(pairs: Vec<(&str, Value)>) -> Map<String, Value> {
    let mut map = Map::new();
    for (key, value) in pairs {
        map.insert(key.to_string(), value);
    }
    map
}

fn tag_value(tag: &Option<Tag>) -> Value {
    match tag {
        Some(tag) => Value::String(tag.as_str().to_string()),
        None => Value::Null,
    }
}

fn tag_label(tag: &Option<Tag>) -> &str {
    tag.as_ref().map(Tag::as_str).unwrap_or("")
}

fn error_data(message: &str, source: ErrorSource) -> Map<String, Value> {
    value_map(vec![
        ("message", Value::String(message.to_string())),
        ("source", serde_json::to_value(source).unwrap()),
    ])
}

fn map_core_source(source: CoreErrorSource) -> ErrorSource {
    match source {
        CoreErrorSource::Stt => ErrorSource::Stt,
        CoreErrorSource::Capture => ErrorSource::Capture,
        CoreErrorSource::SttFinal => ErrorSource::SttFinal,
    }
}

pub type LogFn = Arc<dyn Fn(&str) + Send + Sync>;

pub const IDLE: &str = "idle";
pub const RECORDING: &str = "recording";
pub const LEVEL_FLOOR_DBFS: f64 = -60.0;
pub const LEVEL_CEILING_DBFS: f64 = -6.0;
pub const LEVEL_ATTACK: f32 = 0.5;
pub const LEVEL_RELEASE: f32 = 0.15;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SttStreamMode {
    CacheAware,
    Buffered,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputMode {
    Stream,
    Segment,
    Draft,
}

impl OutputMode {
    pub fn is_stream(self) -> bool {
        self == Self::Stream
    }

    pub fn is_draft(self) -> bool {
        self == Self::Draft
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stream => "stream",
            Self::Segment => "segment",
            Self::Draft => "draft",
        }
    }
}

#[derive(Debug, Clone)]
pub struct CoreConfig {
    pub socket_path: PathBuf,
    pub capture_bin: String,
    pub capture_target: Option<String>,
    pub stt_worker_bin: String,
    pub model_path: PathBuf,
    pub stt_stream_mode: SttStreamMode,
    pub stt_att_right: i64,
    pub stt_feed_ms: i64,
    pub stt_left_ms: i64,
    pub stt_chunk_ms: i64,
    pub stt_right_ms: i64,
    pub stt_backend: String,
    pub stt_perf_log: bool,
    pub output_mode: OutputMode,
}

#[derive(Debug, Clone)]
struct StatusSnapshot {
    state: String,
    tag: Option<Tag>,
    input_level: f32,
    session_generation: u64,
    error: Option<String>,
}

#[derive(Clone)]
struct Boundary {
    at_sample: i64,
    next_tag: Option<Tag>,
    paragraph_end: bool,
    after: Vec<Action>,
}

struct Segment {
    id: u64,
    tag: Option<Tag>,
    start_sample: i64,
    output: SegmentOutput,
    buffered: Vec<Token>,
    transformer_touched: bool,
}

#[derive(Debug, Clone, PartialEq)]
enum DraftEntry {
    Text {
        tag: Option<Tag>,
        raw: String,
        separator: String,
    },
    Literal {
        text: String,
    },
}

#[derive(Clone, PartialEq)]
struct DraftSnapshot {
    entries: Vec<DraftEntry>,
    active_raw: String,
}

#[derive(Debug, Clone, Copy)]
enum Control {
    SessionToggle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ControlAction {
    Start(u64),
    Stop(u64),
}

struct ControlQueue {
    sender: Mutex<Option<std::sync::mpsc::Sender<ControlAction>>>,
    handle: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl ControlQueue {
    fn enqueue(&self, action: ControlAction) -> Result<(), String> {
        let sender = self.sender.lock().unwrap_or_else(|e| e.into_inner());
        match sender.as_ref() {
            Some(sender) => sender
                .send(action)
                .map_err(|_| "control queue is closed".to_string()),
            None => Err("control queue is closed".to_string()),
        }
    }
}

pub struct Daemon {
    inner: Mutex<Inner>,
    timeline: Arc<Mutex<Timeline>>,
    status: Arc<RwLock<StatusSnapshot>>,
    display: Arc<DisplayStore>,
    engine: OnceLock<Arc<CoreEngine>>,
    control: OnceLock<ControlQueue>,
}

fn stream_spec(config: &CoreConfig) -> Value {
    match config.stt_stream_mode {
        SttStreamMode::CacheAware => {
            json!({"mode": "cache_aware", "att_right": config.stt_att_right})
        }
        SttStreamMode::Buffered => json!({
            "mode": "buffered",
            "left_ms": config.stt_left_ms,
            "chunk_ms": config.stt_chunk_ms,
            "right_ms": config.stt_right_ms,
        }),
    }
}

struct Inner {
    config: CoreConfig,
    pipeline: TextPipeline,
    formatter: Arc<dyn Formatter>,
    sink: Arc<dyn CoreSink>,
    log: LogFn,
    closed: bool,
    timeline: Arc<Mutex<Timeline>>,
    status_snapshot: Arc<RwLock<StatusSnapshot>>,
    display: Arc<DisplayStore>,
    hub: Option<Arc<Broadcaster>>,
    state: String,
    tag: Option<Tag>,
    segment: Option<Segment>,
    next_segment_id: u64,
    boundaries: VecDeque<Boundary>,
    final_tokens: Vec<(String, i64, i64)>,
    committed: String,
    tentative: String,
    draft: Vec<DraftEntry>,
    draft_undo: Vec<DraftSnapshot>,
    session_draft_finalized: usize,
    final_text: Option<String>,
    final_timings: Vec<(String, i64, i64)>,
    final_revised: bool,
    stop_at: Option<i64>,
    stopping: bool,
    sample: i64,
    last_level_sample: i64,
    input_level: f32,
    pending_controls: VecDeque<Control>,
    buffering: bool,
    pending_output: Option<(u64, String)>,
    session_generation: u64,
    last_event_sample: i64,
    startup_pending: bool,
    deferred_events: VecDeque<EngineEvent>,
    error: Option<String>,
}

struct DaemonSink {
    weak: Weak<Daemon>,
}

impl EngineSink for DaemonSink {
    fn event(&self, event: EngineEvent) {
        let Some(daemon) = self.weak.upgrade() else {
            return;
        };
        daemon.handle_engine_event(event);
    }
}

impl Daemon {
    pub fn new(
        config: CoreConfig,
        display: Arc<DisplayStore>,
        capture: Box<dyn Capture>,
        stt: SttProcess,
        stt_factory: Box<dyn Fn() -> SttProcess + Send>,
        transformers: TextPipeline,
        formatter: Arc<dyn Formatter>,
        sink: Arc<dyn CoreSink>,
        log: LogFn,
    ) -> Arc<Self> {
        let factory: Box<dyn Fn() -> Box<dyn SttBackend> + Send> =
            Box::new(move || Box::new(stt_factory()));
        Self::build(
            config,
            display,
            capture,
            Box::new(stt),
            factory,
            transformers,
            formatter,
            sink,
            log,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        config: CoreConfig,
        display: Arc<DisplayStore>,
        capture: Box<dyn Capture>,
        stt: Box<dyn SttBackend>,
        stt_factory: Box<dyn Fn() -> Box<dyn SttBackend> + Send>,
        pipeline: TextPipeline,
        formatter: Arc<dyn Formatter>,
        sink: Arc<dyn CoreSink>,
        log: LogFn,
    ) -> Arc<Self> {
        let timeline = Arc::new(Mutex::new(Timeline::new()));
        let status_snapshot = Arc::new(RwLock::new(StatusSnapshot {
            state: IDLE.to_string(),
            tag: None,
            input_level: 0.0,
            session_generation: 0,
            error: None,
        }));
        let engine_config = EngineConfig {
            stream: stream_spec(&config),
            feed_ms: config.stt_feed_ms,
        };
        let inner = Inner {
            config,
            pipeline,
            formatter,
            sink,
            log: log.clone(),
            closed: false,
            timeline: Arc::clone(&timeline),
            status_snapshot: Arc::clone(&status_snapshot),
            display: Arc::clone(&display),
            hub: None,
            state: IDLE.to_string(),
            tag: None,
            segment: None,
            next_segment_id: 0,
            boundaries: VecDeque::new(),
            final_tokens: Vec::new(),
            committed: String::new(),
            tentative: String::new(),
            draft: Vec::new(),
            draft_undo: Vec::new(),
            session_draft_finalized: 0,
            final_text: None,
            final_timings: Vec::new(),
            final_revised: false,
            stop_at: None,
            stopping: false,
            sample: 0,
            last_level_sample: 0,
            input_level: 0.0,
            pending_controls: VecDeque::new(),
            buffering: false,
            pending_output: None,
            session_generation: 0,
            last_event_sample: 0,
            startup_pending: false,
            deferred_events: VecDeque::new(),
            error: None,
        };
        let daemon = Arc::new(Daemon {
            inner: Mutex::new(inner),
            timeline,
            status: status_snapshot,
            display,
            engine: OnceLock::new(),
            control: OnceLock::new(),
        });
        let control_log = log.clone();
        match Self::spawn_control_queue(Arc::downgrade(&daemon)) {
            Ok(queue) => {
                let _ = daemon.control.set(queue);
            }
            Err(error) => {
                control_log(&format!("failed to spawn control thread: {error}"));
            }
        }
        let weak = Arc::downgrade(&daemon);
        let engine = CoreEngine::new(
            engine_config,
            capture,
            stt,
            stt_factory,
            Arc::new(DaemonSink { weak }),
            log,
        );
        let _ = daemon.engine.set(engine);
        daemon
    }

    fn spawn_control_queue(weak: Weak<Daemon>) -> std::io::Result<ControlQueue> {
        let (sender, receiver) = std::sync::mpsc::channel::<ControlAction>();
        let handle = std::thread::Builder::new()
            .name("sttpipe-control".to_string())
            .spawn(move || {
                while let Ok(action) = receiver.recv() {
                    let Some(daemon) = weak.upgrade() else {
                        break;
                    };
                    match action {
                        ControlAction::Start(generation) => {
                            daemon.start_session_if_idle(generation);
                        }
                        ControlAction::Stop(generation) => {
                            daemon.stop_session_if_recording(generation);
                        }
                    }
                }
            })?;
        Ok(ControlQueue {
            sender: Mutex::new(Some(sender)),
            handle: Mutex::new(Some(handle)),
        })
    }

    fn engine(&self) -> Arc<CoreEngine> {
        self.engine
            .get()
            .expect("engine not initialized")
            .clone()
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn handle_engine_event(&self, event: EngineEvent) {
        self.handle_engine_event_mode(event, false);
    }

    fn handle_engine_event_mode(&self, event: EngineEvent, draining: bool) {
        let (controls, cancel_engine): (Vec<ControlAction>, bool) = {
            let mut inner = self.lock();
            if inner.closed {
                return;
            }
            if inner.startup_pending
                && !draining
                && matches!(
                    &event,
                    EngineEvent::Tokens { .. }
                        | EngineEvent::Level { .. }
                        | EngineEvent::SessionState {
                            state: CoreSessionState::Idle,
                            ..
                        }
                )
            {
                inner.deferred_events.push_back(event);
                return;
            }
            let result = match event {
                EngineEvent::SessionState {
                    state: CoreSessionState::Recording,
                    ..
                } => {
                    inner.on_recording();
                    Ok(())
                }
                EngineEvent::SessionState {
                    state: CoreSessionState::Idle,
                    ..
                } => inner.on_idle(),
                EngineEvent::SessionState {
                    state: CoreSessionState::Error,
                    ..
                } => Ok(()),
                EngineEvent::Tokens {
                    committed,
                    tentative,
                    timings,
                    final_text,
                    final_timings,
                    ..
                } => inner.on_tokens(committed, tentative, timings, final_text, final_timings),
                EngineEvent::Level { level, at_sample } => {
                    inner.on_level(level, at_sample);
                    Ok(())
                }
                EngineEvent::Error { message, source } => {
                    inner.on_engine_error(message, map_core_source(source));
                    Ok(())
                }
            };
            let mut cancel_engine = false;
            if let Err((message, source)) = result {
                cancel_engine = inner.state == RECORDING;
                inner.fail_inner(&message, source, true);
            }
            let controls = inner.take_control_actions();
            (controls, cancel_engine || false)
        };
        if cancel_engine {
            self.engine().cancel_session();
        }
        for control in controls {
            self.dispatch_control_action(control);
        }
    }

    fn dispatch_control_action(&self, action: ControlAction) {
        match action {
            ControlAction::Stop(generation) => {
                // Stopping does not wait on plugin workers, so it runs
                // synchronously on the returning worker.
                self.stop_session_if_recording(generation);
            }
            ControlAction::Start(generation) => {
                let Some(queue) = self.control.get() else {
                    let inner = self.lock();
                    (inner.log)(
                        "plugin session-toggle start ignored: control queue is not available",
                    );
                    return;
                };
                if let Err(error) = queue.enqueue(ControlAction::Start(generation)) {
                    let inner = self.lock();
                    (inner.log)(&format!(
                        "plugin session-toggle start ignored: {error}"
                    ));
                }
            }
        }
    }

    fn finish_session_start(&self) {
        loop {
            let next = {
                let mut inner = self.lock();
                if inner.closed {
                    inner.startup_pending = false;
                    inner.deferred_events.clear();
                    None
                } else if let Some(event) = inner.deferred_events.pop_front() {
                    Some(event)
                } else {
                    inner.startup_pending = false;
                    None
                }
            };
            match next {
                Some(event) => self.handle_engine_event_mode(event, true),
                None => break,
            }
        }
    }

    pub fn prepare(&self) {
        let result = self.engine().ensure_stt();
        if let Err(error) = result {
            let inner = self.lock();
            (inner.log)(&format!("stt worker failed to start: {error}"));
        }
    }

    pub fn close(&self) {
        let engine = {
            let mut inner = self.lock();
            inner.closed = true;
            inner.startup_pending = false;
            inner.deferred_events.clear();
            inner.pending_controls.clear();
            self.engine()
        };
        if let Some(queue) = self.control.get() {
            let sender = queue
                .sender
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            drop(sender);
            let is_control_thread =
                std::thread::current().name() == Some("sttpipe-control");
            if !is_control_thread {
                let handle = queue
                    .handle
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                if let Some(handle) = handle {
                    let _ = handle.join();
                }
            }
        }
        engine.close();
    }

    pub fn status(&self) -> Value {
        let inner = self.lock();
        inner.reply(true, None, Map::new())
    }

    pub fn timeline(&self) -> Value {
        let mut payload = self.plugin_timeline();
        if let Some(map) = payload.as_object_mut() {
            map.insert("ok".to_string(), Value::Bool(true));
        }
        payload
    }

    pub fn display(&self) -> Value {
        json!({
            "ok": true,
            "items": Value::Object(self.display.payload()),
        })
    }

    pub fn set_broadcaster(&self, hub: Arc<Broadcaster>) {
        self.lock().hub = Some(hub);
    }

    /// Session generation readable from plugin callbacks without the daemon
    /// lock (formatter/transformer VMs use it to tag outgoing messages).
    pub fn plugin_session_generation(&self) -> u64 {
        let snapshot = self.status.read().unwrap_or_else(|e| e.into_inner());
        snapshot.session_generation
    }

    /// Lock-free status snapshot for plugin callbacks, which may run while
    /// the daemon lock is already held.
    pub fn plugin_status(&self) -> Value {
        let snapshot = self.status.read().unwrap_or_else(|e| e.into_inner());
        let level = ((snapshot.input_level as f64) * 1000.0).round() / 1000.0;
        let mut status = json!({
            "state": snapshot.state,
            "tag": tag_value(&snapshot.tag),
            "input_level": level,
            "display": Value::Object(self.display.payload()),
        });
        if let Some(error) = &snapshot.error {
            status["error"] = Value::String(error.clone());
        }
        status
    }

    /// Timeline snapshot usable from plugin callbacks without the daemon lock.
    pub fn plugin_timeline(&self) -> Value {
        let timeline = self.timeline.lock().unwrap_or_else(|e| e.into_inner());
        timeline.payload()
    }

    pub fn session_toggle(&self) -> Value {
        enum Plan {
            Start,
            Stop,
            Reply,
        }
        let plan = {
            let mut inner = self.lock();
            if inner.closed {
                return inner.reply(false, Some("daemon is closed"), Map::new());
            }
            match inner.state.as_str() {
                IDLE => {
                    inner.prepare_start();
                    Plan::Start
                }
                RECORDING if !inner.stopping => {
                    inner.begin_stopping();
                    Plan::Stop
                }
                _ => Plan::Reply,
            }
        };
        match plan {
            Plan::Start => self.do_start_session(),
            Plan::Stop => self.do_stop_session(),
            Plan::Reply => {
                let inner = self.lock();
                inner.reply(true, None, Map::new())
            }
        }
    }

    fn start_session_if_idle(&self, expected_generation: u64) -> Value {
        let should_start = {
            let mut inner = self.lock();
            if inner.closed {
                return inner.reply(false, Some("daemon is closed"), Map::new());
            }
            if inner.state != IDLE || inner.session_generation != expected_generation {
                (inner.log)("plugin session-toggle start ignored: session changed");
                return inner.reply(true, None, Map::new());
            }
            inner.prepare_start();
            true
        };
        if should_start {
            self.do_start_session()
        } else {
            let inner = self.lock();
            inner.reply(true, None, Map::new())
        }
    }

    fn stop_session_if_recording(&self, expected_generation: u64) -> Value {
        let should_stop = {
            let mut inner = self.lock();
            if inner.closed {
                return inner.reply(false, Some("daemon is closed"), Map::new());
            }
            if inner.state != RECORDING
                || inner.stopping
                || inner.session_generation != expected_generation
            {
                return inner.reply(true, None, Map::new());
            }
            inner.begin_stopping();
            true
        };
        if should_stop {
            self.do_stop_session()
        } else {
            let inner = self.lock();
            inner.reply(true, None, Map::new())
        }
    }

    fn do_start_session(&self) -> Value {
        let result = self.engine().start_session();
        match result {
            Ok(()) => {
                let closed = {
                    let inner = self.lock();
                    inner.closed
                };
                if closed {
                    self.engine().cancel_session();
                    let mut inner = self.lock();
                    inner.startup_pending = false;
                    inner.deferred_events.clear();
                    return inner.reply(false, Some("daemon is closed"), Map::new());
                }
                let sink = {
                    let inner = self.lock();
                    inner.sink.clone()
                };
                if !sink.flush_plugin_events() {
                    let inner = self.lock();
                    (inner.log)("plugin session-start actions timed out");
                }
                let closed = {
                    let inner = self.lock();
                    inner.closed
                };
                if closed {
                    let mut inner = self.lock();
                    inner.startup_pending = false;
                    inner.deferred_events.clear();
                    return inner.reply(false, Some("daemon is closed"), Map::new());
                }
                self.finish_session_start();
                let inner = self.lock();
                if inner.closed {
                    inner.reply(false, Some("daemon is closed"), Map::new())
                } else {
                    inner.reply(true, None, Map::new())
                }
            }
            Err(error) => {
                let inner = self.lock();
                inner.reply(false, Some(&error.message), Map::new())
            }
        }
    }

    fn do_stop_session(&self) -> Value {
        self.engine().stop_session();
        let inner = self.lock();
        inner.reply(true, None, Map::new())
    }

    pub fn tag(&self, name: &str) -> Value {
        let (was_recording, reply) = {
            let mut inner = self.lock();
            if inner.closed {
                return inner.reply(false, Some("daemon is closed"), Map::new());
            }
            if name.is_empty() {
                // Invalid input is a validation error, not a session failure:
                // keep an active recording (and its tag) undisturbed.
                return inner.reply(false, Some("tag must not be empty"), Map::new());
            }
            match inner.tag_inner(name) {
                Ok(reply) => (false, reply),
                Err((message, source)) => {
                    let was = inner.state == RECORDING;
                    let reply = inner.fail_inner(&message, source, true);
                    (was, reply)
                }
            }
        };
        if was_recording {
            self.engine().cancel_session();
        }
        reply
    }

    pub fn command(&self, name: &str, args: Map<String, Value>) -> Value {
        if name == "session-toggle" {
            return self.session_toggle();
        }
        if name == "tag" {
            let tag_name = match args.get("name") {
                Some(Value::String(name)) => name.clone(),
                Some(Value::Null) | None => String::new(),
                Some(other) => other.to_string(),
            };
            return self.tag(&tag_name);
        }
        if name.starts_with("draft.") {
            return self.draft_command(name, &args);
        }
        let mut inner = self.lock();
        if inner.closed {
            return inner.reply(false, Some("daemon is closed"), Map::new());
        }
        inner.dispatch_command(name, args);
        inner.reply(true, None, Map::new())
    }

    fn draft_command(&self, name: &str, args: &Map<String, Value>) -> Value {
        let mut inner = self.lock();
        if inner.closed {
            return inner.reply(false, Some("daemon is closed"), Map::new());
        }
        match inner.apply_draft_command(name, args) {
            Ok(()) => inner.reply(true, None, Map::new()),
            Err(error) => inner.reply(false, Some(&error), Map::new()),
        }
    }

    pub fn apply_actions(&self, actions: Vec<Action>) {
        self.apply_actions_with_session(None, actions);
    }

    /// Applies plugin actions only when they belong to the current session.
    pub fn apply_actions_for_session(&self, session: u64, actions: Vec<Action>) {
        self.apply_actions_with_session(Some(session), actions);
    }

    fn apply_actions_with_session(&self, session: Option<u64>, actions: Vec<Action>) {
        let controls: Vec<ControlAction> = {
            let mut inner = self.lock();
            if inner.closed {
                return;
            }
            if let Some(session) = session {
                if session != inner.session_generation {
                    return;
                }
            }
            if let Err((message, source)) = inner.apply_actions_inner(actions) {
                inner.fail_inner(&message, source, true);
            }
            inner.take_control_actions()
        };
        for control in controls {
            self.dispatch_control_action(control);
        }
    }

    pub fn fatal_plugin_failure(&self, message: String) {
        let (was_recording, _) = {
            let mut inner = self.lock();
            let was = inner.state == RECORDING;
            inner.fail_inner(&message, ErrorSource::Plugin, true);
            (was, ())
        };
        if was_recording {
            self.engine().cancel_session();
        }
    }
}

impl Inner {
    fn publish_status(&self) {
        let mut snapshot = self
            .status_snapshot
            .write()
            .unwrap_or_else(|e| e.into_inner());
        snapshot.state = self.state.clone();
        snapshot.tag = self.tag.clone();
        snapshot.input_level = self.input_level;
        snapshot.session_generation = self.session_generation;
        snapshot.error = self.error.clone();
    }

    fn reply(&self, ok: bool, error: Option<&str>, extra: Map<String, Value>) -> Value {
        let mut reply = Map::new();
        reply.insert("ok".to_string(), Value::Bool(ok));
        reply.insert("state".to_string(), Value::String(self.state.clone()));
        reply.insert("tag".to_string(), tag_value(&self.tag));
        let level = ((self.input_level as f64) * 1000.0).round() / 1000.0;
        reply.insert("input_level".to_string(), json!(level));
        reply.insert("display".to_string(), Value::Object(self.display.payload()));
        if self.config.output_mode.is_draft() {
            let (preview, tentative) = self.draft_preview_parts();
            reply.insert(
                "draft".to_string(),
                json!({
                    "text": self.draft_text(),
                    "preview": preview,
                    "tentative": tentative,
                }),
            );
        }
        if let Some(error) = error {
            reply.insert("error".to_string(), Value::String(error.to_string()));
        } else if let Some(error) = &self.error {
            reply.insert("error".to_string(), Value::String(error.clone()));
        }
        for (key, value) in extra {
            reply.insert(key, value);
        }
        Value::Object(reply)
    }

    fn apply_draft_command(
        &mut self,
        name: &str,
        args: &Map<String, Value>,
    ) -> Result<(), String> {
        let count = match args.get("count") {
            None | Some(Value::Null) => 1usize,
            Some(Value::String(text)) => text.parse::<usize>().unwrap_or(0),
            Some(Value::Number(number)) => number.as_u64().map(|n| n as usize).unwrap_or(0),
            Some(_) => 0,
        };
        if count == 0 {
            return Err("count must be a positive integer".to_string());
        }
        match name {
            "draft.accept" => {
                if self.draft_write_out() {
                    (self.log)("draft accepted");
                }
            }
            "draft.discard" => {
                self.draft_clear_all();
                self.draft_undo.clear();
            }
            "draft.undo" => {
                if let Some(previous) = self.draft_undo.pop() {
                    self.restore_draft_snapshot(previous);
                }
            }
            "draft.delete_word"
            | "draft.delete_sentence"
            | "draft.delete_char"
            | "draft.delete_paragraph"
            | "draft.delete_segment"
            | "draft.delete_all" => {
                let before = self.draft_snapshot();
                let changed = match name {
                    "draft.delete_word" => self.draft_delete_words(count),
                    "draft.delete_sentence" => self.draft_delete_sentences(count),
                    "draft.delete_char" => self.draft_delete_chars(count),
                    "draft.delete_paragraph" => self.draft_delete_paragraphs(count),
                    "draft.delete_segment" => self.draft_delete_segments(count),
                    _ => {
                        self.draft_clear_all();
                        self.draft_snapshot() != before
                    }
                };
                if changed {
                    if self.config.output_mode.is_draft() {
                        if let Some(segment) = self.segment.as_mut() {
                            segment.transformer_touched = true;
                        }
                    }
                    self.draft_undo.push(before);
                    if self.draft_undo.len() > 64 {
                        self.draft_undo.remove(0);
                    }
                }
            }
            other => return Err(format!("unknown draft command: {other}")),
        }
        Ok(())
    }

    fn draft_active_raw(&self) -> Option<String> {
        if !self.config.output_mode.is_draft() || self.state != RECORDING {
            return None;
        }
        self.segment
            .as_ref()
            .map(|segment| segment.output.raw().to_string())
    }

    fn set_draft_active_raw(&mut self, raw: &str) {
        if !self.config.output_mode.is_draft() || self.state != RECORDING {
            return;
        }
        if let Some(segment) = self.segment.as_mut() {
            segment.output.set_raw_for_draft(raw);
        }
    }

    fn draft_snapshot(&self) -> DraftSnapshot {
        DraftSnapshot {
            entries: self.draft.clone(),
            active_raw: self.draft_active_raw().unwrap_or_default(),
        }
    }

    fn restore_draft_snapshot(&mut self, snapshot: DraftSnapshot) {
        self.draft = snapshot.entries;
        self.set_draft_active_raw(&snapshot.active_raw);
    }

    fn draft_format(&self, tag: &Option<Tag>, raw: &str, final_: bool) -> String {
        let tag_name = tag.as_ref().map(|t| t.as_str()).unwrap_or("");
        self.formatter
            .format(tag_name, raw, final_)
            .unwrap_or_else(|| raw.trim().to_string())
    }

    fn draft_text(&self) -> String {
        let mut out = String::new();
        for entry in &self.draft {
            match entry {
                DraftEntry::Text {
                    tag,
                    raw,
                    separator,
                } => {
                    let formatted = self.draft_format(tag, raw, true);
                    if !formatted.is_empty() {
                        out.push_str(&formatted);
                        out.push_str(separator);
                    }
                }
                DraftEntry::Literal { text } => out.push_str(text),
            }
        }
        out
    }

    fn draft_write_out(&mut self) -> bool {
        let mut text = self.draft_text();
        if let Some(raw) = self.draft_active_raw() {
            if !raw.trim().is_empty() {
                let tag = self.segment.as_ref().and_then(|segment| segment.tag.clone());
                let formatted = self.draft_format(&tag, &raw, true);
                if !formatted.is_empty() {
                    if !text.is_empty() && !text.ends_with(|c: char| c.is_whitespace()) {
                        text.push(' ');
                    }
                    text.push_str(&formatted);
                }
            }
        }
        self.set_draft_active_raw("");
        self.draft.clear();
        self.draft_undo.clear();
        if text.is_empty() {
            return false;
        }
        self.sink.output(OutputOp::Append {
            segment: None,
            text,
        });
        true
    }

    fn draft_preview_parts(&self) -> (String, String) {
        if self.state != RECORDING {
            return (String::new(), String::new());
        }
        let Some(segment) = self.segment.as_ref() else {
            return (String::new(), String::new());
        };
        let processed = segment.output.raw().to_string();
        if processed.trim().is_empty() && self.tentative.trim().is_empty() {
            return (String::new(), String::new());
        }
        let committed = self.draft_format(&segment.tag, &processed, false);
        if self.tentative.is_empty() {
            return (committed, String::new());
        }
        let mut combined_raw = processed;
        combined_raw.push_str(&self.tentative);
        let combined = self.draft_format(&segment.tag, &combined_raw, false);
        let suffix = combined
            .strip_prefix(&committed)
            .map(|rest| rest.to_string())
            .unwrap_or_else(|| self.tentative.clone());
        (committed, suffix)
    }

    fn draft_apply_final_revision(&mut self) {
        if self.session_draft_finalized > 0 {
            (self.log)("draft final revision skipped: earlier segments finalized");
            return;
        }
        let Some(final_text) = self.final_text.clone() else {
            return;
        };
        let touched = self
            .segment
            .as_ref()
            .map(|segment| segment.transformer_touched)
            .unwrap_or(false);
        if touched {
            (self.log)("draft final revision kept live text: transformer touched segment");
            return;
        }
        let streamed = self
            .segment
            .as_ref()
            .map(|segment| segment.output.raw().to_string())
            .unwrap_or_default();
        if let Some(segment) = self.segment.as_mut() {
            segment.output.set_raw_for_draft(final_text.trim());
        }
        (self.log)(&format!(
            "draft final pass applied: streamed={streamed:?} final={:?} changed={}",
            final_text.trim(),
            streamed.trim() != final_text.trim()
        ));
    }

    fn strip_last_sentence(raw: &str) -> String {
        let trimmed = raw.trim_end();
        if trimmed.is_empty() {
            return String::new();
        }
        let ends_with_term = matches!(trimmed.as_bytes().last(), Some(b'.' | b'!' | b'?'));
        let search_end = if ends_with_term {
            trimmed.len().saturating_sub(1)
        } else {
            trimmed.len()
        };
        match trimmed[..search_end]
            .char_indices()
            .rev()
            .find(|(_, ch)| matches!(ch, '.' | '!' | '?'))
        {
            Some((index, _)) => trimmed[..=index].to_string(),
            None => String::new(),
        }
    }

    fn draft_delete_chars(&mut self, mut count: usize) -> bool {
        let before = self.draft_snapshot();
        while count > 0 {
            if self.config.output_mode.is_draft() && self.state == RECORDING {
                if let Some(segment) = self.segment.as_mut() {
                    let mut raw = segment.output.raw().to_string();
                    if !raw.is_empty() {
                        raw.pop();
                        segment.output.set_raw_for_draft(&raw);
                        count -= 1;
                        continue;
                    }
                }
            }
            let Some(pos) = self.draft.iter().rposition(|entry| {
                matches!(entry, DraftEntry::Text { .. } | DraftEntry::Literal { .. })
            }) else {
                break;
            };
            let remove = match &mut self.draft[pos] {
                DraftEntry::Text { raw, .. } => {
                    raw.pop();
                    raw.is_empty()
                }
                DraftEntry::Literal { text } => {
                    text.pop();
                    text.is_empty()
                }
            };
            if remove {
                self.draft.remove(pos);
            }
            count -= 1;
        }
        self.draft_snapshot() != before
    }

    fn draft_delete_words(&mut self, count: usize) -> bool {
        let before = self.draft_snapshot();
        for _ in 0..count {
            loop {
                if self.config.output_mode.is_draft() && self.state == RECORDING {
                    if let Some(segment) = self.segment.as_mut() {
                        let original = segment.output.raw().to_string();
                        let trimmed = original.trim_end().to_string();
                        if trimmed.is_empty() {
                            if !original.is_empty() {
                                segment.output.set_raw_for_draft("");
                            }
                        } else {
                            let cut = trimmed
                                .char_indices()
                                .rev()
                                .find(|(_, ch)| ch.is_whitespace())
                                .map(|(index, _)| index)
                                .unwrap_or(0);
                            let remaining = trimmed[..cut].trim_end().to_string();
                            segment.output.set_raw_for_draft(&remaining);
                            break;
                        }
                    }
                }
                let Some(pos) = self.draft.iter().rposition(|entry| {
                    matches!(entry, DraftEntry::Text { .. } | DraftEntry::Literal { .. })
                }) else {
                    break;
                };
                let (remove, done) = match &mut self.draft[pos] {
                    DraftEntry::Text { raw, .. } => {
                        let trimmed = raw.trim_end().to_string();
                        *raw = trimmed;
                        if raw.is_empty() {
                            (true, false)
                        } else {
                            let cut = raw
                                .char_indices()
                                .rev()
                                .find(|(_, ch)| ch.is_whitespace())
                                .map(|(index, _)| index)
                                .unwrap_or(0);
                            let remaining = raw[..cut].trim_end().to_string();
                            *raw = remaining;
                            (raw.is_empty(), true)
                        }
                    }
                    DraftEntry::Literal { text } => {
                        let trimmed = text.trim_end().to_string();
                        *text = trimmed;
                        if text.is_empty() {
                            (true, false)
                        } else {
                            (true, true)
                        }
                    }
                };
                if remove {
                    self.draft.remove(pos);
                }
                if done {
                    break;
                }
            }
        }
        self.draft_snapshot() != before
    }

    fn draft_delete_sentences(&mut self, count: usize) -> bool {
        let before = self.draft_snapshot();
        for _ in 0..count {
            loop {
                if self.config.output_mode.is_draft() && self.state == RECORDING {
                    if let Some(segment) = self.segment.as_mut() {
                        let original = segment.output.raw().to_string();
                        let trimmed = original.trim_end().to_string();
                        if trimmed.is_empty() {
                            if !original.is_empty() {
                                segment.output.set_raw_for_draft("");
                            }
                        } else {
                            let remaining = Self::strip_last_sentence(&trimmed);
                            segment.output.set_raw_for_draft(&remaining);
                            break;
                        }
                    }
                }
                let Some(pos) = self.draft.iter().rposition(|entry| {
                    matches!(entry, DraftEntry::Text { .. } | DraftEntry::Literal { .. })
                }) else {
                    break;
                };
                let (remove, done) = match &mut self.draft[pos] {
                    DraftEntry::Text { raw, .. } => {
                        let trimmed = raw.trim_end().to_string();
                        *raw = trimmed;
                        if raw.is_empty() {
                            (true, false)
                        } else {
                            let remaining = Self::strip_last_sentence(raw);
                            *raw = remaining;
                            (raw.is_empty(), true)
                        }
                    }
                    DraftEntry::Literal { .. } => (true, true),
                };
                if remove {
                    self.draft.remove(pos);
                }
                if done {
                    break;
                }
            }
        }
        self.draft_snapshot() != before
    }

    fn draft_delete_paragraphs(&mut self, count: usize) -> bool {
        let before = self.draft_snapshot();
        for _ in 0..count {
            let mut changed = false;
            if let Some(raw) = self.draft_active_raw() {
                if !raw.is_empty() {
                    self.set_draft_active_raw("");
                    changed = true;
                }
            }
            loop {
                let pop = match self.draft.last() {
                    Some(DraftEntry::Literal { .. }) => true,
                    Some(DraftEntry::Text { separator, .. }) if separator != "\n\n" => true,
                    _ => false,
                };
                if !pop {
                    break;
                }
                self.draft.pop();
                changed = true;
            }
            if !changed {
                if matches!(
                    self.draft.last(),
                    Some(DraftEntry::Text { separator, .. }) if separator == "\n\n"
                ) {
                    self.draft.pop();
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        self.draft_snapshot() != before
    }

    fn draft_delete_segments(&mut self, count: usize) -> bool {
        let before = self.draft_snapshot();
        for _ in 0..count {
            let mut did = false;
            if let Some(raw) = self.draft_active_raw() {
                if !raw.is_empty() {
                    self.set_draft_active_raw("");
                    did = true;
                }
            }
            if !did && self.draft.pop().is_some() {
                did = true;
            }
            if !did {
                break;
            }
        }
        self.draft_snapshot() != before
    }

    fn draft_clear_all(&mut self) {
        self.draft.clear();
        self.set_draft_active_raw("");
    }

    fn emit_event(&mut self, name: &str, at_sample: i64, data: Map<String, Value>) {
        let timeline = {
            let mut timeline = self.timeline.lock().unwrap_or_else(|e| e.into_inner());
            timeline.event(name, at_sample, data.clone());
            timeline.payload()
        };
        let mut event = Event::lifecycle(
            name,
            at_sample,
            self.state.clone(),
            self.tag.clone(),
            data,
            timeline,
        );
        event.session = self.session_generation;
        self.last_event_sample = self.last_event_sample.max(at_sample);
        self.sink.event(event);
    }

    fn dispatch_command(&mut self, name: &str, args: Map<String, Value>) {
        let at = self.sample;
        let data = value_map(vec![
            ("name", json!(name)),
            ("args", Value::Object(args.clone())),
        ]);
        self.emit_event("command", at, data);
        if name.starts_with("draft.") {
            if let Err(error) = self.apply_draft_command(name, &args) {
                (self.log)(&format!("draft command failed: {error}"));
            }
            return;
        }
        if self.config.output_mode.is_draft() && name == "type_marker" {
            let number = args
                .get("number")
                .and_then(|value| match value {
                    Value::Number(number) => number.as_u64(),
                    Value::String(text) => text.parse::<u64>().ok(),
                    _ => None,
                })
                .unwrap_or(0);
            self.draft.push(DraftEntry::Literal {
                text: format!("[M{number}] "),
            });
            return;
        }
        self.sink.output(OutputOp::Command {
            name: name.to_string(),
            args: Value::Object(args),
        });
    }

    fn emit_append(&mut self, segment: Option<u64>, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.config.output_mode.is_draft() && self.state == RECORDING {
            return;
        }
        self.sink.output(OutputOp::Append {
            segment,
            text: text.to_string(),
        });
    }

    fn push_output(&mut self, segment_id: u64, text: &str) {
        if text.is_empty() {
            return;
        }
        if !self.buffering {
            self.emit_append(Some(segment_id), text);
            return;
        }
        match &mut self.pending_output {
            Some((id, buffer)) if *id == segment_id => buffer.push_str(text),
            Some((old_id, buffer)) => {
                let old_id = *old_id;
                let old = std::mem::take(buffer);
                self.emit_append(Some(old_id), &old);
                self.pending_output = Some((segment_id, text.to_string()));
            }
            None => self.pending_output = Some((segment_id, text.to_string())),
        }
    }

    fn flush_pending_output(&mut self) {
        if let Some((id, buffer)) = self.pending_output.take() {
            if !buffer.is_empty() {
                self.emit_append(Some(id), &buffer);
            }
        }
    }

    fn emit_token_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let Some(segment) = self.segment.as_ref() else {
            return;
        };
        let id = segment.id;
        let formatted = self.segment.as_mut().unwrap().output.feed(text);
        if !formatted.is_empty() {
            self.push_output(id, &formatted);
        }
    }

    fn emit_token_text_direct(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let Some(segment) = self.segment.as_ref() else {
            return;
        };
        let id = segment.id;
        let formatted = self.segment.as_mut().unwrap().output.feed(text);
        if !formatted.is_empty() {
            self.emit_append(Some(id), &formatted);
        }
    }

    fn discard_pending_whitespace(&mut self) {
        let stream_output = self.config.output_mode.is_stream();
        let Some(segment) = self.segment.as_mut() else {
            return;
        };
        if stream_output {
            segment.output.discard_pending_whitespace();
        } else if let Some(last) = segment.buffered.last_mut() {
            let trimmed = last.text.trim_end().to_string();
            last.text = trimmed;
        }
    }

    fn record_timeline_token(&self, token: &Token) {
        if let Some(hub) = &self.hub {
            hub.publish_token(token);
        }
        self.timeline
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .token(token.clone());
    }

    fn handle_pipeline_result(
        &mut self,
        tokens: Vec<Token>,
        actions: Vec<Action>,
    ) -> Result<(), (String, ErrorSource)> {
        for token in tokens {
            self.emit_token_text(&token.text);
        }
        if !actions.is_empty() {
            self.flush_pending_output();
            self.apply_actions_inner(actions)?;
        }
        Ok(())
    }

    fn process_token_through_pipeline(&mut self, token: Token) -> Result<(), (String, ErrorSource)> {
        let input_text = token.text.clone();
        let (out, actions) = self.pipeline.feed(token);
        let touched = !actions.is_empty()
            || out.len() != 1
            || out
                .first()
                .map(|token| token.text != input_text)
                .unwrap_or(false);
        if touched {
            if let Some(segment) = self.segment.as_mut() {
                segment.transformer_touched = true;
            }
        }
        self.handle_pipeline_result(out, actions)
    }

    fn apply_actions_inner(&mut self, actions: Vec<Action>) -> Result<(), (String, ErrorSource)> {
        for action in actions {
            self.apply_action_inner(action)?;
        }
        Ok(())
    }

    fn apply_action_inner(&mut self, action: Action) -> Result<(), (String, ErrorSource)> {
        match action {
            Action::Append { text } => {
                if self.state == IDLE {
                    if !text.is_empty() {
                        self.emit_append(None, &text);
                    }
                } else {
                    let open = self
                        .segment
                        .as_ref()
                        .map(|segment| !segment.output.closed())
                        .unwrap_or(false);
                    if !open {
                        (self.log)("plugin append action ignored: no open segment");
                    } else {
                        self.emit_token_text_direct(&text);
                    }
                }
            }
            Action::Remove { count } => {
                self.apply_remove_replace("remove", count, None)?;
            }
            Action::Replace { count, text } => {
                self.apply_remove_replace("replace", count, Some(&text))?;
            }
            Action::Trigger { command, args } => {
                self.apply_trigger(&command, &args)?;
            }
            Action::Command { name, args } => {
                self.dispatch_command(&name, args);
            }
            Action::Event {
                name,
                data,
                at_sample,
            } => {
                if let Some(at) = at_sample {
                    if self.state == IDLE {
                        (self.log)(&format!(
                            "plugin event {:?} ignored: no active session",
                            name
                        ));
                        return Ok(());
                    }
                    if at < self.last_event_sample {
                        (self.log)(&format!(
                            "plugin event {:?} ignored: stale sample {}",
                            name, at
                        ));
                        return Ok(());
                    }
                    self.emit_event(&name, at, data);
                } else {
                    let at = self.sample;
                    self.emit_event(&name, at, data);
                }
            }
            Action::Boundary {
                paragraph_end,
                next_tag,
                after,
            } => {
                if self.state != RECORDING || self.stopping || self.segment.is_none() {
                    (self.log)("plugin boundary action ignored: not recording");
                    return Ok(());
                }
                let at = self.sample;
                let target = match next_tag {
                    Some(name) if !name.is_empty() => Some(Tag::new(name)),
                    Some(_) => {
                        (self.log)("plugin boundary action ignored: empty tag");
                        return Ok(());
                    }
                    None => self.tag.clone(),
                };
                self.boundaries.push_back(Boundary {
                    at_sample: at,
                    next_tag: target,
                    paragraph_end,
                    after,
                });
            }
        }
        Ok(())
    }

    fn apply_remove_replace(
        &mut self,
        kind: &str,
        count: usize,
        text: Option<&str>,
    ) -> Result<(), (String, ErrorSource)> {
        let open = self
            .segment
            .as_ref()
            .map(|segment| !segment.output.closed())
            .unwrap_or(false);
        if !open {
            (self.log)(&format!("plugin {kind} action ignored: no open segment"));
            return Ok(());
        }
        let id = self.segment.as_ref().unwrap().id;
        let result = {
            let segment = self.segment.as_mut().unwrap();
            if kind == "remove" {
                segment.output.remove(count)
            } else {
                segment.output.replace(count, text.unwrap())
            }
        };
        match result {
            Ok((delete, retype)) => {
                if delete > 0 {
                    self.sink.output(OutputOp::Replace {
                        segment: id,
                        count: delete,
                        text: retype,
                    });
                } else if !retype.is_empty() {
                    self.push_output(id, &retype);
                }
            }
            Err(error) => {
                (self.log)(&format!("plugin {kind} action ignored: {error}"));
            }
        }
        Ok(())
    }

    fn apply_trigger(
        &mut self,
        command: &str,
        args: &Map<String, Value>,
    ) -> Result<(), (String, ErrorSource)> {
        match command {
            "tag" => {
                let name = match args.get("name") {
                    Some(Value::String(name)) => name.clone(),
                    Some(Value::Null) | None => String::new(),
                    Some(other) => other.to_string(),
                };
                if name.is_empty() {
                    (self.log)("plugin trigger tag ignored: empty tag");
                    return Ok(());
                }
                self.tag_inner(&name)?;
            }
            "session-toggle" => {
                self.pending_controls.push_back(Control::SessionToggle);
            }
            other => {
                (self.log)(&format!("unknown plugin trigger command: {:?}", other));
            }
        }
        Ok(())
    }

    fn prepare_start(&mut self) {
        self.segment = None;
        self.boundaries.clear();
        self.final_tokens.clear();
        self.committed.clear();
        self.tentative.clear();
        self.final_text = None;
        self.final_timings.clear();
        self.final_revised = false;
        self.stopping = false;
        self.stop_at = None;
        self.sample = 0;
        self.last_level_sample = 0;
        self.input_level = 0.0;
        self.buffering = false;
        self.pending_output = None;
        self.startup_pending = false;
        self.deferred_events.clear();
    }

    fn on_recording(&mut self) {
        self.session_generation = self.session_generation.wrapping_add(1);
        self.last_event_sample = 0;
        self.session_draft_finalized = 0;
        self.startup_pending = true;
        self.deferred_events.clear();
        self.state = RECORDING.to_string();
        self.stopping = false;
        self.stop_at = None;
        self.sample = 0;
        self.last_level_sample = 0;
        self.input_level = 0.0;
        self.boundaries.clear();
        self.final_tokens.clear();
        self.committed.clear();
        self.tentative.clear();
        self.final_text = None;
        self.final_timings.clear();
        self.final_revised = false;
        self.buffering = false;
        self.pending_output = None;
        self.display.clear_all();
        self.error = None;
        let id = self.next_segment_id;
        self.next_segment_id += 1;
        let tag = self.tag.clone();
        self.segment = Some(Segment {
            id,
            tag: tag.clone(),
            start_sample: 0,
            output: SegmentOutput::new(tag.clone(), self.formatter.clone()),
            buffered: Vec::new(),
            transformer_touched: false,
        });
        self.publish_status();
        let data = value_map(vec![("tag", tag_value(&tag))]);
        self.emit_event("session_start", 0, data);
        let data = value_map(vec![("action", json!("start"))]);
        self.emit_event("session_toggle", 0, data);
        (self.log)(&format!("session started tag={}", tag_label(&tag)));
    }

    fn begin_stopping(&mut self) {
        self.stopping = true;
        self.input_level = 0.0;
        let at = self.sample;
        self.publish_status();
        let data = value_map(vec![("action", json!("stop"))]);
        self.emit_event("session_toggle", at, data);
        self.stop_at = Some(at);
        (self.log)("session stop requested");
    }

    fn on_level(&mut self, level: f32, at_sample: i64) {
        if self.state != RECORDING || self.stopping || self.segment.is_none() {
            return;
        }
        let target = level;
        let alpha = if target > self.input_level {
            LEVEL_ATTACK
        } else {
            LEVEL_RELEASE
        };
        self.input_level += alpha * (target - self.input_level);
        if target == 0.0 && self.input_level < 0.02 {
            self.input_level = 0.0;
        }
        self.publish_status();
        let frame_start = self.last_level_sample;
        let frame_end = at_sample.max(frame_start);
        self.last_level_sample = frame_end;
        self.sample = frame_end;
        self.sink.level(target, at_sample);
    }

    fn on_tokens(
        &mut self,
        committed: String,
        tentative: String,
        timings: Vec<(String, i64, i64)>,
        final_text: Option<String>,
        final_timings: Vec<(String, i64, i64)>,
    ) -> Result<(), (String, ErrorSource)> {
        self.tentative = tentative;
        let revised = final_text
            .as_ref()
            .map(|text| {
                !self.committed.is_empty() && !text.starts_with(self.committed.trim())
            })
            .unwrap_or(false);
        self.committed = committed;
        if let Some(text) = final_text {
            if revised {
                self.final_revised = true;
                if self.config.output_mode.is_stream() {
                    let message =
                        "final text revised the typed prefix; leaving already typed text".to_string();
                    (self.log)(&message);
                    let at = self.stop_at.unwrap_or(self.sample);
                    self.error = Some(message.clone());
                    self.publish_status();
                    let data = error_data(&message, ErrorSource::SttFinal);
                    self.emit_event("error", at, data);
                }
            }
            self.final_text = Some(text);
            self.final_timings = final_timings;
        }
        if self.state != RECORDING || timings.is_empty() {
            return Ok(());
        }
        if self.stopping {
            if !(self.final_revised && self.config.output_mode == OutputMode::Segment) {
                self.final_tokens.extend(timings);
            }
            return Ok(());
        }
        for (text, t0, t1) in timings {
            self.process_single_timing(text, t0, t1)?;
        }
        Ok(())
    }

    fn process_single_timing(
        &mut self,
        text: String,
        t0: i64,
        t1: i64,
    ) -> Result<(), (String, ErrorSource)> {
        if self.segment.is_none() {
            return Ok(());
        }
        while let Some(boundary) = self.boundaries.front().cloned() {
            if boundary.at_sample <= t0 {
                self.boundaries.pop_front();
                self.complete_segment(&boundary, false)?;
            } else {
                break;
            }
        }
        let Some(segment) = self.segment.as_ref() else {
            return Ok(());
        };
        let token = Token {
            text,
            segment: segment.id,
            tag: segment.tag.clone(),
            t0_sample: Some(t0),
            t1_sample: Some(t1),
        };
        if self.config.output_mode == OutputMode::Segment {
            self.segment.as_mut().unwrap().buffered.push(token);
            return Ok(());
        }
        self.record_timeline_token(&token);
        self.process_token_through_pipeline(token)
    }

    fn on_idle(&mut self) -> Result<(), (String, ErrorSource)> {
        if self.state != RECORDING {
            return Ok(());
        }
        if !self.stopping {
            self.stopping = true;
            self.stop_at = Some(self.sample);
        }
        let mut final_tokens = std::mem::take(&mut self.final_tokens);
        if self.config.output_mode == OutputMode::Segment && self.final_revised {
            let timings = std::mem::take(&mut self.final_timings);
            if let Some(segment) = self.segment.as_mut() {
                let start = segment.start_sample;
                let segment_id = segment.id;
                let segment_tag = segment.tag.clone();
                let mut replacement = Vec::new();
                for (text, t0, t1) in timings {
                    if start == 0 || t0 >= start {
                        replacement.push(Token {
                            text,
                            segment: segment_id,
                            tag: segment_tag.clone(),
                            t0_sample: Some(t0),
                            t1_sample: Some(t1),
                        });
                    }
                }
                segment.buffered = replacement;
            }
            final_tokens.clear();
        }
        if !final_tokens.is_empty() || self.final_text.is_some() {
            self.discard_pending_whitespace();
        }
        self.buffering = true;
        for (text, t0, t1) in final_tokens {
            self.process_single_timing(text, t0, t1)?;
        }
        if self.config.output_mode.is_draft() && self.final_revised {
            self.draft_apply_final_revision();
        }
        while let Some(boundary) = self.boundaries.pop_front() {
            self.complete_segment(&boundary, false)?;
        }
        if self.segment.is_some() {
            let at = self.stop_at.unwrap_or(self.sample);
            let stop_boundary = Boundary {
                at_sample: at,
                next_tag: None,
                paragraph_end: true,
                after: Vec::new(),
            };
            self.complete_segment(&stop_boundary, true)?;
        }
        self.buffering = false;
        self.pending_output = None;
        if self.config.output_mode.is_draft() && self.draft_write_out() {
            (self.log)("draft written on session stop");
        }
        self.committed.clear();
        self.tentative.clear();
        self.final_text = None;
        self.final_timings.clear();
        self.final_revised = false;
        Ok(())
    }

    fn complete_segment(
        &mut self,
        boundary: &Boundary,
        stop: bool,
    ) -> Result<(), (String, ErrorSource)> {
        if self.segment.is_none() {
            return Ok(());
        }
        let seg_id = self.segment.as_ref().unwrap().id;
        let prev_buffering = self.buffering;
        if !self.config.output_mode.is_stream() && !prev_buffering {
            self.buffering = true;
        }
        let buffered = std::mem::take(&mut self.segment.as_mut().unwrap().buffered);
        for token in buffered {
            self.record_timeline_token(&token);
            self.process_token_through_pipeline(token)?;
        }
        let (flushed, flush_actions) = self.pipeline.flush();
        self.handle_pipeline_result(flushed, flush_actions)?;
        let closing = self.segment.as_mut().unwrap().output.finish();
        let content = self.segment.as_ref().unwrap().output.content();
        let mut pending = if self.buffering {
            self.pending_output
                .take()
                .map(|(_, buffer)| buffer)
                .unwrap_or_default()
        } else {
            String::new()
        };
        pending.push_str(&closing);
        if content {
            pending.push_str(if boundary.paragraph_end { "\n\n" } else { " " });
        }
        if self.config.output_mode.is_draft() {
            let (seg_tag, seg_raw) = {
                let segment = self.segment.as_ref().unwrap();
                (segment.tag.clone(), segment.output.raw().trim().to_string())
            };
            if content && !seg_raw.is_empty() {
                let separator = if boundary.paragraph_end { "\n\n" } else { " " };
                self.draft.push(DraftEntry::Text {
                    tag: seg_tag.clone(),
                    raw: seg_raw.clone(),
                    separator: separator.to_string(),
                });
                self.session_draft_finalized += 1;
            }
            let streamed = self.committed.trim().to_string();
            (self.log)(&format!(
                "draft final pass: segment {seg_id} streamed={streamed:?} final={seg_raw:?} changed={}",
                streamed != seg_raw
            ));
            self.pending_output = None;
        } else if !pending.is_empty() {
            self.emit_append(Some(seg_id), &pending);
        }
        let (seg_tag, seg_text) = {
            let segment = self.segment.as_ref().unwrap();
            (segment.tag.clone(), segment.output.raw().trim().to_string())
        };
        let data = value_map(vec![
            ("segment", json!(seg_id)),
            ("tag", tag_value(&seg_tag)),
            ("text", json!(seg_text)),
            ("paragraph_end", json!(boundary.paragraph_end)),
            ("next_tag", tag_value(&boundary.next_tag)),
        ]);
        self.emit_event("segment_final", boundary.at_sample, data);
        if stop {
            self.segment = None;
            self.boundaries.clear();
            self.final_tokens.clear();
            self.committed.clear();
        self.tentative.clear();
            self.final_text = None;
            self.final_timings.clear();
            self.final_revised = false;
            self.stopping = false;
            self.stop_at = None;
            self.state = IDLE.to_string();
            self.input_level = 0.0;
            self.buffering = false;
            self.pending_output = None;
            self.session_generation = self.session_generation.wrapping_add(1);
            self.last_event_sample = 0;
            self.startup_pending = false;
            self.deferred_events.clear();
            self.display.clear_all();
            self.publish_status();
            let data = value_map(vec![("tag", tag_value(&seg_tag))]);
            self.emit_event("session_stop", boundary.at_sample, data);
            (self.log)(&format!("segment {seg_id} committed; session stopped"));
            if !boundary.after.is_empty() {
                self.apply_actions_inner(boundary.after.clone())?;
            }
            return Ok(());
        }
        let next_tag = boundary.next_tag.clone();
        self.tag = next_tag.clone();
        self.publish_status();
        let new_id = self.next_segment_id;
        self.next_segment_id += 1;
        self.segment = Some(Segment {
            id: new_id,
            tag: next_tag.clone(),
            start_sample: boundary.at_sample,
            output: SegmentOutput::new(next_tag.clone(), self.formatter.clone()),
            buffered: Vec::new(),
            transformer_touched: false,
        });
        self.buffering = prev_buffering;
        self.pending_output = None;
        (self.log)(&format!(
            "segment {seg_id} committed under tag={}; next tag={}",
            tag_label(&seg_tag),
            tag_label(&next_tag)
        ));
        if !boundary.after.is_empty() {
            self.apply_actions_inner(boundary.after.clone())?;
        }
        Ok(())
    }

    fn on_engine_error(&mut self, message: String, source: ErrorSource) {
        if source == ErrorSource::SttFinal && self.state == RECORDING {
            let at = self.stop_at.unwrap_or(self.sample);
            self.error = Some(message.clone());
            self.publish_status();
            let data = error_data(&message, source);
            self.emit_event("error", at, data);
            return;
        }
        if self.state == RECORDING {
            self.fail_inner(&message, source, false);
        } else {
            match source {
                ErrorSource::Capture => (self.log)(&format!("capture error: {message}")),
                ErrorSource::Stt => (self.log)(&format!("stt worker error: {message}")),
                ErrorSource::SttFinal => (self.log)(&format!("stt final error: {message}")),
                ErrorSource::Plugin => (self.log)(&format!("plugin error: {message}")),
            }
            let at = self.sample;
            self.error = Some(message.clone());
            self.publish_status();
            let data = error_data(&message, source);
            self.emit_event("error", at, data);
        }
    }

    fn fail_inner(&mut self, message: &str, source: ErrorSource, log_error: bool) -> Value {
        let segment = self.segment.take();
        if let Some(mut segment) = segment {
            let closing = segment.output.finish();
            if !closing.is_empty() {
                self.emit_append(Some(segment.id), &closing);
            }
        }
        self.pending_output = None;
        self.buffering = false;
        self.boundaries.clear();
        self.final_tokens.clear();
        self.committed.clear();
        self.tentative.clear();
        self.final_text = None;
        self.final_timings.clear();
        self.final_revised = false;
        self.stop_at = None;
        self.stopping = false;
        self.state = IDLE.to_string();
        self.input_level = 0.0;
        self.session_generation = self.session_generation.wrapping_add(1);
        self.last_event_sample = 0;
        self.startup_pending = false;
        self.deferred_events.clear();
        self.display.clear_all();
        self.error = Some(message.to_string());
        self.publish_status();
        if log_error {
            (self.log)(&format!("error: {message}"));
        }
        let at = self.sample;
        let data = error_data(message, source);
        self.emit_event("error", at, data);
        self.reply(false, Some(message), Map::new())
    }

    fn take_control_actions(&mut self) -> Vec<ControlAction> {
        let generation = self.session_generation;
        let action = if self.state == IDLE {
            Some(ControlAction::Start(generation))
        } else if self.state == RECORDING && !self.stopping {
            Some(ControlAction::Stop(generation))
        } else {
            None
        };
        let had_controls = !self.pending_controls.is_empty();
        self.pending_controls.clear();
        match (had_controls, action) {
            (true, Some(action)) => vec![action],
            _ => Vec::new(),
        }
    }

    fn tag_inner(&mut self, name: &str) -> Result<Value, (String, ErrorSource)> {
        if name.is_empty() {
            return Err(("tag must not be empty".to_string(), ErrorSource::Plugin));
        }
        let new_tag = Tag::new(name);
        if self.state != RECORDING {
            if self.tag.as_ref() != Some(&new_tag) {
                self.tag = Some(new_tag);
                self.publish_status();
                let data = value_map(vec![("name", json!(name))]);
                self.emit_event("tag", 0, data);
            }
            return Ok(self.reply(true, None, Map::new()));
        }
        if self.tag.as_ref() == Some(&new_tag) {
            return Ok(self.reply(true, None, Map::new()));
        }
        let at = self.sample;
        let clean_initial = at == 0
            && self.boundaries.is_empty()
            && self
                .segment
                .as_ref()
                .map(|segment| {
                    segment.start_sample == 0
                        && segment.output.raw().is_empty()
                        && segment.buffered.is_empty()
                })
                .unwrap_or(false);
        if self.stopping && !(self.startup_pending && clean_initial) {
            return Ok(self.reply(true, None, Map::new()));
        }
        self.tag = Some(new_tag.clone());
        self.publish_status();
        if clean_initial {
            if let Some(segment) = self.segment.as_mut() {
                segment.tag = Some(new_tag.clone());
                segment.output.set_tag(Some(new_tag));
            }
            let data = value_map(vec![("name", json!(name))]);
            self.emit_event("tag", at, data);
            return Ok(self.reply(true, None, Map::new()));
        }
        let data = value_map(vec![("name", json!(name))]);
        self.emit_event("tag", at, data);
        if self.segment.is_some() {
            self.boundaries.push_back(Boundary {
                at_sample: at,
                next_tag: Some(new_tag),
                paragraph_end: false,
                after: Vec::new(),
            });
        }
        Ok(self.reply(true, None, Map::new()))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::{Action, CoreSink, Event, OutputOp, TransformResult, Transformer};
    use crate::tokens::{SttToken, Token};
    use crate::server::{Broadcaster, Server};
    use std::io;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    use std::time::{Duration, Instant};
    use sttpipe_core::capture::AudioFrame;
    use sttpipe_core::stt::SttCallbacks;
    use serde_json::{json, Map, Value};
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    struct RecordingSink {
        ops: Mutex<Vec<OutputOp>>,
        events: Mutex<Vec<Event>>,
    }

    impl RecordingSink {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                ops: Mutex::new(Vec::new()),
                events: Mutex::new(Vec::new()),
            })
        }
        fn ops(&self) -> Vec<OutputOp> {
            self.ops.lock().unwrap().clone()
        }
        fn events(&self) -> Vec<Event> {
            self.events.lock().unwrap().clone()
        }
        fn rendered(&self) -> String {
            render_ops(&self.ops())
        }
    }

    impl CoreSink for RecordingSink {
        fn output(&self, op: OutputOp) {
            self.ops.lock().unwrap().push(op);
        }
        fn event(&self, event: Event) {
            self.events.lock().unwrap().push(event);
        }
    }

    fn render_ops(ops: &[OutputOp]) -> String {
        let mut buf = String::new();
        for op in ops {
            match op {
                OutputOp::Append { text, .. } => buf.push_str(text),
                OutputOp::Replace { count, text, .. } => {
                    let keep = buf.chars().count().saturating_sub(*count);
                    let kept: String = buf.chars().take(keep).collect();
                    buf = kept;
                    buf.push_str(text);
                }
                OutputOp::Command { .. } => {}
            }
        }
        buf
    }

    struct CaptureCallbacks {
        on_frame: Option<Box<dyn Fn(AudioFrame) + Send>>,
        on_error: Option<Box<dyn Fn(String) + Send>>,
    }

    struct CaptureFlags {
        running: bool,
        cursor: i64,
        start_count: usize,
        stop_count: usize,
        fail_start: Option<String>,
    }

    #[derive(Clone)]
    struct FakeCapture {
        callbacks: Arc<Mutex<CaptureCallbacks>>,
        flags: Arc<Mutex<CaptureFlags>>,
    }

    impl FakeCapture {
        fn new() -> Self {
            Self {
                callbacks: Arc::new(Mutex::new(CaptureCallbacks {
                    on_frame: None,
                    on_error: None,
                })),
                flags: Arc::new(Mutex::new(CaptureFlags {
                    running: false,
                    cursor: 0,
                    start_count: 0,
                    stop_count: 0,
                    fail_start: None,
                })),
            }
        }
        fn emit(&self, samples: usize) {
            let start = {
                let mut flags = self.flags.lock().unwrap();
                let start = flags.cursor;
                flags.cursor += samples as i64;
                start
            };
            let frame = AudioFrame::new(start, vec![0u8; samples * 4]);
            let callbacks = self.callbacks.lock().unwrap();
            if let Some(on_frame) = &callbacks.on_frame {
                on_frame(frame);
            } else {
                panic!("capture has no on_frame");
            }
        }
        fn emit_audio(&self, value: f32, samples: usize) {
            let start = {
                let mut flags = self.flags.lock().unwrap();
                let start = flags.cursor;
                flags.cursor += samples as i64;
                start
            };
            let mut data = Vec::with_capacity(samples * 4);
            for _ in 0..samples {
                data.extend_from_slice(&value.to_le_bytes());
            }
            let frame = AudioFrame::new(start, data);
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
            self.flags.lock().unwrap().running
        }
        fn start_count(&self) -> usize {
            self.flags.lock().unwrap().start_count
        }
        fn set_fail_start(&self, message: &str) {
            self.flags.lock().unwrap().fail_start = Some(message.to_string());
        }
    }

    impl Capture for FakeCapture {
        fn start(
            &mut self,
            on_frame: Box<dyn Fn(AudioFrame) + Send>,
            on_error: Box<dyn Fn(String) + Send>,
        ) -> io::Result<()> {
            if let Some(message) = self.flags.lock().unwrap().fail_start.clone() {
                return Err(io::Error::new(io::ErrorKind::Other, message));
            }
            {
                let mut callbacks = self.callbacks.lock().unwrap();
                callbacks.on_frame = Some(on_frame);
                callbacks.on_error = Some(on_error);
            }
            let mut flags = self.flags.lock().unwrap();
            flags.running = true;
            flags.cursor = 0;
            flags.start_count += 1;
            Ok(())
        }
        fn stop(&mut self) {
            let mut flags = self.flags.lock().unwrap();
            flags.running = false;
            flags.stop_count += 1;
        }
    }

    #[derive(Debug, Clone, PartialEq)]
    enum SttCall {
        Begin(u64, Value),
        Feed(u64, usize),
        End(u64),
        Cancel(u64),
        Close,
    }

    struct FakeSttState {
        callbacks: Option<SttCallbacks>,
        fail_start: Option<String>,
        calls: Vec<SttCall>,
        samples: HashMap<u64, usize>,
        current: Option<u64>,
    }

    #[derive(Clone)]
    struct FakeStt {
        state: Arc<Mutex<FakeSttState>>,
    }

    impl FakeStt {
        fn new() -> Self {
            Self {
                state: Arc::new(Mutex::new(FakeSttState {
                    callbacks: None,
                    fail_start: None,
                    calls: Vec::new(),
                    samples: HashMap::new(),
                    current: None,
                })),
            }
        }
        fn set_fail_start(&self, message: &str) {
            self.state.lock().unwrap().fail_start = Some(message.to_string());
        }
        fn calls(&self) -> Vec<SttCall> {
            self.state.lock().unwrap().calls.clone()
        }
        fn samples(&self) -> HashMap<u64, usize> {
            self.state.lock().unwrap().samples.clone()
        }
        fn current(&self) -> u64 {
            self.state
                .lock()
                .unwrap()
                .current
                .expect("stt has no current segment")
        }
        fn callbacks(&self) -> SttCallbacks {
            self.state
                .lock()
                .unwrap()
                .callbacks
                .clone()
                .expect("stt has no callbacks")
        }
        fn update_for(&self, segment: u64, committed: &str, tokens: Vec<SttToken>) {
            let cb = self.callbacks();
            (cb.on_update)(segment, committed.to_string(), String::new(), tokens);
        }
        fn update(&self, committed: &str) {
            let segment = self.current();
            self.update_for(segment, committed, Vec::new());
        }
        fn update_tokens(&self, committed: &str, tokens: Vec<SttToken>) {
            let segment = self.current();
            self.update_for(segment, committed, tokens);
        }
        fn update_tentative(&self, committed: &str, tentative: &str) {
            let segment = self.current();
            let cb = self.callbacks();
            (cb.on_update)(
                segment,
                committed.to_string(),
                tentative.to_string(),
                Vec::new(),
            );
        }
        fn final_for(&self, segment: u64, text: &str, tokens: Vec<SttToken>) {
            let cb = self.callbacks();
            (cb.on_final)(segment, text.to_string(), tokens);
        }
        fn final_text(&self, text: &str) {
            let segment = self.current();
            self.final_for(segment, text, Vec::new());
        }
        fn final_for_text(&self, segment: u64, text: &str) {
            self.final_for(segment, text, Vec::new());
        }
        fn error(&self, message: &str) {
            let cb = self.callbacks();
            (cb.on_error)(message.to_string());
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
        fn begin(&self, segment: u64, stream: Value) {
            let mut state = self.state.lock().unwrap();
            state.calls.push(SttCall::Begin(segment, stream));
            state.current = Some(segment);
            state.samples.insert(segment, 0);
        }
        fn feed(&self, segment: u64, samples: &[u8]) {
            let mut state = self.state.lock().unwrap();
            state.calls.push(SttCall::Feed(segment, samples.len()));
            *state.samples.entry(segment).or_insert(0) += samples.len() / 4;
        }
        fn end(&self, segment: u64) {
            self.state.lock().unwrap().calls.push(SttCall::End(segment));
        }
        fn cancel(&self, segment: u64) {
            self.state
                .lock()
                .unwrap()
                .calls
                .push(SttCall::Cancel(segment));
        }
        fn close(&mut self) {
            self.state.lock().unwrap().calls.push(SttCall::Close);
        }
    }

    struct Harness {
        daemon: Arc<Daemon>,
        capture: FakeCapture,
        stt: FakeStt,
        factory_stts: Arc<Mutex<Vec<FakeStt>>>,
        sink: Arc<RecordingSink>,
        display: Arc<DisplayStore>,
        logs: Arc<Mutex<Vec<String>>>,
    }

    struct TestMarkdownFormatter;
    impl Formatter for TestMarkdownFormatter {
        fn format(&self, tag: &str, raw: &str, final_: bool) -> Option<String> {
            let body = raw.trim();
            match tag {
                "thought" => {
                    if body.is_empty() {
                        return Some(String::new());
                    }
                    let escaped = body.replace('*', "\\*");
                    Some(if final_ {
                        format!("*{escaped}*")
                    } else {
                        format!("*{escaped}")
                    })
                }
                "comment" => {
                    if body.is_empty() {
                        return Some(String::new());
                    }
                    let mut body = body.to_string();
                    if !final_ {
                        let trailing_dashes = body.chars().rev().take_while(|c| *c == '-').count();
                        if trailing_dashes % 2 == 1 {
                            body.pop();
                        }
                    }
                    let escaped = body.replace("--", "- -");
                    Some(if final_ {
                        format!("<!-- {escaped} -->")
                    } else {
                        format!("<!-- {escaped}")
                    })
                }
                _ => None,
            }
        }
    }

    impl Harness {
        fn start(&self) {
            assert_eq!(self.daemon.session_toggle()["ok"], json!(true));
            assert!(self.capture.is_running());
        }
        fn ops(&self) -> Vec<OutputOp> {
            self.sink.ops()
        }
        fn events(&self) -> Vec<Event> {
            self.sink.events()
        }
        fn rendered(&self) -> String {
            self.sink.rendered()
        }
        fn logs(&self) -> Vec<String> {
            self.logs.lock().unwrap().clone()
        }
        fn log_contains(&self, needle: &str) -> bool {
            self.logs().iter().any(|line| line.contains(needle))
        }
        fn timeline_payload(&self) -> Value {
            self.daemon.plugin_timeline()
        }
        fn finish_open_segment_output(&self) {
            let mut inner = self.daemon.inner.lock().unwrap();
            if let Some(segment) = inner.segment.as_mut() {
                segment.output.finish();
            }
        }
    }

    fn make() -> Harness {
        make_with(OutputMode::Stream, Vec::new(), |_| {})
    }

    fn make_with<F: FnOnce(&mut CoreConfig)>(
        output_mode: OutputMode,
        plugins: Vec<Box<dyn Transformer>>,
        configure: F,
    ) -> Harness {
        make_with_broadcaster(output_mode, plugins, configure, None)
    }

    fn make_with_broadcaster<F: FnOnce(&mut CoreConfig)>(
        output_mode: OutputMode,
        plugins: Vec<Box<dyn Transformer>>,
        configure: F,
        broadcaster: Option<Arc<Broadcaster>>,
    ) -> Harness {
        let mut config = CoreConfig {
            socket_path: PathBuf::from("/tmp/unused-sttpipe.sock"),
            capture_bin: "pw-record".to_string(),
            capture_target: None,
            stt_worker_bin: "sttpipe-worker".to_string(),
            model_path: PathBuf::from("/tmp/model"),
            stt_stream_mode: SttStreamMode::CacheAware,
            stt_att_right: 6,
            stt_feed_ms: 20,
            stt_left_ms: 5600,
            stt_chunk_ms: 1040,
            stt_right_ms: 1040,
            stt_backend: "auto".to_string(),
            stt_perf_log: false,
            output_mode,
        };
        configure(&mut config);
        let logs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let logs_capture = logs.clone();
        let log: LogFn = Arc::new(move |line: &str| {
            logs_capture.lock().unwrap().push(line.to_string());
        });
        let capture = FakeCapture::new();
        let stt = FakeStt::new();
        let factory_stts: Arc<Mutex<Vec<FakeStt>>> = Arc::new(Mutex::new(Vec::new()));
        let factory_capture = factory_stts.clone();
        let stt_factory = Box::new(move || -> Box<dyn SttBackend> {
            let fresh = FakeStt::new();
            factory_capture.lock().unwrap().push(fresh.clone());
            Box::new(fresh)
        });
        let pipeline = TextPipeline::new(plugins, log.clone());
        let sink = RecordingSink::new();
        let core_sink: Arc<dyn CoreSink> = match &broadcaster {
            Some(hub) => Arc::new(crate::server::BroadcastSink::new(
                sink.clone(),
                Arc::clone(hub),
            )),
            None => sink.clone(),
        };
        let formatter: Arc<dyn Formatter> = Arc::new(TestMarkdownFormatter);
        let display = Arc::new(DisplayStore::new());
        let daemon = Daemon::build(
            config,
            display.clone(),
            Box::new(capture.clone()),
            Box::new(stt.clone()),
            stt_factory,
            pipeline,
            formatter,
            core_sink,
            log,
        );
        if let Some(hub) = broadcaster {
            daemon.set_broadcaster(hub);
        }
        Harness {
            daemon,
            capture,
            stt,
            factory_stts,
            sink,
            display,
            logs,
        }
    }

    struct Upper;
    impl Transformer for Upper {
        fn name(&self) -> &str {
            "Upper"
        }
        fn feed(&mut self, token: Token) -> Result<TransformResult, String> {
            Ok(TransformResult {
                tokens: vec![Token {
                    text: token.text.to_uppercase(),
                    ..token
                }],
                actions: Vec::new(),
            })
        }
        fn flush(&mut self) -> Result<TransformResult, String> {
            Ok(TransformResult::default())
        }
    }

    struct Broken {
        calls: Arc<Mutex<u32>>,
    }
    impl Broken {
        fn new() -> (Box<Self>, Arc<Mutex<u32>>) {
            let calls = Arc::new(Mutex::new(0));
            (
                Box::new(Self {
                    calls: calls.clone(),
                }),
                calls,
            )
        }
    }
    impl Transformer for Broken {
        fn name(&self) -> &str {
            "Broken"
        }
        fn feed(&mut self, _token: Token) -> Result<TransformResult, String> {
            *self.calls.lock().unwrap() += 1;
            Err("boom".to_string())
        }
        fn flush(&mut self) -> Result<TransformResult, String> {
            Err("boom".to_string())
        }
    }

    struct EchoThen {
        action: Action,
    }
    impl Transformer for EchoThen {
        fn name(&self) -> &str {
            "EchoThen"
        }
        fn feed(&mut self, token: Token) -> Result<TransformResult, String> {
            Ok(TransformResult {
                tokens: vec![token],
                actions: vec![self.action.clone()],
            })
        }
        fn flush(&mut self) -> Result<TransformResult, String> {
            Ok(TransformResult::default())
        }
    }

    struct ParserPlugin;
    impl Transformer for ParserPlugin {
        fn name(&self) -> &str {
            "Parser"
        }
        fn feed(&mut self, token: Token) -> Result<TransformResult, String> {
            if token.text.trim() == "marker" {
                return Ok(TransformResult {
                    tokens: Vec::new(),
                    actions: vec![Action::Boundary {
                        paragraph_end: false,
                        next_tag: None,
                        after: vec![Action::Command {
                            name: "type_marker".to_string(),
                            args: value_map(vec![("number", json!(1))]),
                        }],
                    }],
                });
            }
            Ok(TransformResult {
                tokens: vec![token],
                actions: Vec::new(),
            })
        }
        fn flush(&mut self) -> Result<TransformResult, String> {
            Ok(TransformResult::default())
        }
    }

    struct ConditionalAction {
        needle: &'static str,
        action: Action,
    }
    impl Transformer for ConditionalAction {
        fn name(&self) -> &str {
            "ConditionalAction"
        }
        fn feed(&mut self, token: Token) -> Result<TransformResult, String> {
            let actions = if token.text.trim() == self.needle {
                vec![self.action.clone()]
            } else {
                Vec::new()
            };
            Ok(TransformResult {
                tokens: vec![token],
                actions,
            })
        }
        fn flush(&mut self) -> Result<TransformResult, String> {
            Ok(TransformResult::default())
        }
    }

    struct WordActionPlugin;
    impl Transformer for WordActionPlugin {
        fn name(&self) -> &str {
            "WordAction"
        }
        fn feed(&mut self, token: Token) -> Result<TransformResult, String> {
            let word = token.text.trim().to_string();
            let action = Action::Append {
                text: if word == "one" {
                    "1".to_string()
                } else {
                    "2".to_string()
                },
            };
            Ok(TransformResult {
                tokens: vec![Token {
                    text: word,
                    ..token
                }],
                actions: vec![action],
            })
        }
        fn flush(&mut self) -> Result<TransformResult, String> {
            Ok(TransformResult::default())
        }
    }

    struct CounterPlugin {
        count: Arc<Mutex<u32>>,
    }
    impl CounterPlugin {
        fn new() -> (Box<Self>, Arc<Mutex<u32>>) {
            let count = Arc::new(Mutex::new(0));
            (
                Box::new(Self {
                    count: count.clone(),
                }),
                count,
            )
        }
    }
    impl Transformer for CounterPlugin {
        fn name(&self) -> &str {
            "Counter"
        }
        fn feed(&mut self, token: Token) -> Result<TransformResult, String> {
            let mut count = self.count.lock().unwrap();
            *count += 1;
            let text = format!("{}{}", token.text.trim(), *count);
            Ok(TransformResult {
                tokens: vec![Token { text, ..token }],
                actions: Vec::new(),
            })
        }
        fn flush(&mut self) -> Result<TransformResult, String> {
            Ok(TransformResult::default())
        }
    }

    #[test]
    fn initial_status() {
        let h = make();
        assert_eq!(
            h.daemon.status(),
            json!({"ok": true, "state": "idle", "tag": null, "input_level": 0.0, "display": {}})
        );
    }

    #[test]
    fn input_level_rises_and_resets_on_stop() {
        let h = make();
        h.start();
        assert_eq!(h.daemon.status()["input_level"], json!(0.0));
        h.capture.emit_audio(0.1, 1280);
        let loud = h.daemon.status()["input_level"].as_f64().unwrap();
        assert!(loud > 0.3 && loud < 0.4, "loud={loud}");
        assert_eq!(h.daemon.session_toggle()["ok"], json!(true));
        assert_eq!(h.daemon.status()["input_level"], json!(0.0));
    }

    #[test]
    fn session_start_opens_stream_and_capture() {
        let h = make();
        h.start();
        assert_eq!(h.daemon.status()["state"], json!("recording"));
        assert_eq!(
            h.stt.calls()[0],
            SttCall::Begin(0, json!({"mode": "cache_aware", "att_right": 6}))
        );
        assert_eq!(h.capture.start_count(), 1);
        let events = h.events();
        let names: Vec<&str> = events.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["session_start", "session_toggle"]);
        assert_eq!(events[0].data, {
            let mut m = Map::new();
            m.insert("tag".to_string(), Value::Null);
            m
        });
        assert_eq!(events[1].data, {
            let mut m = Map::new();
            m.insert("action".to_string(), json!("start"));
            m
        });
    }

    #[test]
    fn buffered_mode_geometry() {
        let h = make_with(OutputMode::Stream, Vec::new(), |config| {
            config.stt_stream_mode = SttStreamMode::Buffered;
        });
        h.start();
        assert_eq!(
            h.stt.calls()[0],
            SttCall::Begin(
                0,
                json!({"mode": "buffered", "left_ms": 5600, "chunk_ms": 1040, "right_ms": 1040})
            )
        );
    }

    #[test]
    fn audio_batched_to_feed_size() {
        let h = make_with(OutputMode::Stream, Vec::new(), |config| {
            config.stt_feed_ms = 160;
        });
        h.start();
        h.capture.emit(1280);
        assert_eq!(h.stt.samples()[&0], 0);
        h.capture.emit(1280);
        assert_eq!(h.stt.samples()[&0], 2560);
        h.capture.emit(1280);
        h.daemon.session_toggle();
        assert_eq!(h.stt.samples()[&0], 3840);
    }

    #[test]
    fn committed_typed_once_final_adds_suffix() {
        let h = make();
        h.start();
        h.capture.emit(16000);
        // SegmentOutput holds trailing whitespace, so committed "hello "
        // types "hello"; the final suffix supplies the held internal space
        // and the stop boundary appends the paragraph separator.
        h.stt.update("hello ");
        assert_eq!(h.rendered(), "hello");
        h.daemon.session_toggle();
        h.stt.final_text("hello world");
        assert_eq!(h.rendered(), "hello world\n\n");
        assert_eq!(h.daemon.status()["state"], json!("idle"));
        assert_eq!(h.daemon.status()["tag"], Value::Null);
        assert_eq!(
            h.ops(),
            vec![
                OutputOp::Append {
                    segment: Some(0),
                    text: "hello".to_string()
                },
                OutputOp::Append {
                    segment: Some(0),
                    text: " world\n\n".to_string()
                },
            ]
        );
    }

    #[test]
    fn stream_output_off_types_at_final() {
        let h = make_with(OutputMode::Segment, Vec::new(), |_| {});
        h.start();
        h.capture.emit(8000);
        h.stt.update("Hello");
        assert_eq!(h.rendered(), "");
        h.daemon.session_toggle();
        h.stt.final_text("Hello.");
        assert_eq!(h.rendered(), "Hello.\n\n");
    }

    #[test]
    fn audio_after_barrier_waits() {
        let h = make();
        h.start();
        h.capture.emit(8000);
        h.stt.update("Hi");
        assert_eq!(h.rendered(), "Hi");
        h.daemon.apply_actions(vec![Action::Boundary {
            paragraph_end: false,
            next_tag: None,
            after: vec![Action::Command {
                name: "type_marker".to_string(),
                args: value_map(vec![("number", json!(1))]),
            }],
        }]);
        assert!(!h.ops().iter().any(|op| matches!(op, OutputOp::Command { .. })));
        h.capture.emit(1280);
        h.stt.update("Hi there");
        assert_eq!(h.rendered(), "Hi there");
        let ops = h.ops();
        let command_index = ops
            .iter()
            .position(|op| matches!(op, OutputOp::Command { name, .. } if name == "type_marker"))
            .expect("after command");
        assert!(ops[command_index + 1..]
            .iter()
            .any(|op| matches!(op, OutputOp::Append { text, .. } if text.contains("there"))));
        assert_eq!(h.stt.samples().len(), 1);
        assert_eq!(h.stt.samples()[&0], 9280);
        assert_eq!(h.daemon.status()["state"], json!("recording"));
    }

    #[test]
    fn tag_switch_types_old_and_new_wrappers() {
        let h = make();
        h.start();
        h.capture.emit(8000);
        h.stt.update("Hello");
        h.daemon.tag("comment");
        h.capture.emit(1280);
        h.stt.update("Hello note");
        assert_eq!(h.rendered(), "Hello <!-- note");
        h.daemon.session_toggle();
        h.stt.final_text("Hello note.");
        assert_eq!(h.rendered(), "Hello <!-- note. -->\n\n");
        assert_eq!(h.daemon.status()["state"], json!("idle"));
        assert_eq!(h.daemon.status()["tag"], json!("comment"));
        let stops: Vec<_> = h
            .events()
            .into_iter()
            .filter(|e| e.name == "session_stop")
            .collect();
        assert_eq!(stops.len(), 1);
        assert_eq!(stops[0].at_sample, 9280);
        assert_eq!(stops[0].state, "idle");
        assert_eq!(stops[0].tag, Some(crate::formatting::Tag::new("comment")));
        assert_eq!(stops[0].data["tag"], json!("comment"));
    }

    #[test]
    fn no_default_tag_is_plain_and_persists_after_stop() {
        let h = make();
        assert_eq!(h.daemon.status()["tag"], Value::Null);
        h.start();
        let start = h
            .events()
            .into_iter()
            .find(|e| e.name == "session_start")
            .unwrap();
        assert_eq!(start.data["tag"], Value::Null);
        h.capture.emit(8000);
        h.stt.update("hello");
        assert_eq!(h.rendered(), "hello");
        h.daemon.tag("thought");
        h.capture.emit(1280);
        h.stt.update("hello aside");
        assert_eq!(h.rendered(), "hello *aside");
        h.daemon.session_toggle();
        h.stt.final_text("hello aside");
        assert_eq!(h.rendered(), "hello *aside*\n\n");
        assert_eq!(h.daemon.status()["state"], json!("idle"));
        assert_eq!(h.daemon.status()["tag"], json!("thought"));
    }

    #[test]
    fn plugin_free_plain_dictation() {
        let h = make();
        h.start();
        h.capture.emit(8000);
        h.stt.update("plain text");
        h.daemon.session_toggle();
        h.stt.final_text("plain text.");
        assert_eq!(h.rendered(), "plain text.\n\n");
        assert_eq!(h.daemon.status()["tag"], Value::Null);
        let payload = h.timeline_payload();
        assert_eq!(payload["tokens"][0]["tag"], Value::Null);
        let start = payload["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|event| event["name"] == "session_start")
            .unwrap();
        assert_eq!(start["data"]["tag"], Value::Null);
    }

    #[test]
    fn boundary_after_action_runs_after_text_then_continues() {
        let h = make();
        h.start();
        h.capture.emit(8000);
        h.stt.update("Hello");
        h.daemon.apply_actions(vec![Action::Boundary {
            paragraph_end: false,
            next_tag: None,
            after: vec![Action::Command {
                name: "type_marker".to_string(),
                args: value_map(vec![("number", json!(1))]),
            }],
        }]);
        h.capture.emit(1280);
        h.stt.update("Hello Next");
        assert_eq!(h.daemon.status()["state"], json!("recording"));
        let ops = h.ops();
        let command_index = ops
            .iter()
            .position(|op| matches!(op, OutputOp::Command { name, .. } if name == "type_marker"))
            .expect("after command");
        assert!(ops[command_index + 1..]
            .iter()
            .any(|op| matches!(op, OutputOp::Append { text, .. } if text.contains("Next"))));
        assert_eq!(h.rendered(), "Hello Next");
    }

    #[test]
    fn end_paragraph_boundary_breaks_and_resumes_prose_at_sample() {
        let h = make();
        h.daemon.tag("thought");
        h.start();
        h.capture.emit(8000);
        h.stt.update("one");
        assert_eq!(h.rendered(), "*one");
        // This is the action the bundled dictation plugin returns for the
        // `end-paragraph` command.
        h.daemon.apply_actions(vec![Action::Boundary {
            paragraph_end: true,
            next_tag: Some("prose".to_string()),
            after: Vec::new(),
        }]);
        h.capture.emit(1280);
        h.stt.update("one two");
        h.daemon.session_toggle();
        h.stt.final_text("one two");
        assert_eq!(h.rendered(), "*one*\n\ntwo\n\n");
        let finals: Vec<_> = h
            .events()
            .into_iter()
            .filter(|event| event.name == "segment_final")
            .collect();
        assert_eq!(finals[0].at_sample, 8000);
        assert_eq!(finals[0].data["paragraph_end"], json!(true));
        assert_eq!(finals[0].data["next_tag"], json!("prose"));
        assert_eq!(finals[0].data["tag"], json!("thought"));
        assert!(h.log_contains("segment 0 committed under tag=thought; next tag=prose"));
    }

    #[test]
    fn boundary_after_append_applies_to_next_segment() {
        let h = make();
        h.start();
        h.capture.emit(8000);
        h.stt.update("Hello");
        h.daemon.apply_actions(vec![Action::Boundary {
            paragraph_end: false,
            next_tag: Some("prose".to_string()),
            after: vec![Action::Append {
                text: "[after]".to_string(),
            }],
        }]);
        h.capture.emit(1280);
        h.stt.update("Hello world");
        assert_eq!(h.rendered(), "Hello [after] world");
        assert!(!h.log_contains("append action ignored"));
    }

    #[test]
    fn boundary_then_tag_queues_both_boundaries() {
        let h = make();
        h.start();
        h.capture.emit(8000);
        h.stt.update("one");
        h.daemon.apply_actions(vec![Action::Boundary {
            paragraph_end: false,
            next_tag: None,
            after: Vec::new(),
        }]);
        h.daemon.tag("comment");
        h.capture.emit(1280);
        h.stt.update("one two");
        assert_eq!(h.daemon.status()["tag"], json!("comment"));
        h.daemon.session_toggle();
        h.stt.final_text("one two");
        assert_eq!(h.rendered(), "one <!-- two -->\n\n");
    }

    #[test]
    fn command_dispatches_to_plugins_and_emits_event() {
        let h = make();
        h.start();
        let reply = h.daemon.command("marker", value_map(vec![("k", json!("v"))]));
        assert_eq!(reply["ok"], json!(true));
        assert_eq!(
            h.ops().last(),
            Some(&OutputOp::Command {
                name: "marker".to_string(),
                args: json!({"k": "v"})
            })
        );
        let event = h
            .events()
            .into_iter()
            .find(|e| e.name == "command")
            .unwrap();
        assert_eq!(event.data["name"], json!("marker"));
        assert_eq!(event.data["args"], json!({"k": "v"}));
    }

    #[test]
    fn tag_while_idle_sets_tag() {
        let h = make();
        h.daemon.tag("comment");
        assert_eq!(h.daemon.status()["tag"], json!("comment"));
        let tag_events = |h: &Harness| -> usize {
            h.events().iter().filter(|e| e.name == "tag").count()
        };
        assert_eq!(tag_events(&h), 1);
        h.daemon.tag("comment");
        assert_eq!(tag_events(&h), 1);
    }

    #[test]
    fn commands_ignored_while_stopping() {
        let h = make();
        h.start();
        h.daemon.session_toggle();
        assert_eq!(h.daemon.tag("comment")["ok"], json!(true));
        h.stt.final_text("bye");
        assert_eq!(h.rendered(), "bye\n\n");
        assert_eq!(
            h.daemon.status(),
            json!({"ok": true, "state": "idle", "tag": null, "input_level": 0.0, "display": {}})
        );
        assert_eq!(h.stt.calls().last(), Some(&SttCall::End(0)));
    }

    #[test]
    fn final_revision_closes_wrapper_without_repair() {
        let h = make();
        h.start();
        h.daemon.tag("comment");
        h.stt.final_text("");
        h.capture.emit(8000);
        h.stt.update("helo");
        h.daemon.session_toggle();
        h.stt.final_text("Hello.");
        assert_eq!(h.rendered(), "<!-- helo -->\n\n");
        let errors: Vec<_> = h
            .events()
            .into_iter()
            .filter(|e| e.name == "error")
            .collect();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].data["source"], json!("stt-final"));
        assert!(h.log_contains("final text revised the typed prefix"));
        assert_eq!(h.daemon.status()["state"], json!("idle"));
    }

    #[test]
    fn final_may_drop_committed_trailing_space() {
        let h = make();
        h.start();
        h.capture.emit(8000);
        h.stt.update("Hello ");
        assert_eq!(h.rendered(), "Hello");
        h.daemon.session_toggle();
        h.stt.final_text("Hello.");
        assert_eq!(h.rendered(), "Hello.\n\n");
        assert!(!h.events().iter().any(|e| e.name == "error"));
    }

    #[test]
    fn final_suffix_supplies_internal_space() {
        let h = make();
        h.start();
        h.capture.emit(8000);
        h.stt.update("Hello ");
        h.daemon.session_toggle();
        h.stt.final_text("Hello world");
        assert_eq!(h.rendered(), "Hello world\n\n");
    }

    #[test]
    fn stale_final_ignored() {
        let h = make();
        h.start();
        h.capture.emit(8000);
        h.stt.final_for_text(99, "old");
        assert_eq!(h.rendered(), "");
        assert_eq!(h.daemon.status()["state"], json!("recording"));
    }

    #[test]
    fn worker_error_fails_session_and_keeps_typed_text() {
        let h = make();
        h.start();
        h.capture.emit(8000);
        h.stt.update("Hi");
        h.stt.error("worker died");
        assert_eq!(h.rendered(), "Hi");
        assert_eq!(h.daemon.status()["state"], json!("idle"));
        assert!(!h.capture.is_running());
        let errors: Vec<_> = h
            .events()
            .into_iter()
            .filter(|e| e.name == "error")
            .collect();
        assert_eq!(errors.last().unwrap().data["source"], json!("stt"));
        assert_eq!(errors.last().unwrap().data["message"], json!("worker died"));
    }

    #[test]
    fn capture_error_fails_session() {
        let h = make();
        h.start();
        h.capture.error("no mic");
        assert_eq!(h.daemon.status()["state"], json!("idle"));
        let errors: Vec<_> = h
            .events()
            .into_iter()
            .filter(|e| e.name == "error")
            .collect();
        assert_eq!(errors.last().unwrap().data["source"], json!("capture"));
        assert_eq!(errors.last().unwrap().data["message"], json!("no mic"));
    }

    #[test]
    fn status_error_holds_after_failure_and_clears_on_next_recording() {
        let h = make();
        h.start();
        h.capture.error("no mic");
        let status = h.daemon.status();
        assert_eq!(status["state"], json!("idle"));
        assert_eq!(status["error"], json!("no mic"));
        // The error remains visible across idle status polls.
        assert_eq!(h.daemon.status()["error"], json!("no mic"));
        assert_eq!(h.daemon.plugin_status()["error"], json!("no mic"));
        // Starting the next recording clears the held error.
        h.start();
        let recording = h.daemon.status();
        assert_eq!(recording["state"], json!("recording"));
        assert!(recording.get("error").is_none());
        assert!(h.daemon.plugin_status().get("error").is_none());
    }

    #[test]
    fn status_error_holds_after_failed_start() {
        let h = make();
        h.capture.set_fail_start("no mic");
        let reply = h.daemon.session_toggle();
        assert_eq!(reply["ok"], json!(false));
        assert_eq!(reply["error"], json!("no mic"));
        assert_eq!(h.daemon.status()["state"], json!("idle"));
        assert_eq!(h.daemon.status()["error"], json!("no mic"));
        assert_eq!(h.daemon.status()["error"], json!("no mic"));
        assert_eq!(h.daemon.plugin_status()["error"], json!("no mic"));
    }

    #[test]
    fn typing_failure_reports_error() {
        let h = make();
        h.start();
        h.capture.emit(8000);
        h.stt.update("Hi");
        h.daemon.fatal_plugin_failure("wtype failed".to_string());
        assert_eq!(h.daemon.status()["state"], json!("idle"));
        assert_eq!(h.daemon.status()["tag"], Value::Null);
        assert!(!h.capture.is_running());
        let errors: Vec<_> = h
            .events()
            .into_iter()
            .filter(|e| e.name == "error")
            .collect();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].data["source"], json!("plugin"));
        assert_eq!(errors[0].data["message"], json!("wtype failed"));
        assert!(h.log_contains("error: wtype failed"));
    }

    #[test]
    fn dead_worker_restarted_on_next_session() {
        let h = make();
        h.daemon.prepare();
        h.stt.error("worker exited");
        assert_eq!(h.daemon.status()["state"], json!("idle"));
        assert_eq!(h.daemon.status()["error"], json!("worker exited"));
        assert_eq!(h.daemon.session_toggle()["ok"], json!(true));
        assert!(h.daemon.status().get("error").is_none());
        let factory_stts = h.factory_stts.lock().unwrap().clone();
        assert_eq!(factory_stts.len(), 1);
        let fresh = &factory_stts[0];
        assert_eq!(
            fresh.calls()[0],
            SttCall::Begin(0, json!({"mode": "cache_aware", "att_right": 6}))
        );
        assert!(h.capture.is_running());
        assert!(h.log_contains("restarting stt worker after: worker exited"));
    }

    #[test]
    fn worker_start_failure_blocks_session() {
        let h = make();
        h.stt.set_fail_start("no worker");
        let reply = h.daemon.session_toggle();
        assert_eq!(reply["ok"], json!(false));
        assert_eq!(reply["error"], json!("no worker"));
        assert_eq!(h.daemon.status()["state"], json!("idle"));
        assert!(!h.capture.is_running());
        assert!(h.log_contains("error: no worker"));
        let errors: Vec<_> = h
            .events()
            .into_iter()
            .filter(|e| e.name == "error")
            .collect();
        assert_eq!(errors.last().unwrap().data["source"], json!("stt"));
        assert_eq!(errors.last().unwrap().data["message"], json!("no worker"));
        // Server still answers status.
        assert_eq!(h.daemon.status()["ok"], json!(true));
        let reply2 = h.daemon.session_toggle();
        assert_eq!(reply2["ok"], json!(true));
        assert!(h.log_contains("restarting stt worker after: no worker"));
        assert_eq!(h.factory_stts.lock().unwrap().len(), 1);
        assert!(h.capture.is_running());
    }

    #[test]
    fn opaque_tags_are_accepted_and_empty_tag_is_error() {
        let h = make();
        let reply = h.daemon.tag("nope");
        assert_eq!(reply["ok"], json!(true));
        assert_eq!(h.daemon.status()["tag"], json!("nope"));
        let empty = h.daemon.tag("");
        assert_eq!(empty["ok"], json!(false));
        assert_eq!(empty["error"], json!("tag must not be empty"));
        assert_eq!(h.daemon.status()["tag"], json!("nope"));
        assert!(!h.events().iter().any(|event| event.name == "error"));
    }

    #[test]
    fn empty_tag_while_recording_is_rejected_without_aborting_session() {
        let h = make();
        h.start();
        h.capture.emit(8000);
        h.stt.update("hello");
        let reply = h.daemon.tag("");
        assert_eq!(reply["ok"], json!(false));
        assert_eq!(reply["error"], json!("tag must not be empty"));
        assert_eq!(reply["state"], json!("recording"));
        assert_eq!(h.daemon.status()["state"], json!("recording"));
        assert!(h.capture.is_running());
        assert!(!h.events().iter().any(|event| event.name == "error"));
        h.daemon.session_toggle();
        h.stt.final_text("hello");
        assert_eq!(h.daemon.status()["state"], json!("idle"));
        assert_eq!(h.rendered(), "hello\n\n");
    }

    #[test]
    fn text_plugin_rewrites_live() {
        let h = make_with(OutputMode::Stream, vec![Box::new(Upper)], |_| {});
        h.start();
        h.capture.emit(16000);
        h.stt.update("Hello world");
        assert_eq!(h.rendered(), "HELLO WORLD");
        h.daemon.session_toggle();
        h.stt.final_text("Hello world.");
        assert_eq!(h.rendered(), "HELLO WORLD.\n\n");
    }

    #[test]
    fn stream_output_off_runs_plugins_on_final() {
        let h = make_with(OutputMode::Segment, vec![Box::new(Upper)], |_| {});
        h.start();
        h.capture.emit(16000);
        h.stt.update("hello");
        assert_eq!(h.rendered(), "");
        h.daemon.session_toggle();
        h.stt.final_text("hello.");
        assert_eq!(h.rendered(), "HELLO.\n\n");
        assert!(!h.events().iter().any(|e| e.name == "error"));
    }

    #[test]
    fn failing_plugin_bypassed() {
        let (broken, _calls) = Broken::new();
        let h = make_with(OutputMode::Stream, vec![broken], |_| {});
        h.start();
        h.capture.emit(16000);
        h.stt.update("Hello");
        assert_eq!(h.rendered(), "Hello");
        assert!(h.log_contains("text plugin Broken disabled: boom"));
    }

    #[test]
    fn append_action_types_after_token() {
        let h = make_with(
            OutputMode::Stream,
            vec![Box::new(EchoThen {
                action: Action::Append {
                    text: "!".to_string(),
                },
            })],
            |_| {},
        );
        h.start();
        h.capture.emit(16000);
        h.stt.update("Hi");
        assert_eq!(h.rendered(), "Hi!");
    }

    #[test]
    fn remove_action_backspaces() {
        let h = make_with(
            OutputMode::Stream,
            vec![Box::new(EchoThen {
                action: Action::Remove { count: 2 },
            })],
            |_| {},
        );
        h.start();
        h.capture.emit(16000);
        h.stt.update("Hi");
        assert_eq!(
            h.ops().last(),
            Some(&OutputOp::Replace {
                segment: 0,
                count: 2,
                text: String::new()
            })
        );
        assert_eq!(h.rendered(), "");
    }

    #[test]
    fn replace_action_deletes_then_inserts() {
        let h = make_with(
            OutputMode::Stream,
            vec![Box::new(EchoThen {
                action: Action::Replace {
                    count: 2,
                    text: "yo".to_string(),
                },
            })],
            |_| {},
        );
        h.start();
        h.capture.emit(16000);
        h.stt.update("Hi");
        assert_eq!(
            h.ops().last(),
            Some(&OutputOp::Replace {
                segment: 0,
                count: 2,
                text: "yo".to_string()
            })
        );
        assert_eq!(h.rendered(), "yo");
    }

    #[test]
    fn remove_beyond_open_segment_ignored() {
        let h = make_with(
            OutputMode::Stream,
            vec![Box::new(EchoThen {
                action: Action::Remove { count: 99 },
            })],
            |_| {},
        );
        h.start();
        h.capture.emit(16000);
        h.stt.update("Hi");
        assert_eq!(h.daemon.status()["state"], json!("recording"));
        assert!(!h.events().iter().any(|e| e.name == "error"));
        assert!(h.ops().iter().all(|op| !matches!(op, OutputOp::Replace { .. })));
        assert!(h.log_contains("plugin remove action ignored"));
    }

    #[test]
    fn trigger_action_runs_command() {
        let h = make_with(OutputMode::Stream, vec![Box::new(ParserPlugin)], |_| {});
        h.start();
        h.capture.emit(8000);
        h.stt.update("marker ");
        assert_eq!(h.daemon.status()["state"], json!("recording"));
        h.capture.emit(1280);
        h.stt.update("marker next");
        assert_eq!(h.daemon.status()["state"], json!("recording"));
        let ops = h.ops();
        assert!(ops.iter().any(|op| matches!(
            op,
            OutputOp::Command { name, args }
                if name == "type_marker" && *args == json!({"number": 1})
        )));
    }

    #[test]
    fn command_action_dispatches_op() {
        let h = make_with(
            OutputMode::Stream,
            vec![Box::new(EchoThen {
                action: Action::Command {
                    name: "jumplist".to_string(),
                    args: Map::new(),
                },
            })],
            |_| {},
        );
        h.start();
        h.capture.emit(16000);
        h.stt.update("Hi");
        assert_eq!(
            h.ops().last(),
            Some(&OutputOp::Command {
                name: "jumplist".to_string(),
                args: json!({})
            })
        );
        assert!(h
            .events()
            .iter()
            .any(|event| event.name == "command" && event.data["name"] == json!("jumplist")));
    }

    #[test]
    fn append_action_while_idle() {
        let h = make();
        h.daemon.apply_actions(vec![Action::Append {
            text: "hello".to_string(),
        }]);
        assert_eq!(h.rendered(), "hello");
        assert_eq!(
            h.ops().last(),
            Some(&OutputOp::Append {
                segment: None,
                text: "hello".to_string()
            })
        );
    }

    #[test]
    fn final_append_before_finish_separator() {
        let h = make_with(
            OutputMode::Segment,
            vec![Box::new(EchoThen {
                action: Action::Append {
                    text: "!".to_string(),
                },
            })],
            |_| {},
        );
        h.start();
        h.capture.emit(16000);
        h.stt.update("Hi");
        h.daemon.session_toggle();
        h.stt.final_text("Hi");
        assert_eq!(h.rendered(), "Hi!\n\n");
        assert_eq!(
            h.ops().last(),
            Some(&OutputOp::Append {
                segment: Some(0),
                text: "\n\n".to_string()
            })
        );
    }

    #[test]
    fn final_result_tokens_before_actions() {
        let h = make_with(OutputMode::Segment, vec![Box::new(WordActionPlugin)], |_| {});
        h.start();
        h.capture.emit(16000);
        h.stt.update("one two");
        h.daemon.session_toggle();
        h.stt.final_text("one two");
        assert_eq!(h.rendered(), "one1two2\n\n");
    }

    #[test]
    fn unknown_action_trigger_logged() {
        let h = make();
        h.daemon.apply_actions(vec![Action::Trigger {
            command: "nope".to_string(),
            args: Map::new(),
        }]);
        let mut args = Map::new();
        args.insert("name".to_string(), json!("typo"));
        h.daemon.apply_actions(vec![Action::Trigger {
            command: "tag".to_string(),
            args,
        }]);
        assert_eq!(h.daemon.status()["state"], json!("idle"));
        assert_eq!(h.daemon.status()["tag"], json!("typo"));
        assert!(h.ops().is_empty());
        assert!(h.log_contains("unknown plugin trigger command: \"nope\""));
        let mut empty = Map::new();
        empty.insert("name".to_string(), json!(""));
        h.daemon.apply_actions(vec![Action::Trigger {
            command: "tag".to_string(),
            args: empty,
        }]);
        assert!(h.log_contains("plugin trigger tag ignored: empty tag"));
    }

    #[test]
    fn actions_on_idle_or_closed_logged() {
        let h = make();
        h.daemon.apply_actions(vec![Action::Remove { count: 1 }]);
        h.daemon.apply_actions(vec![Action::Replace {
            count: 1,
            text: "x".to_string(),
        }]);
        assert_eq!(h.daemon.status()["state"], json!("idle"));
        assert!(h.ops().is_empty());
        h.start();
        h.finish_open_segment_output();
        h.daemon.apply_actions(vec![Action::Append {
            text: "x".to_string(),
        }]);
        h.daemon.apply_actions(vec![Action::Remove { count: 1 }]);
        assert!(h.ops().is_empty());
        assert_eq!(h.daemon.status()["state"], json!("recording"));
        let ignored = h
            .logs()
            .iter()
            .filter(|line| line.contains("ignored"))
            .count();
        assert_eq!(ignored, 4);
    }

    #[test]
    fn timeline_records_tokens_and_events() {
        let h = make();
        h.start();
        h.capture.emit(8000);
        h.stt.update_tokens(
            "hello",
            vec![SttToken {
                text: "Hello".to_string(),
                t0_ms: Some(0),
                t1_ms: Some(500),
            }],
        );
        h.daemon.tag("thought");
        let payload = h.timeline_payload();
        let events = payload["events"].as_array().unwrap();
        assert!(events
            .iter()
            .any(|e| e["name"] == "session_start" && e["at_sample"] == 0));
        let tag_event = events.iter().find(|e| e["name"] == "tag").unwrap();
        assert_eq!(tag_event["at_sample"], json!(8000));
        assert_eq!(tag_event["data"], json!({"name": "thought"}));
        let token = payload["tokens"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["text"].as_str().unwrap().trim() == "hello")
            .unwrap();
        assert_eq!(token["t0_sample"], json!(0));
        assert_eq!(token["t1_sample"], json!(8000));
    }

    #[test]
    fn segment_final_at_boundary_no_stop_on_tag_switch() {
        let h = make();
        h.start();
        h.capture.emit(8000);
        h.stt.update("one");
        h.daemon.tag("comment");
        h.capture.emit(1280);
        h.stt.update("one two");
        let payload = h.timeline_payload();
        let events = payload["events"].as_array().unwrap();
        let finals: Vec<_> = events
            .iter()
            .filter(|e| e["name"] == "segment_final")
            .collect();
        assert_eq!(
            finals,
            vec![&json!({
                "name": "segment_final",
                "at_sample": 8000,
                "at_ms": 500.0,
                "data": {
                    "segment": 0,
                    "tag": null,
                    "text": "one",
                    "paragraph_end": false,
                    "next_tag": "comment",
                }
            })]
        );
        assert!(!events.iter().any(|e| e["name"] == "session_stop"));
    }

    #[test]
    fn timeline_records_original_tokens_before_plugins() {
        let h = make_with(OutputMode::Stream, vec![Box::new(Upper)], |_| {});
        h.start();
        h.capture.emit(8000);
        h.stt.update("Hello world");
        assert_eq!(h.rendered(), "HELLO WORLD");
        let payload = h.timeline_payload();
        let texts: Vec<String> = payload["tokens"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["text"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(texts, vec!["Hello ", "world"]);
    }

    #[test]
    fn fatal_plugin_failure_stops_session_and_emits_error() {
        let h = make();
        h.daemon.tag("thought");
        h.start();
        h.capture.emit(8000);
        h.stt.update("hello");
        assert_eq!(h.rendered(), "*hello");
        h.daemon.fatal_plugin_failure("wtype failed".to_string());
        assert!(!h.capture.is_running());
        assert_eq!(h.daemon.status()["state"], json!("idle"));
        assert_eq!(h.daemon.status()["tag"], json!("thought"));
        assert_eq!(h.rendered(), "*hello*");
        assert_eq!(
            h.ops().last(),
            Some(&OutputOp::Append {
                segment: Some(0),
                text: "*".to_string()
            })
        );
        let errors: Vec<_> = h
            .events()
            .into_iter()
            .filter(|e| e.name == "error")
            .collect();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].data["message"], json!("wtype failed"));
        assert_eq!(errors[0].data["source"], json!("plugin"));
        assert_eq!(h.daemon.status()["ok"], json!(true));
        assert_eq!(h.daemon.session_toggle()["ok"], json!(true));
        assert_eq!(h.daemon.status()["state"], json!("recording"));
        assert!(h.capture.is_running());
    }

    #[test]
    fn final_remove_and_replace_apply() {
        for live in [true, false] {
            for (action, expected) in [
                (Action::Remove { count: 1 }, "Hello las\n\n"),
                (
                    Action::Replace {
                        count: 1,
                        text: "X".to_string(),
                    },
                    "Hello lasX\n\n",
                ),
            ] {
                let h = make_with(
                    if live {
                        OutputMode::Stream
                    } else {
                        OutputMode::Segment
                    },
                    vec![Box::new(ConditionalAction {
                        needle: "last",
                        action,
                    })],
                    |_| {},
                );
                h.start();
                h.capture.emit(16000);
                if live {
                    h.stt.update("Hello");
                } else {
                    h.stt.update("Hello last");
                }
                h.daemon.session_toggle();
                h.stt.final_text("Hello last");
                assert_eq!(h.rendered(), expected);
            }
        }
    }

    #[test]
    fn failed_text_plugin_stays_disabled_next_session() {
        let (broken, calls) = Broken::new();
        let h = make_with(OutputMode::Stream, vec![broken], |_| {});
        h.start();
        h.capture.emit(16000);
        h.stt.update("Hello");
        assert_eq!(h.rendered(), "Hello");
        assert_eq!(*calls.lock().unwrap(), 1);
        h.daemon.session_toggle();
        h.stt.final_text("Hello");
        assert_eq!(h.daemon.status()["state"], json!("idle"));
        h.start();
        h.capture.emit(16000);
        h.stt.update("Bye");
        assert_eq!(h.rendered(), "Hello\n\nBye");
        assert_eq!(*calls.lock().unwrap(), 1);
    }

    #[test]
    fn plugin_state_persists_across_sessions() {
        let (plugin, count) = CounterPlugin::new();
        let h = make_with(OutputMode::Stream, vec![plugin], |_| {});
        h.start();
        h.capture.emit(16000);
        h.stt.update("a");
        h.daemon.session_toggle();
        h.stt.final_text("a");
        assert_eq!(h.daemon.status()["state"], json!("idle"));
        h.start();
        h.capture.emit(16000);
        h.stt.update("b");
        assert_eq!(h.rendered(), "a1\n\nb2");
        assert_eq!(*count.lock().unwrap(), 2);
    }

    #[test]
    fn plugin_emitted_event_uses_explicit_sample_when_given() {
        let h = make();
        h.start();
        h.capture.emit(8000);
        h.daemon.apply_actions(vec![Action::Event {
            name: "custom_event".to_string(),
            data: value_map(vec![("duration_ms", json!(420))]),
            at_sample: Some(4000),
        }]);
        let events: Vec<Event> = h
            .events()
            .into_iter()
            .filter(|event| event.name == "custom_event")
            .collect();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].at_sample, 4000);
        assert_eq!(events[0].data["duration_ms"], json!(420));
    }

    #[test]
    fn prepare_after_close_does_not_respawn_worker() {
        let h = make();
        h.daemon.close();
        h.daemon.prepare();
        assert_eq!(h.factory_stts.lock().unwrap().len(), 0);
        assert!(h.log_contains("stt worker failed to start: engine is closed"));
    }

    #[test]
    fn plugin_status_and_timeline_are_available_without_daemon_lock() {
        let h = make();
        assert_eq!(h.daemon.plugin_status()["state"], json!("idle"));
        h.start();
        h.daemon.tag("thought");
        assert_eq!(h.daemon.plugin_status()["state"], json!("recording"));
        assert_eq!(h.daemon.plugin_status()["tag"], json!("thought"));
        let timeline = h.daemon.plugin_timeline();
        assert!(timeline["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["name"] == json!("tag")));
    }

    #[test]
    fn label_at_sample_records_tag_event_and_boundary() {
        let h = make();
        h.start();
        h.capture.emit(8000);
        h.stt.update("one");
        h.daemon.tag("thought");
        assert_eq!(h.daemon.status()["tag"], json!("thought"));
        let tag_event = h
            .events()
            .into_iter()
            .find(|event| event.name == "tag")
            .expect("tag event");
        assert_eq!(tag_event.at_sample, 8000);
        assert_eq!(tag_event.data["name"], json!("thought"));
        h.capture.emit(1280);
        h.stt.update("one two");
        assert_eq!(h.rendered(), "one *two");
        let payload = h.timeline_payload();
        let final_segment = payload["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|event| event["name"] == "segment_final")
            .unwrap();
        assert_eq!(final_segment["at_sample"], json!(8000));
        assert_eq!(final_segment["data"]["tag"], Value::Null);
        assert_eq!(final_segment["data"]["next_tag"], json!("thought"));
    }

    #[test]
    fn label_change_and_no_change_control_boundaries() {
        let h = make();
        h.start();
        h.capture.emit(8000);
        h.stt.update("one");
        h.daemon.tag("thought");
        h.daemon.tag("thought");
        let tag_events = h
            .events()
            .into_iter()
            .filter(|event| event.name == "tag")
            .count();
        assert_eq!(tag_events, 1);
        h.capture.emit(1280);
        h.stt.update("one two");
        assert_eq!(h.rendered(), "one *two");
        let payload = h.timeline_payload();
        let finals = payload["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event["name"] == "segment_final")
            .count();
        assert_eq!(finals, 1);

        h.daemon.tag("comment");
        h.capture.emit(1280);
        h.stt.update("one two three");
        assert_eq!(h.rendered(), "one *two* <!-- three");
        let payload = h.timeline_payload();
        let tag_names: Vec<_> = payload["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event["name"] == "tag")
            .map(|event| event["data"]["name"].clone())
            .collect();
        assert_eq!(tag_names, vec![json!("thought"), json!("comment")]);
    }

    #[test]
    fn stream_output_off_emits_at_segment_end() {
        let h = make_with(OutputMode::Segment, Vec::new(), |_| {});
        h.start();
        h.capture.emit(8000);
        h.stt.update("Hello");
        assert_eq!(h.rendered(), "");
        h.daemon.tag("comment");
        h.capture.emit(1280);
        h.stt.update("Hello note");
        assert_eq!(h.rendered(), "Hello ");
        h.daemon.session_toggle();
        h.stt.final_text("Hello note.");
        assert_eq!(h.rendered(), "Hello <!-- note. -->\n\n");
    }

    #[test]
    fn generic_boundary_paragraph_end_is_metadata_not_a_tag_reset() {
        let h = make();
        h.daemon.tag("thought");
        h.start();
        h.capture.emit(8000);
        h.stt.update("one");
        h.daemon.apply_actions(vec![Action::Boundary {
            paragraph_end: true,
            next_tag: None,
            after: Vec::new(),
        }]);
        h.capture.emit(1280);
        h.stt.update("one two");
        assert_eq!(h.rendered(), "*one*\n\n*two");
        assert_eq!(h.daemon.status()["tag"], json!("thought"));
        let payload = h.timeline_payload();
        let final_segment = payload["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|event| event["name"] == "segment_final")
            .unwrap();
        assert_eq!(final_segment["data"]["paragraph_end"], json!(true));
        assert_eq!(final_segment["data"]["next_tag"], json!("thought"));
        h.daemon.session_toggle();
        h.stt.final_text("one two");
        assert_eq!(h.rendered(), "*one*\n\n*two*\n\n");
        assert_eq!(h.daemon.status()["tag"], json!("thought"));
    }

    #[test]
    fn generic_named_event_action_records_at_sample() {
        let h = make();
        h.start();
        h.capture.emit(8000);
        h.daemon.apply_actions(vec![Action::Event {
            name: "custom_event".to_string(),
            data: value_map(vec![("value", json!(7))]),
            at_sample: None,
        }]);
        let payload = h.timeline_payload();
        let event = payload["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|event| event["name"] == "custom_event")
            .expect("custom event in timeline");
        assert_eq!(event["at_sample"], json!(8000));
        assert_eq!(event["data"], json!({"value": 7}));
        let sink_event = h
            .events()
            .into_iter()
            .find(|event| event.name == "custom_event")
            .expect("custom event forwarded");
        assert_eq!(sink_event.at_sample, 8000);
        assert_eq!(sink_event.data["value"], json!(7));
    }

    #[test]
    fn edit_barrier_stays_within_the_open_segment() {
        let h = make();
        h.start();
        h.capture.emit(8000);
        h.stt.update("one");
        h.daemon.apply_actions(vec![Action::Boundary {
            paragraph_end: false,
            next_tag: None,
            after: Vec::new(),
        }]);
        h.capture.emit(1280);
        h.stt.update("one two");
        assert_eq!(h.rendered(), "one two");
        h.daemon.apply_actions(vec![Action::Remove { count: 3 }]);
        assert_eq!(h.rendered(), "one ");
        h.daemon.apply_actions(vec![Action::Remove { count: 4 }]);
        assert_eq!(h.rendered(), "one ");
        assert!(h.log_contains("remove action ignored"));
    }


    #[test]
    fn stream_output_off_revision_types_final_text_once_without_error() {
        let h = make_with(OutputMode::Segment, Vec::new(), |_| {});
        h.start();
        h.capture.emit(16000);
        h.stt.update("helo");
        assert_eq!(h.rendered(), "");
        assert!(h.ops().is_empty());
        h.daemon.session_toggle();
        h.stt.final_text("Hello.");
        assert_eq!(h.rendered(), "Hello.\n\n");
        assert_eq!(
            h.ops(),
            vec![OutputOp::Append {
                segment: Some(0),
                text: "Hello.\n\n".to_string(),
            }]
        );
        assert!(!h.events().iter().any(|event| event.name == "error"));
        assert!(!h.log_contains("revised"));
    }

    #[test]
    fn stream_output_off_revision_does_not_duplicate_straddling_token() {
        let h = make_with(OutputMode::Segment, Vec::new(), |_| {});
        h.start();
        h.capture.emit(8000);
        h.daemon.tag("prose");
        h.stt.update_tokens(
            "one two three",
            vec![
                SttToken {
                    text: "one".to_string(),
                    t0_ms: Some(0),
                    t1_ms: Some(600),
                },
                SttToken {
                    text: "two".to_string(),
                    t0_ms: Some(500),
                    t1_ms: Some(700),
                },
                SttToken {
                    text: "three".to_string(),
                    t0_ms: Some(700),
                    t1_ms: Some(900),
                },
            ],
        );
        let stream = h.stt.current();
        h.daemon.session_toggle();
        h.stt.final_for(
            stream,
            "One two three.",
            vec![
                SttToken {
                    text: "One".to_string(),
                    t0_ms: Some(0),
                    t1_ms: Some(600),
                },
                SttToken {
                    text: "two".to_string(),
                    t0_ms: Some(500),
                    t1_ms: Some(700),
                },
                SttToken {
                    text: "three.".to_string(),
                    t0_ms: Some(700),
                    t1_ms: Some(900),
                },
            ],
        );
        // "One" starts before the boundary (t0 = 0) and straddles it
        // (t1 = 9600 > 8000). Normal segment assignment keeps it in the
        // first segment, so the off-mode revision filter must not reintroduce
        // it into the second segment.
        assert_eq!(h.rendered(), "one two three.\n\n");
        assert!(!h.rendered().contains("One"));
        let payload = h.timeline_payload();
        let second: Vec<_> = payload["tokens"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|token| token["segment"] == json!(1))
            .map(|token| token["text"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(second, vec!["two ".to_string(), "three.".to_string()]);
    }

    #[test]
    fn command_session_toggle_is_builtin_without_generic_command_event() {
        let h = make();
        let reply = h.daemon.command("session-toggle", Map::new());
        assert_eq!(reply["ok"], json!(true));
        assert_eq!(h.daemon.status()["state"], json!("recording"));
        assert!(h.capture.is_running());
        assert!(!h.events().iter().any(|event| event.name == "command"));
        assert!(!h
            .ops()
            .iter()
            .any(|op| matches!(op, OutputOp::Command { .. })));
        let reply = h.daemon.command("session-toggle", Map::new());
        assert_eq!(reply["ok"], json!(true));
        h.stt.final_text("bye");
        assert_eq!(h.daemon.status()["state"], json!("idle"));
        assert!(!h.events().iter().any(|event| event.name == "command"));
        assert!(!h
            .ops()
            .iter()
            .any(|op| matches!(op, OutputOp::Command { .. })));
    }

    #[test]
    fn command_tag_is_builtin_without_generic_command_event() {
        let h = make();
        h.start();
        let mut args = Map::new();
        args.insert("name".to_string(), json!("thought"));
        let reply = h.daemon.command("tag", args);
        assert_eq!(reply["ok"], json!(true));
        assert_eq!(reply["tag"], json!("thought"));
        assert_eq!(h.daemon.status()["tag"], json!("thought"));
        let tag_event = h
            .events()
            .into_iter()
            .find(|event| event.name == "tag")
            .expect("tag event");
        assert_eq!(tag_event.data["name"], json!("thought"));
        assert!(!h.events().iter().any(|event| event.name == "command"));
        assert!(!h
            .ops()
            .iter()
            .any(|op| matches!(op, OutputOp::Command { .. })));
    }

    #[test]
    fn capture_start_failure_logs_capture_source() {
        let h = make();
        h.capture.set_fail_start("no mic");
        let reply = h.daemon.session_toggle();
        assert_eq!(reply["ok"], json!(false));
        assert_eq!(reply["error"], json!("no mic"));
        assert_eq!(h.daemon.status()["state"], json!("idle"));
        assert!(!h.capture.is_running());
        assert!(h.log_contains("capture error: no mic"));
        assert!(!h.log_contains("stt worker error: no mic"));
        let errors: Vec<_> = h
            .events()
            .into_iter()
            .filter(|event| event.name == "error")
            .collect();
        assert_eq!(errors.last().unwrap().data["source"], json!("capture"));
        assert_eq!(errors.last().unwrap().data["message"], json!("no mic"));
    }

    #[test]
    fn display_items_are_served_and_cleared_on_session_transition() {
        let h = make();
        h.display
            .publish(
                "cues",
                "active",
                Some(&json!({"type": "badge", "text": "prose"})),
            )
            .unwrap();
        assert_eq!(
            h.daemon.status()["display"]["cues.active"],
            json!({"type": "badge", "text": "prose"})
        );
        assert_eq!(
            h.daemon.display(),
            json!({"ok": true, "items": {"cues.active": {"type": "badge", "text": "prose"}}})
        );
        h.start();
        // Session start clears pre-session items before the session_start event.
        assert_eq!(h.daemon.display()["items"], json!({}));
        h.display
            .publish("cues", "active", Some(&json!({"type": "text", "text": "live"})))
            .unwrap();
        assert_eq!(
            h.daemon.status()["display"]["cues.active"],
            json!({"type": "text", "text": "live"})
        );
        h.capture.emit(16000);
        h.stt.update("hello ");
        h.daemon.session_toggle();
        h.stt.final_text("hello world");
        assert_eq!(h.daemon.status()["state"], json!("idle"));
        assert_eq!(h.daemon.display()["items"], json!({}));
        assert_eq!(h.daemon.status()["display"], json!({}));
    }

    #[test]
    fn stalled_subscriber_does_not_block_recording() {
        let hub = Arc::new(Broadcaster::with_capacity(4));
        let h = make_with_broadcaster(OutputMode::Stream, Vec::new(), |_| {}, Some(Arc::clone(&hub)));
        let dir = std::env::temp_dir().join(format!(
            "sttpipe-stalled-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let socket_path = dir.join("vb.sock");
        let handler_daemon = Arc::clone(&h.daemon);
        let handler: Arc<dyn Fn(Value) -> Value + Send + Sync> = Arc::new(move |request: Value| {
            match request.get("cmd").and_then(Value::as_str) {
                Some("session-toggle") => handler_daemon.session_toggle(),
                Some("status") => handler_daemon.status(),
                Some("display") => handler_daemon.display(),
                Some("tag") => {
                    let name = request
                        .get("tag")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    handler_daemon.tag(name)
                }
                other => json!({"ok": false, "error": format!("unknown command: {}", other.unwrap_or(""))}),
            }
        });
        let server = Arc::new(
            Server::bind_with_broadcaster(&socket_path, handler, Arc::clone(&hub)).unwrap(),
        );
        let serve = Arc::clone(&server);
        let server_thread = std::thread::spawn(move || serve.serve_forever());

        let mut stalled = UnixStream::connect(&socket_path).unwrap();
        stalled
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stalled
            .write_all(b"{\"cmd\":\"subscribe\",\"topics\":[\"events\",\"tokens\",\"output\"]}\n")
            .unwrap();
        let mut ack_reader = BufReader::new(stalled.try_clone().unwrap());
        let mut ack_line = String::new();
        ack_reader.read_line(&mut ack_line).unwrap();
        let ack: Value = serde_json::from_str(ack_line.trim()).unwrap();
        assert_eq!(ack["ok"], json!(true));
        // The subscriber now never reads again.

        let (tx, rx) = std::sync::mpsc::channel();
        let driver = std::thread::spawn(move || {
            h.start();
            h.capture.emit(16000);
            h.stt.update("hello ");
            let pad = "x".repeat(4096);
            let actions: Vec<Action> = (0..400)
                .map(|index| Action::Event {
                    name: "flood".to_string(),
                    data: value_map(vec![
                        ("index", json!(index)),
                        ("pad", json!(pad.clone())),
                    ]),
                    at_sample: None,
                })
                .collect();
            h.daemon.apply_actions(actions);
            h.stt.update("hello world");
            h.daemon.session_toggle();
            h.stt.final_text("hello world");
            let _ = tx.send((
                h.rendered(),
                h.daemon.status()["state"].clone(),
                h.daemon.status()["display"].clone(),
            ));
        });
        let (rendered, state, display) = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("recording stalled on a slow subscriber");
        assert_eq!(state, json!("idle"));
        assert_eq!(display, json!({}));
        assert!(rendered.contains("hello world"), "rendered: {rendered:?}");
        driver.join().unwrap();

        let deadline = Instant::now() + Duration::from_secs(2);
        while hub.subscriber_count() != 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(hub.subscriber_count(), 0);

        server.shutdown();
        server_thread.join().unwrap();
        drop(ack_reader);
        let _ = stalled.shutdown(std::net::Shutdown::Both);
        let _ = std::fs::remove_dir_all(&dir);
    }


    #[test]
    fn stale_session_silence_actions_are_dropped_after_stop() {
        let h = make();
        h.start();
        h.capture.emit(1280);
        let session = h
            .events()
            .into_iter()
            .find(|event| event.name == "session_start")
            .unwrap()
            .session;
        h.daemon.session_toggle();
        h.stt.final_text("bye");
        assert_eq!(h.daemon.status()["state"], json!("idle"));

        h.daemon.apply_actions_for_session(
            session,
            vec![
                Action::Event {
                    name: "silence_start".to_string(),
                    data: Map::new(),
                    at_sample: Some(0),
                },
                Action::Event {
                    name: "silence_tick".to_string(),
                    data: value_map(vec![("silent_ms", json!(250.0))]),
                    at_sample: Some(4000),
                },
                Action::Event {
                    name: "silence_end".to_string(),
                    data: value_map(vec![
                        ("silent_ms", json!(250.0)),
                        ("reason", json!("session_stop")),
                    ]),
                    at_sample: Some(4000),
                },
            ],
        );
        let payload = h.timeline_payload();
        let events = payload["events"].as_array().unwrap();
        assert!(!events
            .iter()
            .any(|event| event["name"].as_str().unwrap_or("").starts_with("silence")));
        assert_eq!(h.daemon.status()["state"], json!("idle"));
        assert_eq!(h.daemon.status()["tag"], Value::Null);

        // Even in a new session, stale actions from the previous generation
        // are rejected.
        h.start();
        h.daemon.apply_actions_for_session(
            session,
            vec![Action::Event {
                name: "silence_tick".to_string(),
                data: Map::new(),
                at_sample: Some(0),
            }],
        );
        let payload = h.timeline_payload();
        assert!(!payload["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["name"] == "silence_tick"));
    }

    #[test]
    fn stopping_session_accepts_current_session_silence_end_before_stop_event() {
        let h = make();
        h.start();
        h.capture.emit(1280);
        let session = h
            .events()
            .into_iter()
            .find(|event| event.name == "session_start")
            .unwrap()
            .session;
        h.daemon.session_toggle();
        h.daemon.apply_actions_for_session(
            session,
            vec![Action::Event {
                name: "silence_end".to_string(),
                data: value_map(vec![
                    ("silent_ms", json!(80.0)),
                    ("reason", json!("session_stop")),
                ]),
                at_sample: Some(1280),
            }],
        );
        h.stt.final_text("bye");
        let payload = h.timeline_payload();
        let events = payload["events"].as_array().unwrap();
        let silence_index = events
            .iter()
            .position(|event| event["name"] == "silence_end")
            .expect("silence_end recorded while stopping");
        let stop_index = events
            .iter()
            .position(|event| event["name"] == "session_stop")
            .expect("session_stop recorded");
        assert!(silence_index < stop_index, "{events:?}");
        assert_eq!(events[silence_index]["at_sample"], json!(1280));
    }

    #[test]
    fn explicit_plugin_event_with_older_sample_is_dropped() {
        let h = make();
        h.start();
        h.capture.emit(8000);
        h.daemon.tag("comment");
        let session = h
            .events()
            .into_iter()
            .find(|event| event.name == "session_start")
            .unwrap()
            .session;
        h.daemon.apply_actions_for_session(
            session,
            vec![Action::Event {
                name: "silence_tick".to_string(),
                data: value_map(vec![("silent_ms", json!(250.0))]),
                at_sample: Some(4000),
            }],
        );
        let payload = h.timeline_payload();
        assert!(!payload["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["name"] == "silence_tick"));
        assert!(h.log_contains("plugin event \"silence_tick\" ignored: stale sample 4000"));
    }

    struct PluginActions {
        daemon: Mutex<Option<Weak<Daemon>>>,
    }

    impl PluginActions {
        fn new() -> Self {
            Self {
                daemon: Mutex::new(None),
            }
        }

        fn attach(&self, daemon: &Arc<Daemon>) {
            *self.daemon.lock().unwrap() = Some(Arc::downgrade(daemon));
        }

        fn upgrade(&self) -> Option<Arc<Daemon>> {
            self.daemon.lock().unwrap().as_ref().and_then(Weak::upgrade)
        }
    }

    impl crate::plugin::dispatch::ActionSink for PluginActions {
        fn apply(&self, actions: Vec<Action>) {
            if let Some(daemon) = self.upgrade() {
                daemon.apply_actions(actions);
            }
        }

        fn apply_for_session(&self, session: u64, actions: Vec<Action>) {
            if let Some(daemon) = self.upgrade() {
                daemon.apply_actions_for_session(session, actions);
            }
        }

        fn fatal(&self, message: String) {
            if let Some(daemon) = self.upgrade() {
                daemon.fatal_plugin_failure(message);
            }
        }
    }

    fn write_script(path: &std::path::Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, body).unwrap();
        let mut perms = std::fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(path, perms).unwrap();
    }

    struct PluginFlow {
        daemon: Arc<Daemon>,
        capture: FakeCapture,
        stt: FakeStt,
        dispatcher: Arc<crate::plugin::dispatch::Dispatcher>,
        logs: Arc<Mutex<Vec<String>>>,
        root: PathBuf,
    }

    impl Drop for PluginFlow {
        fn drop(&mut self) {
            self.daemon.close();
            self.dispatcher.close();
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn make_plugin_flow(
        plugin_defs: &[(&str, &str)],
        configure: impl FnOnce(&mut crate::config::Config),
    ) -> PluginFlow {
        use crate::config::{load_config, Env};
        use crate::formatting::FormatterChain;
        use crate::plugin::dispatch::{Dispatcher, LuaConsumer};
        use crate::plugin::format::LuaFormatter;
        use crate::plugin::loader::load_plugins;
        use crate::plugin::transform::LuaTransformer;

        let root = std::env::temp_dir().join(format!(
            "sttpipe-plugin-flow-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join("plugins")).unwrap();
        let home = root.join("home").to_string_lossy().into_owned();
        let runtime = root.join("run").to_string_lossy().into_owned();
        let state = root.join("state").to_string_lossy().into_owned();
        let cache = root.join("cache").to_string_lossy().into_owned();
        let env = Env::from_pairs(&[
            ("HOME", home.as_str()),
            ("XDG_RUNTIME_DIR", runtime.as_str()),
            ("XDG_STATE_HOME", state.as_str()),
            ("XDG_CACHE_HOME", cache.as_str()),
        ]);
        let mut config = load_config(Some(&root.join("missing.toml")), &env).unwrap();
        config.plugin_dir = root.join("plugins");
        config.plugins = plugin_defs
            .iter()
            .map(|(name, _)| name.to_string())
            .collect();
        config.cue_dir = root.join("cues");
        config.markers_path = root.join("markers.md");
        config.player_cmd = vec!["/bin/true".to_string()];
        configure(&mut config);
        for (name, source) in plugin_defs {
            std::fs::write(config.plugin_dir.join(format!("{name}.lua")), source).unwrap();
        }
        let view = config.config_view(&env);

        let logs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let logs_capture = logs.clone();
        let log: LogFn = Arc::new(move |line: &str| {
            logs_capture.lock().unwrap().push(line.to_string());
        });
        let loaded = load_plugins(&view, log.clone()).unwrap();
        let display = Arc::new(DisplayStore::new());
        let actions = Arc::new(PluginActions::new());
        let mut transformers: Vec<Box<dyn Transformer>> = Vec::new();
        let mut formatters: Vec<Arc<dyn Formatter>> = Vec::new();
        let mut consumers: Vec<LuaConsumer> = Vec::new();
        for plugin in loaded {
            plugin.host.set_display_store(Arc::clone(&display));
            if plugin.roles.transformer {
                transformers.push(Box::new(LuaTransformer::from_plugin(&plugin).unwrap()));
            } else if plugin.roles.formatter {
                formatters.push(Arc::new(LuaFormatter::from_plugin(&plugin).unwrap()));
            } else if plugin.roles.consumer {
                consumers.push(LuaConsumer::from_plugin(plugin));
            }
        }
        let dispatcher = Arc::new(Dispatcher::new(consumers, actions.clone(), log.clone()));
        let capture = FakeCapture::new();
        let stt = FakeStt::new();
        let factory_stts: Arc<Mutex<Vec<FakeStt>>> = Arc::new(Mutex::new(Vec::new()));
        let factory_capture = factory_stts.clone();
        let stt_factory = Box::new(move || -> Box<dyn SttBackend> {
            let fresh = FakeStt::new();
            factory_capture.lock().unwrap().push(fresh.clone());
            Box::new(fresh)
        });
        let core_config = CoreConfig {
            socket_path: root.join("unused.sock"),
            capture_bin: "pw-record".to_string(),
            capture_target: None,
            stt_worker_bin: "sttpipe-worker".to_string(),
            model_path: root.join("model"),
            stt_stream_mode: SttStreamMode::CacheAware,
            stt_att_right: 6,
            stt_feed_ms: 20,
            stt_left_ms: 5600,
            stt_chunk_ms: 1040,
            stt_right_ms: 1040,
            stt_backend: "auto".to_string(),
            stt_perf_log: false,
            output_mode: config.output_mode,
        };
        let pipeline = TextPipeline::new(transformers, log.clone());
        let formatter: Arc<dyn Formatter> = Arc::new(FormatterChain::new(formatters));
        let daemon = Daemon::build(
            core_config,
            display,
            Box::new(capture.clone()),
            Box::new(stt.clone()),
            stt_factory,
            pipeline,
            formatter,
            dispatcher.clone(),
            log,
        );
        actions.attach(&daemon);
        PluginFlow {
            daemon,
            capture,
            stt,
            dispatcher,
            logs,
            root,
        }
    }

    #[test]
    fn plugin_triggered_session_start_does_not_deadlock_worker() {
        let flow = make_plugin_flow(
            &[(
                "toggle",
                r#"
                local vb = require("sttpipe")
                return {
                  on_event = function(event)
                    if event.event == "command" and event.data.name == "go" then
                      -- Duplicate triggers in one callback must still start once.
                      return {
                        { op = "trigger", command = "session-toggle", args = {} },
                        { op = "trigger", command = "session-toggle", args = {} },
                      }
                    end
                    if event.event == "session_start" and event.tag ~= "prose" then
                      return { { op = "trigger", command = "tag", args = { name = "prose" } } }
                    end
                  end,
                }
                "#,
            )],
            |_| {},
        );
        assert_eq!(flow.daemon.command("go", Map::new())["ok"], json!(true));
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if flow.daemon.status()["state"] == json!("recording") {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(flow.daemon.status()["state"], json!("recording"));
        assert_eq!(flow.daemon.status()["tag"], json!("prose"));
        flow.capture.emit(8000);
        flow.stt.update("hello");
        assert!(flow.dispatcher.drain(Duration::from_secs(2)));
        // Duplicate triggers must not stop the freshly started session.
        assert_eq!(flow.daemon.status()["state"], json!("recording"));
        let payload = flow.daemon.timeline();
        let token = payload["tokens"]
            .as_array()
            .unwrap()
            .iter()
            .find(|token| token["text"].as_str().unwrap_or("").trim() == "hello")
            .expect("token after plugin-triggered start");
        assert_eq!(token["tag"], json!("prose"));
        assert!(!flow
            .logs
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.contains("session-start actions timed out")));
    }

    #[test]
    fn queued_background_start_racing_user_start_is_a_noop() {
        let flow = make_plugin_flow(&[("noop", "return {}")], |_| {});
        let idle_generation = flow.daemon.lock().session_generation;
        assert_eq!(flow.daemon.session_toggle()["ok"], json!(true));
        assert_eq!(flow.daemon.status()["state"], json!("recording"));
        // Captured Start action from an idle trigger executes after the user
        // already started a session; it must be a no-op, not a toggle.
        flow.daemon
            .dispatch_control_action(ControlAction::Start(idle_generation));
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let ignored = flow
                .logs
                .lock()
                .unwrap()
                .iter()
                .filter(|line| line.contains("session-toggle start ignored"))
                .count();
            if ignored >= 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            flow.logs
                .lock()
                .unwrap()
                .iter()
                .any(|line| line.contains("session-toggle start ignored")),
            "control queue did not process the queued start"
        );
        assert_eq!(flow.daemon.status()["state"], json!("recording"));

        let recording_generation = flow.daemon.lock().session_generation;
        flow.daemon
            .dispatch_control_action(ControlAction::Stop(recording_generation));
        assert_eq!(flow.daemon.status()["state"], json!("recording"));
        flow.stt.final_text("bye");
        assert_eq!(flow.daemon.status()["state"], json!("idle"));
        // A duplicate captured Stop after idle is also a no-op.
        flow.daemon
            .dispatch_control_action(ControlAction::Stop(recording_generation));
        assert_eq!(flow.daemon.status()["state"], json!("idle"));

        // A full user start/stop cycle also invalidates a Start queued while
        // idle earlier: it must not start a new session afterwards.
        let idle_generation = flow.daemon.lock().session_generation;
        assert_eq!(flow.daemon.session_toggle()["ok"], json!(true));
        assert_eq!(flow.daemon.session_toggle()["ok"], json!(true));
        flow.stt.final_text("bye");
        assert_eq!(flow.daemon.status()["state"], json!("idle"));
        flow.daemon
            .dispatch_control_action(ControlAction::Start(idle_generation));
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let ignored = flow
                .logs
                .lock()
                .unwrap()
                .iter()
                .filter(|line| line.contains("session-toggle start ignored"))
                .count();
            if ignored >= 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            flow.logs
                .lock()
                .unwrap()
                .iter()
                .filter(|line| line.contains("session-toggle start ignored"))
                .count(),
            2
        );
        assert_eq!(flow.daemon.status()["state"], json!("idle"));
    }

    #[test]
    fn close_while_background_start_in_flight_cancels_finish() {
        let flow = make_plugin_flow(
            &[(
                "slow",
                r#"
                local vb = require("sttpipe")
                return {
                  on_event = function(event)
                    if event.event == "command" and event.data.name == "go" then
                      return { { op = "trigger", command = "session-toggle", args = {} } }
                    end
                    if event.event == "session_start" then
                      vb.sleep(0.15)
                    end
                  end,
                }
                "#,
            )],
            |_| {},
        );
        assert_eq!(flow.daemon.command("go", Map::new())["ok"], json!(true));
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if flow.daemon.status()["state"] == json!("recording") {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        flow.capture.emit(8000);
        flow.stt.update("hello");
        let started = Instant::now();
        flow.daemon.close();
        assert!(started.elapsed() < Duration::from_secs(2));
        // Deferred startup events must not be applied after close.
        let payload = flow.daemon.timeline();
        assert!(!payload["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["name"] == "segment_final"));
        let reply = flow.daemon.session_toggle();
        assert_eq!(reply["ok"], json!(false));
        assert!(reply["error"].as_str().unwrap_or("").contains("closed"));
    }

    #[test]
    fn stopping_while_startup_pending_processes_final_tokens_before_idle() {
        let flow = make_plugin_flow(
            &[(
                "slow",
                r#"
                local vb = require("sttpipe")
                return {
                  on_event = function(event)
                    if event.event == "session_start" then
                      vb.sleep(0.15)
                      if event.tag ~= "prose" then
                        return { { op = "trigger", command = "tag", args = { name = "prose" } } }
                      end
                    end
                  end,
                }
                "#,
            )],
            |_| {},
        );
        let starter = flow.daemon.clone();
        let start_thread = std::thread::spawn(move || starter.session_toggle());
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if flow.daemon.status()["state"] == json!("recording") {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        flow.capture.emit(8000);
        flow.stt.update("hello");
        assert_eq!(flow.daemon.session_toggle()["ok"], json!(true));
        flow.stt.final_text("hello");
        let start_reply = start_thread.join().unwrap();
        assert_eq!(start_reply["ok"], json!(true));
        assert!(flow.dispatcher.drain(Duration::from_secs(5)));
        assert_eq!(flow.daemon.status()["state"], json!("idle"));
        assert_eq!(flow.daemon.status()["tag"], json!("prose"));
        let payload = flow.daemon.timeline();
        let finals: Vec<_> = payload["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event["name"] == "segment_final")
            .collect();
        assert_eq!(finals.len(), 1, "{finals:?}");
        assert_eq!(finals[0]["data"]["text"], json!("hello"));
        assert_eq!(finals[0]["data"]["tag"], json!("prose"));
    }

    #[test]
    fn default_plugins_real_recording_session_is_prose_without_empty_segments() {
        use crate::config::{load_config, Env};
        use crate::formatting::FormatterChain;
        use crate::plugin::dispatch::{Dispatcher, LuaConsumer};
        use crate::plugin::format::LuaFormatter;
        use crate::plugin::loader::load_plugins;
        use crate::plugin::transform::LuaTransformer;

        let root = std::env::temp_dir().join(format!(
            "sttpipe-default-flow-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join("plugins")).unwrap();
        let wtype_log = root.join("wtype.log");
        let player_log = root.join("player.log");
        let wtype = root.join("wtype");
        write_script(
            &wtype,
            &format!(
                "#!/bin/sh\nlog='{}'\nsep=$(printf '\\037')\n{{\n  for arg in \"$@\"; do printf '%s%s' \"$sep\" \"$arg\"; done\n  printf '\\n'\n}} >> \"$log\"\n",
                wtype_log.display()
            ),
        );
        let player = root.join("player");
        write_script(
            &player,
            &format!("#!/bin/sh\nprintf '%s\\n' \"$1\" >> '{}'\n", player_log.display()),
        );
        let home = root.join("home").to_string_lossy().into_owned();
        let runtime = root.join("run").to_string_lossy().into_owned();
        let state = root.join("state").to_string_lossy().into_owned();
        let cache = root.join("cache").to_string_lossy().into_owned();
        let env = Env::from_pairs(&[
            ("HOME", home.as_str()),
            ("XDG_RUNTIME_DIR", runtime.as_str()),
            ("XDG_STATE_HOME", state.as_str()),
            ("XDG_CACHE_HOME", cache.as_str()),
        ]);
        let mut config = load_config(Some(&root.join("missing.toml")), &env).unwrap();
        config.wtype_bin = wtype.to_string_lossy().into_owned();
        config.player_cmd = vec![player.to_string_lossy().into_owned()];
        config.cue_dir = root.join("cues");
        config.markers_path = root.join("markers.md");
        config.plugin_dir = root.join("plugins");
        config.key_delay_ms = 0;
        let view = config.config_view(&env);

        let logs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let logs_capture = logs.clone();
        let log: LogFn = Arc::new(move |line: &str| {
            logs_capture.lock().unwrap().push(line.to_string());
        });
        let loaded = load_plugins(&view, log.clone()).unwrap();
        let display = Arc::new(DisplayStore::new());
        let actions = Arc::new(PluginActions::new());
        let mut transformers: Vec<Box<dyn Transformer>> = Vec::new();
        let mut formatters: Vec<Arc<dyn Formatter>> = Vec::new();
        let mut consumers: Vec<LuaConsumer> = Vec::new();
        for plugin in loaded {
            plugin.host.set_display_store(Arc::clone(&display));
            if plugin.roles.transformer {
                transformers.push(Box::new(LuaTransformer::from_plugin(&plugin).unwrap()));
            } else if plugin.roles.formatter {
                formatters.push(Arc::new(LuaFormatter::from_plugin(&plugin).unwrap()));
            } else if plugin.roles.consumer {
                consumers.push(LuaConsumer::from_plugin(plugin));
            }
        }
        let dispatcher = Arc::new(Dispatcher::new(consumers, actions.clone(), log.clone()));
        let capture = FakeCapture::new();
        let stt = FakeStt::new();
        let factory_stts: Arc<Mutex<Vec<FakeStt>>> = Arc::new(Mutex::new(Vec::new()));
        let factory_capture = factory_stts.clone();
        let stt_factory = Box::new(move || -> Box<dyn SttBackend> {
            let fresh = FakeStt::new();
            factory_capture.lock().unwrap().push(fresh.clone());
            Box::new(fresh)
        });
        let core_config = CoreConfig {
            socket_path: root.join("unused.sock"),
            capture_bin: "pw-record".to_string(),
            capture_target: None,
            stt_worker_bin: "sttpipe-worker".to_string(),
            model_path: root.join("model"),
            stt_stream_mode: SttStreamMode::CacheAware,
            stt_att_right: 6,
            stt_feed_ms: 20,
            stt_left_ms: 5600,
            stt_chunk_ms: 1040,
            stt_right_ms: 1040,
            stt_backend: "auto".to_string(),
            stt_perf_log: false,
            output_mode: OutputMode::Stream,
        };
        let pipeline = TextPipeline::new(transformers, log.clone());
        let formatter: Arc<dyn Formatter> =
            Arc::new(FormatterChain::new(formatters));
        let daemon = Daemon::build(
            core_config,
            display,
            Box::new(capture.clone()),
            Box::new(stt.clone()),
            stt_factory,
            pipeline,
            formatter,
            dispatcher.clone(),
            log.clone(),
        );
        actions.attach(&daemon);

        assert_eq!(daemon.session_toggle()["ok"], json!(true));
        assert!(dispatcher.drain(Duration::from_secs(5)));
        assert_eq!(daemon.status()["state"], json!("recording"));
        assert_eq!(daemon.status()["tag"], json!("prose"));
        let payload = daemon.timeline();
        let events = payload["events"].as_array().unwrap();
        assert!(!events.iter().any(|event| event["name"] == "segment_final"));
        assert!(events
            .iter()
            .any(|event| event["name"] == "tag" && event["data"]["name"] == json!("prose")));

        capture.emit(8000);
        stt.update("hello");
        assert!(dispatcher.drain(Duration::from_secs(5)));
        let payload = daemon.timeline();
        let events = payload["events"].as_array().unwrap();
        assert!(!events.iter().any(|event| event["name"] == "segment_final"));
        let token = payload["tokens"]
            .as_array()
            .unwrap()
            .iter()
            .find(|token| token["text"].as_str().unwrap_or("").trim() == "hello")
            .expect("first token recorded");
        assert_eq!(token["tag"], json!("prose"));
        assert!(std::fs::read_to_string(&wtype_log)
            .unwrap_or_default()
            .contains("hello"));

        assert_eq!(daemon.command("end-paragraph", Map::new())["ok"], json!(true));
        assert!(dispatcher.drain(Duration::from_secs(5)));
        capture.emit(1280);
        stt.update("hello world");
        assert!(dispatcher.drain(Duration::from_secs(5)));
        let payload = daemon.timeline();
        let events = payload["events"].as_array().unwrap();
        let finals: Vec<_> = events
            .iter()
            .filter(|event| event["name"] == "segment_final")
            .collect();
        assert_eq!(finals.len(), 1, "{events:?}");
        assert_eq!(finals[0]["at_sample"], json!(8000));
        assert_eq!(finals[0]["data"]["tag"], json!("prose"));
        assert_eq!(finals[0]["data"]["text"], json!("hello"));
        assert_eq!(finals[0]["data"]["paragraph_end"], json!(true));
        assert_eq!(finals[0]["data"]["next_tag"], json!("prose"));

        // Switch tag mid-session, speak, then stop: reset returns to prose
        // without playing another prose cue.
        assert_eq!(daemon.tag("thought")["ok"], json!(true));
        assert!(dispatcher.drain(Duration::from_secs(5)));
        capture.emit(1280);
        stt.update("hello world aside");
        assert!(dispatcher.drain(Duration::from_secs(5)));
        assert_eq!(daemon.session_toggle()["ok"], json!(true));
        assert!(dispatcher.drain(Duration::from_secs(5)));
        stt.final_text("hello world aside");
        assert!(dispatcher.drain(Duration::from_secs(5)));
        assert_eq!(daemon.status()["state"], json!("idle"));
        assert_eq!(daemon.status()["tag"], json!("prose"));
        let payload = daemon.timeline();
        let events = payload["events"].as_array().unwrap();
        let finals: Vec<_> = events
            .iter()
            .filter(|event| event["name"] == "segment_final")
            .collect();
        assert!(finals.iter().all(|event| event["data"]["tag"] == json!("prose")
            || event["data"]["tag"] == json!("thought")));
        assert!(finals.iter().all(|event| {
            event["data"]["text"].as_str().unwrap_or("").trim() != ""
                || event["data"]["tag"] != Value::Null
        }));

        let calls = std::fs::read_to_string(&player_log).unwrap_or_default();
        let prose_cues = calls
            .lines()
            .filter(|line| line.ends_with("/prose.wav"))
            .count();
        assert_eq!(prose_cues, 1, "player calls: {calls:?}");
        let thought_cues = calls
            .lines()
            .filter(|line| line.ends_with("/thought.wav"))
            .count();
        assert_eq!(thought_cues, 1, "player calls: {calls:?}");
        let paragraph_cues = calls
            .lines()
            .filter(|line| line.ends_with("/paragraph.wav"))
            .count();
        assert_eq!(paragraph_cues, 1, "player calls: {calls:?}");

        // Marker command still logs and types with the default plugin set.
        assert_eq!(daemon.command("marker", Map::new())["ok"], json!(true));
        assert!(dispatcher.drain(Duration::from_secs(5)));
        let markers = std::fs::read_to_string(&config.markers_path).unwrap_or_default();
        assert!(
            markers.lines().any(|line| {
                line.starts_with("- [M1] ") && line.ends_with(" [prose] \u{2014} (no utterance)")
            }),
            "markers: {markers:?}"
        );

        // Fast stop -> start without draining must still start in prose.
        assert_eq!(daemon.session_toggle()["ok"], json!(true));
        assert!(dispatcher.drain(Duration::from_secs(5)));
        assert_eq!(daemon.tag("thought")["ok"], json!(true));
        assert_eq!(daemon.status()["tag"], json!("thought"));
        assert_eq!(daemon.session_toggle()["ok"], json!(true));
        stt.final_text("bye");
        assert_eq!(daemon.status()["state"], json!("idle"));
        // Restart immediately: the queued stop-reset action belongs to the
        // previous generation and is dropped; session_start re-establishes prose.
        assert_eq!(daemon.session_toggle()["ok"], json!(true));
        assert_eq!(daemon.status()["state"], json!("recording"));
        assert_eq!(daemon.status()["tag"], json!("prose"));
        assert!(dispatcher.drain(Duration::from_secs(5)));
        capture.emit(8000);
        stt.update("again");
        assert!(dispatcher.drain(Duration::from_secs(5)));
        let payload = daemon.timeline();
        let token = payload["tokens"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|token| token["text"].as_str().unwrap_or("").trim() == "again")
            .expect("restarted session token recorded");
        assert_eq!(token["tag"], json!("prose"));
        let slow_finals: Vec<_> = payload["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| {
                event["name"] == "segment_final"
                    && event["data"]["tag"] == Value::Null
                    && event["data"]["text"] == json!("")
            })
            .collect();
        assert!(slow_finals.is_empty(), "empty nil segment_final: {slow_finals:?}");

        // End that session, then choose a tag explicitly while idle: the next
        // session must start in that tag and play its cue.
        assert_eq!(daemon.session_toggle()["ok"], json!(true));
        stt.final_text("again");
        assert!(dispatcher.drain(Duration::from_secs(5)));
        assert_eq!(daemon.status()["state"], json!("idle"));
        assert_eq!(daemon.status()["tag"], json!("prose"));
        let calls_before = std::fs::read_to_string(&player_log).unwrap_or_default();
        let thought_before = calls_before
            .lines()
            .filter(|line| line.ends_with("/thought.wav"))
            .count();
        let prose_before = calls_before
            .lines()
            .filter(|line| line.ends_with("/prose.wav"))
            .count();

        assert_eq!(daemon.tag("thought")["ok"], json!(true));
        assert!(dispatcher.drain(Duration::from_secs(5)));
        assert_eq!(daemon.status()["tag"], json!("thought"));
        assert_eq!(daemon.session_toggle()["ok"], json!(true));
        assert!(dispatcher.drain(Duration::from_secs(5)));
        assert_eq!(daemon.status()["state"], json!("recording"));
        assert_eq!(daemon.status()["tag"], json!("thought"));
        let calls_after = std::fs::read_to_string(&player_log).unwrap_or_default();
        assert_eq!(
            calls_after
                .lines()
                .filter(|line| line.ends_with("/thought.wav"))
                .count(),
            thought_before + 1,
            "player calls: {calls_after:?}"
        );
        assert_eq!(
            calls_after
                .lines()
                .filter(|line| line.ends_with("/prose.wav"))
                .count(),
            prose_before,
            "idle tag must not be reset to prose: {calls_after:?}"
        );
        capture.emit(8000);
        stt.update("chosen");
        assert!(dispatcher.drain(Duration::from_secs(5)));
        let payload = daemon.timeline();
        let token = payload["tokens"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|token| token["text"].as_str().unwrap_or("").trim() == "chosen")
            .expect("idle-tag session token recorded");
        assert_eq!(token["tag"], json!("thought"));

        daemon.close();
        dispatcher.close();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn draft_mode_holds_output_and_writes_on_session_stop() {
        let h = make_with(OutputMode::Draft, Vec::new(), |_| {});
        h.start();
        h.capture.emit(8000);
        h.stt.update_tentative("Hello", " world");
        assert_eq!(h.rendered(), "");
        let status = h.daemon.status();
        assert_eq!(status["draft"]["text"], json!(""));
        assert_eq!(status["draft"]["preview"], json!("Hello"));
        assert_eq!(status["draft"]["tentative"], json!(" world"));
        // Committed text grows and replaces the tentative tail.
        h.stt.update_tentative("Hello world", " again");
        let status = h.daemon.status();
        assert_eq!(status["draft"]["preview"], json!("Hello world"));
        assert_eq!(status["draft"]["tentative"], json!(" again"));
        h.daemon.session_toggle();
        h.stt.final_text("Hello world.");
        assert_eq!(h.rendered(), "Hello world.\n\n");
        let status = h.daemon.status();
        assert_eq!(status["draft"]["text"], json!(""));
        assert_eq!(status["draft"]["preview"], json!(""));
        assert_eq!(status["draft"]["tentative"], json!(""));
        assert!(h.log_contains("draft final pass: segment 0"));
        assert!(h.log_contains("changed="));
        assert!(h.log_contains("draft written on session stop"));
        assert_eq!(h.ops().last(), Some(&OutputOp::Append {
            segment: None,
            text: "Hello world.\n\n".to_string(),
        }));
    }

    #[test]
    fn draft_edits_words_sentences_chars_undo_and_accept() {
        let h = make_with(OutputMode::Draft, Vec::new(), |_| {});
        h.start();
        let draft = |h: &Harness| h.daemon.status()["draft"]["text"].clone();
        {
            let mut inner = h.daemon.inner.lock().unwrap();
            inner.draft.push(DraftEntry::Text {
                tag: Some(Tag::new("prose")),
                raw: "One two. Three four".to_string(),
                separator: "\n\n".to_string(),
            });
        }
        h.daemon.command("draft.delete_word", Map::new());
        assert_eq!(draft(&h), json!("One two. Three\n\n"));
        h.daemon.command("draft.delete_sentence", Map::new());
        assert_eq!(draft(&h), json!("One two.\n\n"));
        h.daemon.command("draft.undo", Map::new());
        assert_eq!(draft(&h), json!("One two. Three\n\n"));
        h.daemon.command("draft.delete_char", Map::new());
        assert_eq!(draft(&h), json!("One two. Thre\n\n"));
        h.daemon.command("draft.undo", Map::new());
        h.daemon.command("draft.delete_word", json!({"count": "2"}).as_object().unwrap().clone());
        assert_eq!(draft(&h), json!("One\n\n"));
        h.daemon.command("draft.accept", Map::new());
        assert_eq!(draft(&h), json!(""));
        assert_eq!(h.rendered(), "One\n\n");
        assert!(h.log_contains("draft accepted"));
        {
            let mut inner = h.daemon.inner.lock().unwrap();
            inner.draft.push(DraftEntry::Text {
                tag: None,
                raw: "gone".to_string(),
                separator: " ".to_string(),
            });
        }
        h.daemon.command("draft.discard", Map::new());
        assert_eq!(draft(&h), json!(""));
    }

    #[test]
    fn draft_formats_tags_and_reformats_after_edit() {
        let h = make_with(OutputMode::Draft, Vec::new(), |_| {});
        h.daemon.tag("thought");
        h.start();
        h.capture.emit(8000);
        h.stt.update("idea");
        h.daemon.session_toggle();
        h.stt.final_text("idea");
        assert_eq!(h.rendered(), "*idea*\n\n");
        assert_eq!(h.daemon.status()["draft"]["text"], json!(""));
        h.start();
        {
            let mut inner = h.daemon.inner.lock().unwrap();
            inner.draft.push(DraftEntry::Text {
                tag: Some(Tag::new("thought")),
                raw: "edit me".to_string(),
                separator: "\n\n".to_string(),
            });
        }
        h.daemon.command("draft.delete_word", Map::new());
        assert_eq!(h.daemon.status()["draft"]["text"], json!("*edit*\n\n"));
        h.daemon.command("draft.delete_word", Map::new());
        assert_eq!(h.daemon.status()["draft"]["text"], json!(""));
    }

    #[test]
    fn draft_live_commands_use_bundled_plugins() {
        let flow = make_plugin_flow(&[], |config| {
            config.output_mode = OutputMode::Draft;
            config.plugins = vec![
                "dictation".to_string(),
                "markdown".to_string(),
                "commands".to_string(),
            ];
        });
        flow.daemon.session_toggle();
        flow.capture.emit(8000);
        for chunk in [
            "paragraph",
            "paragraph vex",
            "paragraph vex paragraph",
            "paragraph vex paragraph vex",
            "paragraph vex paragraph vex comment",
            "paragraph vex paragraph vex comment test",
        ] {
            flow.stt.update(chunk);
            flow.capture.emit(8000);
            assert!(flow.dispatcher.drain(Duration::from_secs(2)));
        }
        let status = flow.daemon.status();
        let draft = status["draft"]["text"].as_str().unwrap_or("");
        let preview = status["draft"]["preview"].as_str().unwrap_or("");
        assert_eq!(draft, "paragraph\n\n", "status={status}");
        assert_eq!(preview, "<!-- test", "status={status}");
        flow.daemon.session_toggle();
        flow.stt.final_text("paragraph vex paragraph vex comment test");
        assert!(flow.dispatcher.drain(Duration::from_secs(2)));
        assert_eq!(flow.daemon.status()["state"], json!("idle"));
    }

    #[test]
    fn draft_marker_goes_into_draft_not_helix() {
        let flow = make_plugin_flow(&[], |config| {
            config.output_mode = OutputMode::Draft;
            config.plugins = vec![
                "dictation".to_string(),
                "markdown".to_string(),
                "commands".to_string(),
            ];
        });
        flow.daemon.session_toggle();
        flow.capture.emit(8000);
        flow.stt.update("alpha");
        flow.capture.emit(8000);
        flow.stt.update("alpha vex mark");
        flow.capture.emit(8000);
        assert!(flow.dispatcher.drain(Duration::from_secs(2)));
        flow.capture.emit(8000);
        flow.stt.update("alpha vex mark beta");
        flow.capture.emit(8000);
        assert!(flow.dispatcher.drain(Duration::from_secs(2)));
        let status = flow.daemon.status();
        let draft = status["draft"]["text"].as_str().unwrap_or("");
        let preview = status["draft"]["preview"].as_str().unwrap_or("");
        eprintln!("marker draft status: {status}");
        assert!(draft.contains("[M1] "), "status={status}");
        assert!(preview.contains("beta"), "status={status}");
        flow.daemon.session_toggle();
        flow.stt.final_text("alpha vex mark beta");
        assert!(flow.dispatcher.drain(Duration::from_secs(2)));
    }

    #[test]
    fn draft_voice_delete_and_undo_edit_active_segment() {
        let flow = make_plugin_flow(&[], |config| {
            config.output_mode = OutputMode::Draft;
            config.plugins = vec![
                "dictation".to_string(),
                "markdown".to_string(),
                "commands".to_string(),
            ];
        });
        flow.daemon.session_toggle();
        flow.capture.emit(8000);
        for chunk in [
            "alpha",
            "alpha beta",
            "alpha beta gamma",
            "alpha beta gamma vex",
            "alpha beta gamma vex delete",
            "alpha beta gamma vex delete last",
            "alpha beta gamma vex delete last word",
        ] {
            flow.stt.update(chunk);
            flow.capture.emit(8000);
            assert!(flow.dispatcher.drain(Duration::from_secs(2)));
        }
        let preview = |flow: &PluginFlow| {
            flow.daemon.status()["draft"]["preview"]
                .as_str()
                .unwrap_or("")
                .to_string()
        };
        assert_eq!(preview(&flow), "alpha beta", "after delete last word");
        for chunk in [
            "alpha beta gamma vex delete last word vex",
            "alpha beta gamma vex delete last word vex delete",
            "alpha beta gamma vex delete last word vex delete last",
            "alpha beta gamma vex delete last word vex delete last two",
            "alpha beta gamma vex delete last word vex delete last two words",
        ] {
            flow.stt.update(chunk);
            flow.capture.emit(8000);
            assert!(flow.dispatcher.drain(Duration::from_secs(2)));
        }
        assert_eq!(preview(&flow), "", "after delete last two words");
        for chunk in [
            "alpha beta gamma vex delete last word vex delete last two words vex",
            "alpha beta gamma vex delete last word vex delete last two words vex undo",
            "alpha beta gamma vex delete last word vex delete last two words vex undo last",
        ] {
            flow.stt.update(chunk);
            flow.capture.emit(8000);
            assert!(flow.dispatcher.drain(Duration::from_secs(2)));
        }
        assert_eq!(preview(&flow), "alpha beta", "after undo last");
        flow.daemon.session_toggle();
        flow.stt.final_text("alpha beta");
        assert!(flow.dispatcher.drain(Duration::from_secs(2)));
    }

    #[test]
    fn draft_paragraph_segment_all_and_active_edits() {
        let h = make_with(OutputMode::Draft, Vec::new(), |_| {});
        h.start();
        h.capture.emit(8000);
        {
            let mut inner = h.daemon.inner.lock().unwrap();
            inner.draft.push(DraftEntry::Text {
                tag: Some(Tag::new("prose")),
                raw: "one".to_string(),
                separator: " ".to_string(),
            });
            inner.draft.push(DraftEntry::Text {
                tag: Some(Tag::new("prose")),
                raw: "two".to_string(),
                separator: "\n\n".to_string(),
            });
            inner.draft.push(DraftEntry::Text {
                tag: Some(Tag::new("prose")),
                raw: "three".to_string(),
                separator: " ".to_string(),
            });
            let segment = inner.segment.as_mut().unwrap();
            segment.output.set_raw_for_draft("four five");
        }
        let status = h.daemon.status();
        assert_eq!(status["draft"]["text"], json!("one two\n\nthree "));
        assert_eq!(status["draft"]["preview"], json!("four five"));

        // Delete a word from the active segment.
        h.daemon.command("draft.delete_word", Map::new());
        assert_eq!(h.daemon.status()["draft"]["preview"], json!("four"));

        // Undo restores active text, then delete the whole last paragraph.
        h.daemon.command("draft.undo", Map::new());
        assert_eq!(h.daemon.status()["draft"]["preview"], json!("four five"));
        h.daemon.command("draft.delete_paragraph", Map::new());
        assert_eq!(h.daemon.status()["draft"]["text"], json!("one two\n\n"));
        assert_eq!(h.daemon.status()["draft"]["preview"], json!(""));

        // Delete the final paragraph-ending entry.
        h.daemon.command("draft.delete_paragraph", Map::new());
        assert_eq!(h.daemon.status()["draft"]["text"], json!("one "));

        // Delete the last segment entry, then everything.
        h.daemon.command("draft.delete_segment", Map::new());
        assert_eq!(h.daemon.status()["draft"]["text"], json!(""));
        {
            let mut inner = h.daemon.inner.lock().unwrap();
            inner.draft.push(DraftEntry::Literal {
                text: "[M1] ".to_string(),
            });
            inner.segment.as_mut().unwrap().output.set_raw_for_draft("tail");
        }
        assert_eq!(h.daemon.status()["draft"]["text"], json!("[M1] "));
        assert_eq!(h.daemon.status()["draft"]["preview"], json!("tail"));
        h.daemon.command("draft.delete_all", Map::new());
        assert_eq!(h.daemon.status()["draft"]["text"], json!(""));
        assert_eq!(h.daemon.status()["draft"]["preview"], json!(""));
    }

    #[test]
    fn draft_final_revision_applies_only_to_untouched_segment() {
        let h = make_with(OutputMode::Draft, Vec::new(), |_| {});
        h.start();
        h.capture.emit(8000);
        h.stt.update("hello");
        h.daemon.session_toggle();
        h.stt.final_text("Hello world.");
        assert_eq!(h.rendered(), "Hello world.\n\n");
        assert!(h.log_contains("draft final pass applied"));

        let touched = make_with(OutputMode::Draft, Vec::new(), |_| {});
        touched.start();
        touched.capture.emit(8000);
        touched.stt.update("hello");
        {
            let mut inner = touched.daemon.inner.lock().unwrap();
            inner.segment.as_mut().unwrap().transformer_touched = true;
        }
        touched.daemon.session_toggle();
        touched.stt.final_text("Hello world.");
        assert_eq!(touched.rendered(), "hello\n\n");
        assert!(touched.log_contains("draft final revision kept live text"));
    }
}
