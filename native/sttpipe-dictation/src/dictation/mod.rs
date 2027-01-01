use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, RwLock, Weak};

use serde_json::{json, Map, Value};
use sttpipe_core::capture::Capture;
use sttpipe_core::engine::{CoreEngine, EngineConfig, EngineEvent, EngineSink};
use sttpipe_core::stt::{SttBackend, SttProcess};

use crate::display::DisplayStore;
use crate::formatting::{Formatter, Tag};
use crate::output::SegmentOutput;
use crate::pipeline::TextPipeline;
use crate::stream::{Action, CoreSink, ErrorSource};
use crate::timeline::Timeline;
use crate::tokens::Token;

mod actions;
mod commands;
mod draft;
mod emission;
mod engine_events;
mod session;

#[cfg(test)]
mod tests;

pub fn value_map(pairs: Vec<(&str, Value)>) -> Map<String, Value> {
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

fn status_fields(
    state: &str,
    tag: &Option<Tag>,
    input_level: f32,
    display: &DisplayStore,
    error: Option<&str>,
    output_mode: OutputMode,
    tentative: &str,
) -> Map<String, Value> {
    let level = ((input_level as f64) * 1000.0).round() / 1000.0;
    let mut status = Map::new();
    status.insert("state".to_string(), Value::String(state.to_string()));
    status.insert("tag".to_string(), tag_value(tag));
    status.insert("input_level".to_string(), json!(level));
    status.insert(
        "output_mode".to_string(),
        Value::String(output_mode.as_str().to_string()),
    );
    status.insert(
        "tentative".to_string(),
        Value::String(tentative.to_string()),
    );
    status.insert("display".to_string(), Value::Object(display.payload()));
    if let Some(error) = error {
        status.insert("error".to_string(), Value::String(error.to_string()));
    }
    status
}

pub type LogFn = Arc<dyn Fn(&str) + Send + Sync>;

pub const IDLE: &str = "idle";
pub const RECORDING: &str = "recording";
pub const LEVEL_FLOOR_DBFS: f64 = -60.0;
pub const LEVEL_CEILING_DBFS: f64 = -6.0;
pub const LEVEL_ATTACK: f32 = 0.5;
pub const LEVEL_RELEASE: f32 = 0.15;
/// Window in 16 kHz samples within which a committed token counts as speaking.
pub const SPEECH_WINDOW_SAMPLES: i64 = 16_000;

/// Destination for tokens recorded alongside the timeline.
pub trait TokenPublisher: Send + Sync {
    fn publish_token(&self, token: &Token);
}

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
    output_mode: OutputMode,
    tentative: String,
    sample: i64,
    last_activity_sample: i64,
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
pub enum ControlAction {
    Start(u64),
    Stop(u64),
}

pub(crate) struct ControlQueue {
    sender: Mutex<Option<std::sync::mpsc::Sender<ControlAction>>>,
    handle: Mutex<Option<std::thread::JoinHandle<()>>>,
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
    hub: Option<Arc<dyn TokenPublisher>>,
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
    last_activity_sample: i64,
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
    #[allow(clippy::too_many_arguments)]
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
    pub fn build(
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
            output_mode: config.output_mode,
            tentative: String::new(),
            sample: 0,
            last_activity_sample: 0,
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
            last_activity_sample: 0,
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

    fn engine(&self) -> Arc<CoreEngine> {
        self.engine.get().expect("engine not initialized").clone()
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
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
        snapshot.output_mode = self.config.output_mode;
        snapshot.tentative = self.tentative.clone();
        snapshot.sample = self.sample;
        snapshot.last_activity_sample = self.last_activity_sample;
    }

    fn reply(&self, ok: bool, error: Option<&str>, extra: Map<String, Value>) -> Value {
        let mut reply = status_fields(
            &self.state,
            &self.tag,
            self.input_level,
            &self.display,
            error.or(self.error.as_deref()),
            self.config.output_mode,
            &self.tentative,
        );
        reply.insert("ok".to_string(), Value::Bool(ok));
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
        for (key, value) in extra {
            reply.insert(key, value);
        }
        Value::Object(reply)
    }
}
