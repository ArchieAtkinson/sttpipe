use crate::capture::{
    frame_level, frame_samples, AudioFrame, Capture, BYTES_PER_SAMPLE, SAMPLE_RATE,
};
use crate::formatting::Tag;
use crate::markers::MarkerStore;
use crate::output::SegmentOutput;
use crate::pipeline::TextPipeline;
use crate::stt::{SttCallbacks, SttProcess};
use crate::stream::{Action, CoreSink, ErrorSource, Event, OutputOp};
use crate::timeline::Timeline;
use crate::tokens::{SttToken, Token, TokenBuilder};
use serde_json::{json, Map, Value};
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

fn value_map(pairs: Vec<(&str, Value)>) -> Map<String, Value> {
    let mut map = Map::new();
    for (key, value) in pairs {
        map.insert(key.to_string(), value);
    }
    map
}

fn error_data(message: &str, source: ErrorSource) -> Map<String, Value> {
    value_map(vec![
        ("message", Value::String(message.to_string())),
        ("source", serde_json::to_value(source).unwrap()),
    ])
}

pub type LogFn = Arc<dyn Fn(&str) + Send + Sync>;

pub const IDLE: &str = "idle";
pub const RECORDING: &str = "recording";
pub const LEVEL_FLOOR_DBFS: f64 = -60.0;
pub const LEVEL_CEILING_DBFS: f64 = -6.0;
pub const LEVEL_ATTACK: f32 = 0.5;
pub const LEVEL_RELEASE: f32 = 0.15;
pub const MAX_UNSENT_FRAMES: usize = 375;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SttStreamMode {
    CacheAware,
    Buffered,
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
    pub live_typing: bool,
    pub markers_path: PathBuf,
}

pub trait SttBackend: Send {
    fn start(&mut self, callbacks: SttCallbacks) -> io::Result<()>;
    fn begin(&self, segment: u64, stream: Value);
    fn feed(&self, segment: u64, samples: &[u8]);
    fn end(&self, segment: u64);
    fn cancel(&self, segment: u64);
    fn close(&mut self);
}

impl SttBackend for SttProcess {
    fn start(&mut self, callbacks: SttCallbacks) -> io::Result<()> {
        SttProcess::start(self, callbacks)
    }
    fn begin(&self, segment: u64, stream: Value) {
        SttProcess::begin(self, segment, stream)
    }
    fn feed(&self, segment: u64, samples: &[u8]) {
        SttProcess::feed(self, segment, samples)
    }
    fn end(&self, segment: u64) {
        SttProcess::end(self, segment)
    }
    fn cancel(&self, segment: u64) {
        SttProcess::cancel(self, segment)
    }
    fn close(&mut self) {
        SttProcess::close(self)
    }
}

struct ClosedStt;

impl SttBackend for ClosedStt {
    fn start(&mut self, _callbacks: SttCallbacks) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Other,
            "daemon is closed",
        ))
    }
    fn begin(&self, _segment: u64, _stream: Value) {}
    fn feed(&self, _segment: u64, _samples: &[u8]) {}
    fn end(&self, _segment: u64) {}
    fn cancel(&self, _segment: u64) {}
    fn close(&mut self) {}
}

#[derive(Clone)]
struct Boundary {
    at_sample: i64,
    next_tag: Option<crate::formatting::Tag>,
    paragraph_end: bool,
    marker: Option<u32>,
}

struct Segment {
    id: u64,
    tag: crate::formatting::Tag,
    output: crate::output::SegmentOutput,
    token_builder: crate::tokens::TokenBuilder,
    raw_fed: String,
    ending: bool,
}

pub struct Daemon {
    inner: Mutex<Inner>,
}

struct Inner {
    config: CoreConfig,
    capture: Box<dyn Capture>,
    stt: Box<dyn SttBackend>,
    stt_factory: Box<dyn Fn() -> Box<dyn SttBackend> + Send>,
    pipeline: TextPipeline,
    sink: Arc<dyn CoreSink>,
    markers: MarkerStore,
    now: Arc<dyn Fn() -> String + Send + Sync>,
    log: LogFn,
    self_ref: Weak<Daemon>,
    closed: bool,
    timeline: Timeline,
    state: String,
    tag: crate::formatting::Tag,
    stt_started: bool,
    stt_error: Option<String>,
    segment: Option<Segment>,
    next_segment_id: u64,
    next_boundary: Option<Boundary>,
    pending_boundaries: std::collections::VecDeque<Boundary>,
    queued_audio: std::collections::VecDeque<AudioFrame>,
    feed_buffer: Vec<u8>,
    segment_sent_until: i64,
    captured_samples: i64,
    accepting_audio: bool,
    stopping: bool,
    input_level: f32,
}

impl Daemon {
    pub fn new(
        config: CoreConfig,
        capture: Box<dyn Capture>,
        stt: SttProcess,
        stt_factory: Box<dyn Fn() -> SttProcess + Send>,
        transformers: TextPipeline,
        sink: Arc<dyn CoreSink>,
        markers: MarkerStore,
        now: Arc<dyn Fn() -> String + Send + Sync>,
        log: LogFn,
    ) -> Arc<Self> {
        let factory: Box<dyn Fn() -> Box<dyn SttBackend> + Send> =
            Box::new(move || Box::new(stt_factory()));
        Self::build(
            config,
            capture,
            Box::new(stt),
            factory,
            transformers,
            sink,
            markers,
            now,
            log,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        config: CoreConfig,
        capture: Box<dyn Capture>,
        stt: Box<dyn SttBackend>,
        stt_factory: Box<dyn Fn() -> Box<dyn SttBackend> + Send>,
        pipeline: TextPipeline,
        sink: Arc<dyn CoreSink>,
        markers: MarkerStore,
        now: Arc<dyn Fn() -> String + Send + Sync>,
        log: LogFn,
    ) -> Arc<Self> {
        let tag = crate::formatting::Tag::Prose;
        let inner = Inner {
            config,
            capture,
            stt,
            stt_factory,
            pipeline,
            sink,
            markers,
            now,
            log,
            self_ref: Weak::new(),
            closed: false,
            timeline: Timeline::new(),
            state: IDLE.to_string(),
            tag,
            stt_started: false,
            stt_error: None,
            segment: None,
            next_segment_id: 0,
            next_boundary: None,
            pending_boundaries: std::collections::VecDeque::new(),
            queued_audio: std::collections::VecDeque::new(),
            feed_buffer: Vec::new(),
            segment_sent_until: 0,
            captured_samples: 0,
            accepting_audio: false,
            stopping: false,
            input_level: 0.0,
        };
        let daemon = Arc::new(Daemon {
            inner: Mutex::new(inner),
        });
        daemon.inner.lock().unwrap().self_ref = Arc::downgrade(&daemon);
        daemon
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn prepare(&self) {
        let mut inner = self.lock();
        if let Err(error) = inner.ensure_stt() {
            inner.stt_error = Some(error.clone());
            (inner.log)(&format!("stt worker failed to start: {error}"));
        }
    }

    pub fn close(&self) {
        let mut inner = self.lock();
        inner.closed = true;
        inner.stop_capture();
        inner.accepting_audio = false;
        // Close the STT process after releasing the daemon lock: its reader
        // thread invokes callbacks that lock the daemon.
        let mut stt = std::mem::replace(&mut inner.stt, Box::new(ClosedStt));
        drop(inner);
        stt.close();
    }

    pub fn status(&self) -> Value {
        let inner = self.lock();
        inner.reply(true, None, Map::new())
    }

    pub fn session_toggle(&self) -> Value {
        let mut inner = self.lock();
        match inner.session_toggle_inner() {
            Ok(reply) => reply,
            Err((message, source)) => inner.fail(&message, source),
        }
    }

    pub fn end_paragraph(&self) -> Value {
        let mut inner = self.lock();
        match inner.end_paragraph_inner() {
            Ok(reply) => reply,
            Err((message, source)) => inner.fail(&message, source),
        }
    }

    pub fn tag(&self, name: &str) -> Value {
        let mut inner = self.lock();
        match inner.tag_inner(name) {
            Ok(reply) => reply,
            Err((message, source)) => inner.fail(&message, source),
        }
    }

    pub fn marker(&self) -> Value {
        let mut inner = self.lock();
        match inner.marker_inner() {
            Ok(reply) => reply,
            Err((message, source)) => inner.fail(&message, source),
        }
    }

    pub fn apply_actions(&self, actions: Vec<Action>) {
        let mut inner = self.lock();
        if inner.closed {
            return;
        }
        if let Err((message, source)) = inner.apply_actions_inner(actions) {
            inner.fail(&message, source);
        }
    }

    pub fn fatal_plugin_failure(&self, message: String) {
        let mut inner = self.lock();
        inner.fail(&message, ErrorSource::Plugin);
    }
}

impl Inner {
    fn reply(&self, ok: bool, error: Option<&str>, extra: Map<String, Value>) -> Value {
        let mut reply = Map::new();
        reply.insert("ok".to_string(), Value::Bool(ok));
        reply.insert("state".to_string(), Value::String(self.state.clone()));
        reply.insert(
            "tag".to_string(),
            Value::String(self.tag.as_str().to_string()),
        );
        let level = ((self.input_level as f64) * 1000.0).round() / 1000.0;
        reply.insert("input_level".to_string(), json!(level));
        if let Some(error) = error {
            reply.insert("error".to_string(), Value::String(error.to_string()));
        }
        for (key, value) in extra {
            reply.insert(key, value);
        }
        Value::Object(reply)
    }

    fn emit_event(&mut self, name: &str, at_sample: i64, data: Map<String, Value>) {
        self.timeline.event(name, at_sample, data.clone());
        let timeline = self.timeline.payload();
        let event = Event::lifecycle(name, at_sample, self.state.clone(), self.tag, data, timeline);
        self.sink.event(event);
    }

    fn stream_spec(&self) -> Value {
        match self.config.stt_stream_mode {
            SttStreamMode::CacheAware => {
                json!({"mode": "cache_aware", "att_right": self.config.stt_att_right})
            }
            SttStreamMode::Buffered => json!({
                "mode": "buffered",
                "left_ms": self.config.stt_left_ms,
                "chunk_ms": self.config.stt_chunk_ms,
                "right_ms": self.config.stt_right_ms,
            }),
        }
    }

    fn emit_append(&mut self, segment: Option<u64>, text: &str) {
        if text.is_empty() {
            return;
        }
        self.sink.output(OutputOp::Append {
            segment,
            text: text.to_string(),
        });
    }

    fn emit_token_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let Some(segment) = self.segment.as_mut() else {
            return;
        };
        let id = segment.id;
        let formatted = segment.output.feed(text);
        if !formatted.is_empty() {
            self.emit_append(Some(id), &formatted);
        }
    }

    fn process_tokens(&mut self, tokens: Vec<Token>) -> Result<(), (String, ErrorSource)> {
        for token in tokens {
            let (out, actions) = self.pipeline.feed(token);
            for emitted in out {
                self.emit_token_text(&emitted.text);
            }
            if !actions.is_empty() {
                self.apply_actions_inner(actions)?;
            }
        }
        Ok(())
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
                        self.emit_token_text(&text);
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
                self.sink.output(OutputOp::Command {
                    name,
                    args: Value::Object(args),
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
                    self.emit_append(Some(id), &retype);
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
                let Some(tag) = Tag::parse(&name) else {
                    (self.log)(&format!(
                        "plugin trigger tag ignored: unknown tag: {:?}",
                        name
                    ));
                    return Ok(());
                };
                self.tag_inner(tag.as_str())?;
            }
            "marker" => {
                self.marker_inner()?;
            }
            "end-paragraph" => {
                self.end_paragraph_inner()?;
            }
            "session-toggle" => {
                self.session_toggle_inner()?;
            }
            other => {
                (self.log)(&format!("unknown plugin trigger command: {:?}", other));
            }
        }
        Ok(())
    }

    fn session_toggle_inner(&mut self) -> Result<Value, (String, ErrorSource)> {
        if self.state == IDLE {
            if let Err(error) = self.ensure_stt() {
                self.stt_error = Some(error.clone());
                return Err((error, ErrorSource::Stt));
            }
            self.queued_audio.clear();
            self.feed_buffer.clear();
            self.pending_boundaries.clear();
            self.next_boundary = None;
            self.stopping = false;
            self.captured_samples = 0;
            self.segment_sent_until = 0;
            let id = self.next_segment_id;
            self.next_segment_id += 1;
            let tag = self.tag;
            self.segment = Some(Segment {
                id,
                tag,
                output: SegmentOutput::new(tag),
                token_builder: TokenBuilder::new(id, tag, 0),
                raw_fed: String::new(),
                ending: false,
            });
            self.state = RECORDING.to_string();
            self.input_level = 0.0;
            self.stt.begin(id, self.stream_spec());
            if let Err(error) = self.start_capture() {
                return Err((error, ErrorSource::Capture));
            }
            let data = value_map(vec![("tag", json!(self.tag.as_str()))]);
            self.emit_event("session_start", 0, data);
            let data = value_map(vec![("action", json!("start"))]);
            self.emit_event("session_toggle", 0, data);
            (self.log)(&format!("session started tag={}", self.tag.as_str()));
            return Ok(self.reply(true, None, Map::new()));
        }
        if self.state == RECORDING && !self.stopping {
            self.stopping = true;
            self.input_level = 0.0;
            let at = self.captured_samples;
            let data = value_map(vec![("action", json!("stop"))]);
            self.emit_event("session_toggle", at, data);
            self.add_boundary(Boundary {
                at_sample: at,
                next_tag: None,
                paragraph_end: true,
                marker: None,
            });
            self.stop_capture();
            (self.log)("session stop requested");
        }
        Ok(self.reply(true, None, Map::new()))
    }

    fn end_paragraph_inner(&mut self) -> Result<Value, (String, ErrorSource)> {
        if self.state != RECORDING || self.stopping {
            return Ok(self.reply(true, None, Map::new()));
        }
        let at = self.captured_samples;
        self.emit_event("end_paragraph", at, Map::new());
        self.tag = Tag::Prose;
        self.add_boundary(Boundary {
            at_sample: at,
            next_tag: Some(Tag::Prose),
            paragraph_end: true,
            marker: None,
        });
        Ok(self.reply(true, None, Map::new()))
    }

    fn tag_inner(&mut self, name: &str) -> Result<Value, (String, ErrorSource)> {
        let Some(new_tag) = Tag::parse(name) else {
            return Err((
                format!("unknown tag: {:?}", name),
                ErrorSource::Plugin,
            ));
        };
        if self.state != RECORDING {
            if new_tag != self.tag {
                self.tag = new_tag;
                let data = value_map(vec![("name", json!(name))]);
                self.emit_event("tag", 0, data);
            }
            return Ok(self.reply(true, None, Map::new()));
        }
        if self.stopping || new_tag == self.tag {
            return Ok(self.reply(true, None, Map::new()));
        }
        self.tag = new_tag;
        let at = self.captured_samples;
        let data = value_map(vec![("name", json!(name))]);
        self.emit_event("tag", at, data);
        self.add_boundary(Boundary {
            at_sample: at,
            next_tag: Some(new_tag),
            paragraph_end: false,
            marker: None,
        });
        Ok(self.reply(true, None, Map::new()))
    }

    fn marker_inner(&mut self) -> Result<Value, (String, ErrorSource)> {
        if self.state != RECORDING {
            let number = self.markers.next_number();
            let data = value_map(vec![("number", json!(number))]);
            self.emit_event("marker", 0, data);
            let tag = self.tag;
            self.write_marker(number, tag, "")?;
            (self.log)(&format!("marker M{number} written while idle"));
            let mut extra = Map::new();
            extra.insert("marker".to_string(), json!(number));
            return Ok(self.reply(true, None, extra));
        }
        if self.stopping {
            return Ok(self.reply(true, None, Map::new()));
        }
        let number = self.markers.next_number();
        let at = self.captured_samples;
        let data = value_map(vec![("number", json!(number))]);
        self.emit_event("marker", at, data);
        let tag = self.tag;
        self.add_boundary(Boundary {
            at_sample: at,
            next_tag: Some(tag),
            paragraph_end: false,
            marker: Some(number),
        });
        (self.log)(&format!("marker M{number} queued at sample {at}"));
        let mut extra = Map::new();
        extra.insert("marker".to_string(), json!(number));
        Ok(self.reply(true, None, extra))
    }

    fn add_boundary(&mut self, boundary: Boundary) {
        if self.segment.is_none() {
            return;
        }
        if self.next_boundary.is_none() {
            self.next_boundary = Some(boundary);
        } else {
            self.pending_boundaries.push_back(boundary);
        }
        self.pump();
    }

    fn ensure_stt(&mut self) -> Result<(), String> {
        if let Some(previous) = self.stt_error.clone() {
            (self.log)(&format!("restarting stt worker after: {previous}"));
            self.stt.close();
            self.stt = (self.stt_factory)();
            self.stt_started = false;
            self.stt_error = None;
        }
        if !self.stt_started {
            self.start_stt_callbacks()?;
            self.stt_started = true;
        }
        Ok(())
    }

    fn start_stt_callbacks(&mut self) -> Result<(), String> {
        let weak = self.self_ref.clone();
        let weak_update = weak.clone();
        let on_update: Arc<dyn Fn(u64, String, String, Vec<SttToken>) + Send + Sync> = Arc::new(
            move |segment_id, committed, _tentative, tokens| {
                let Some(daemon) = weak_update.upgrade() else {
                    return;
                };
                let mut inner = daemon.lock();
                if let Err((message, source)) = inner.update_inner(segment_id, committed, tokens)
                {
                    inner.fail(&message, source);
                }
            },
        );
        let weak_final = weak.clone();
        let on_final: Arc<dyn Fn(u64, String, Vec<SttToken>) + Send + Sync> =
            Arc::new(move |segment_id, text, tokens| {
                let Some(daemon) = weak_final.upgrade() else {
                    return;
                };
                let mut inner = daemon.lock();
                if let Err((message, source)) = inner.on_final_inner(segment_id, &text, &tokens) {
                    inner.fail(&message, source);
                }
            });
        let weak_error = weak.clone();
        let on_error: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |message| {
            let Some(daemon) = weak_error.upgrade() else {
                return;
            };
            let mut inner = daemon.lock();
            inner.on_stt_error(message);
        });
        let weak_ready = weak;
        let on_ready: Option<Arc<dyn Fn() + Send + Sync>> = Some(Arc::new(move || {
            let Some(daemon) = weak_ready.upgrade() else {
                return;
            };
            let inner = daemon.lock();
            (inner.log)("stt worker ready");
        }));
        let callbacks = SttCallbacks {
            on_update,
            on_final,
            on_error,
            on_ready,
        };
        self.stt.start(callbacks).map_err(|error| error.to_string())
    }

    fn start_capture(&mut self) -> Result<(), String> {
        self.accepting_audio = true;
        let weak = self.self_ref.clone();
        let on_frame = Box::new(move |frame: AudioFrame| {
            let Some(daemon) = weak.upgrade() else {
                return;
            };
            let mut inner = daemon.lock();
            if let Err(message) = inner.on_frame(frame) {
                inner.fail(&message, ErrorSource::Capture);
            }
        });
        let weak_error = self.self_ref.clone();
        let on_error = Box::new(move |message: String| {
            let Some(daemon) = weak_error.upgrade() else {
                return;
            };
            let mut inner = daemon.lock();
            if inner.state == RECORDING {
                inner.fail(&message, ErrorSource::Capture);
            }
        });
        self.capture
            .start(on_frame, on_error)
            .map_err(|error| error.to_string())
    }

    fn stop_capture(&mut self) {
        self.accepting_audio = false;
        self.capture.stop();
    }

    fn on_frame(&mut self, frame: AudioFrame) -> Result<(), String> {
        if !self.accepting_audio || self.state != RECORDING || self.stopping {
            return Ok(());
        }
        if self.segment.is_none() {
            return Ok(());
        }
        let target = frame_level(&frame.samples);
        let alpha = if target > self.input_level {
            LEVEL_ATTACK
        } else {
            LEVEL_RELEASE
        };
        self.input_level += alpha * (target - self.input_level);
        if target == 0.0 && self.input_level < 0.02 {
            self.input_level = 0.0;
        }
        self.captured_samples = self.captured_samples.max(frame.end_sample());
        self.queued_audio.push_back(frame);
        if self.queued_audio.len() > MAX_UNSENT_FRAMES {
            return Err(
                "more than 30 s of audio is waiting for segment finals; stopping".to_string(),
            );
        }
        self.pump();
        Ok(())
    }

    fn on_stt_error(&mut self, message: String) {
        self.stt_error = Some(message.clone());
        if self.state == RECORDING {
            self.fail(&message, ErrorSource::Stt);
        } else {
            (self.log)(&format!("stt worker error: {message}"));
            let at = self.captured_samples;
            self.emit_event("error", at, error_data(&message, ErrorSource::Stt));
        }
    }

    fn update_inner(
        &mut self,
        segment_id: u64,
        committed: String,
        tokens: Vec<SttToken>,
    ) -> Result<(), (String, ErrorSource)> {
        match self.segment.as_ref() {
            Some(segment) if segment.id == segment_id => {}
            _ => return Ok(()),
        }
        if !self.config.live_typing {
            return Ok(());
        }
        let raw_fed = self.segment.as_ref().unwrap().raw_fed.clone();
        if !committed.starts_with(&raw_fed) {
            (self.log)(&format!(
                "ignoring non-append committed text for segment {segment_id}"
            ));
            return Ok(());
        }
        let delta = committed[raw_fed.len()..].to_string();
        self.segment.as_mut().unwrap().raw_fed = committed;
        if !delta.is_empty() {
            let sent_until = self.segment_sent_until;
            let derived = {
                let segment = self.segment.as_mut().unwrap();
                segment.token_builder.feed(&delta, &tokens, sent_until)
            };
            for token in &derived {
                self.timeline.token(token.clone());
            }
            self.process_tokens(derived)?;
        }
        Ok(())
    }

    fn on_final_inner(
        &mut self,
        segment_id: u64,
        text: &str,
        tokens: &[SttToken],
    ) -> Result<(), (String, ErrorSource)> {
        let (seg_id, seg_tag) = match self.segment.as_ref() {
            Some(segment) if segment.id == segment_id => (segment.id, segment.tag),
            _ => {
                (self.log)(&format!(
                    "ignoring final text for stale segment {segment_id}"
                ));
                return Ok(());
            }
        };
        let Some(boundary) = self.next_boundary.clone() else {
            (self.log)(&format!(
                "segment {segment_id} finalized without a boundary"
            ));
            return Ok(());
        };
        let mut output = self.complete_segment(text, tokens, &boundary)?;
        let data = value_map(vec![
            ("segment", json!(seg_id)),
            ("tag", json!(seg_tag.as_str())),
            ("text", json!(text)),
            ("marker", json!(boundary.marker)),
            ("next_tag", json!(boundary.next_tag.map(|tag| tag.as_str()))),
        ]);
        self.emit_event("segment_final", boundary.at_sample, data);
        let content = self
            .segment
            .as_ref()
            .map(|segment| segment.output.content())
            .unwrap_or(false);
        if content {
            if boundary.paragraph_end {
                output.push_str("\n\n");
            } else {
                output.push(' ');
            }
        }
        self.emit_append(Some(seg_id), &output);
        if let Some(marker) = boundary.marker {
            self.write_marker(marker, seg_tag, text)?;
        }
        self.segment = None;
        if boundary.next_tag.is_none() {
            self.state = IDLE.to_string();
            self.tag = Tag::Prose;
            self.input_level = 0.0;
            self.next_boundary = None;
            self.pending_boundaries.clear();
            self.feed_buffer.clear();
            self.queued_audio.clear();
            self.stopping = false;
            self.accepting_audio = false;
            let data = value_map(vec![("tag", json!(seg_tag.as_str()))]);
            self.emit_event("session_stop", boundary.at_sample, data);
            (self.log)(&format!(
                "segment {seg_id} committed; session stopped"
            ));
            return Ok(());
        }
        let next_tag = boundary.next_tag.unwrap();
        self.tag = next_tag;
        let new_id = self.next_segment_id;
        self.next_segment_id += 1;
        let start = boundary.at_sample;
        self.segment = Some(Segment {
            id: new_id,
            tag: next_tag,
            output: SegmentOutput::new(next_tag),
            token_builder: TokenBuilder::new(new_id, next_tag, start),
            raw_fed: String::new(),
            ending: false,
        });
        self.segment_sent_until = start;
        self.stt.begin(new_id, self.stream_spec());
        self.next_boundary = self.pending_boundaries.pop_front();
        (self.log)(&format!(
            "segment {seg_id} committed under tag={}; next tag={}",
            seg_tag.as_str(),
            self.tag.as_str()
        ));
        self.pump();
        Ok(())
    }

    fn complete_segment(
        &mut self,
        final_text: &str,
        final_tokens: &[SttToken],
        boundary: &Boundary,
    ) -> Result<String, (String, ErrorSource)> {
        let seg_id = self.segment.as_ref().unwrap().id;
        let raw_fed = self.segment.as_ref().unwrap().raw_fed.clone();
        let mut delta = String::new();
        if raw_fed.is_empty() {
            delta = final_text.to_string();
        } else {
            let stable = raw_fed.trim().to_string();
            if final_text.starts_with(&stable) {
                self.segment
                    .as_mut()
                    .unwrap()
                    .output
                    .discard_pending_whitespace();
                delta = final_text[stable.len()..].to_string();
            } else {
                let message = format!(
                    "segment {seg_id} final text revised the typed prefix; leaving already typed text and closing the wrapper"
                );
                (self.log)(&message);
                self.emit_event(
                    "error",
                    boundary.at_sample,
                    error_data(&message, ErrorSource::SttFinal),
                );
            }
        }
        let sent_until = self.segment_sent_until;
        let derived = {
            let segment = self.segment.as_mut().unwrap();
            segment
                .token_builder
                .feed(&delta, final_tokens, sent_until)
        };
        for token in &derived {
            self.timeline.token(token.clone());
        }

        fn flush_pending(inner: &mut Inner, seg_id: u64, pending: &mut String) {
            if !pending.is_empty() {
                let text = std::mem::take(pending);
                inner.emit_append(Some(seg_id), &text);
            }
        }

        fn process_result(
            inner: &mut Inner,
            seg_id: u64,
            tokens: Vec<Token>,
            actions: Vec<Action>,
            pending: &mut String,
        ) -> Result<(), (String, ErrorSource)> {
            for token in tokens {
                let formatted = {
                    let segment = inner.segment.as_mut().unwrap();
                    segment.output.feed(&token.text)
                };
                if !formatted.is_empty() {
                    pending.push_str(&formatted);
                }
            }
            if !actions.is_empty() {
                flush_pending(inner, seg_id, pending);
                inner.apply_actions_inner(actions)?;
            }
            Ok(())
        }

        let mut pending = String::new();
        for token in derived {
            let (out, actions) = self.pipeline.feed(token);
            process_result(self, seg_id, out, actions, &mut pending)?;
        }
        let (flushed, flush_actions) = self.pipeline.flush();
        process_result(self, seg_id, flushed, flush_actions, &mut pending)?;
        let closing = {
            let segment = self.segment.as_mut().unwrap();
            segment.output.finish()
        };
        if !closing.is_empty() {
            pending.push_str(&closing);
        }
        Ok(pending)
    }

    fn write_marker(
        &mut self,
        number: u32,
        tag: Tag,
        text: &str,
    ) -> Result<(), (String, ErrorSource)> {
        self.sink.output(OutputOp::Marker { number });
        let timestamp = (self.now)();
        self.markers
            .log(number, tag, text, &timestamp)
            .map(|_| ())
            .map_err(|error| (error.to_string(), ErrorSource::Plugin))
    }

    fn fail(&mut self, message: &str, source: ErrorSource) -> Value {
        let segment = self.segment.take();
        if let Some(mut segment) = segment {
            if !segment.ending {
                self.stt.cancel(segment.id);
            }
            let closing = segment.output.finish();
            if !closing.is_empty() {
                self.emit_append(Some(segment.id), &closing);
            }
        }
        self.stop_capture();
        self.feed_buffer.clear();
        self.queued_audio.clear();
        self.pending_boundaries.clear();
        self.next_boundary = None;
        self.stopping = false;
        self.accepting_audio = false;
        self.state = IDLE.to_string();
        self.tag = Tag::Prose;
        self.input_level = 0.0;
        (self.log)(&format!("error: {message}"));
        let at = self.captured_samples;
        self.emit_event("error", at, error_data(message, source));
        self.reply(false, Some(message), Map::new())
    }

    fn pump(&mut self) {
        if self
            .segment
            .as_ref()
            .map(|segment| segment.ending)
            .unwrap_or(true)
        {
            return;
        }
        let seg_id = self.segment.as_ref().unwrap().id;
        let limit = self.next_boundary.as_ref().map(|b| b.at_sample);
        while let Some(frame) = self.queued_audio.front().cloned() {
            if frame.end_sample() <= self.segment_sent_until {
                self.queued_audio.pop_front();
                continue;
            }
            if let Some(limit) = limit {
                if frame.start_sample >= limit {
                    break;
                }
            }
            let send_start = frame.start_sample.max(self.segment_sent_until);
            let send_end = match limit {
                Some(limit) => frame.end_sample().min(limit),
                None => frame.end_sample(),
            };
            if send_end <= send_start {
                break;
            }
            let data = frame_samples(&frame, send_start, send_end);
            if !data.is_empty() {
                self.buffer_audio(seg_id, &data);
            }
            self.segment_sent_until = send_end;
            if send_end >= frame.end_sample() {
                self.queued_audio.pop_front();
            } else {
                let offset = ((send_end - frame.start_sample) as usize) * BYTES_PER_SAMPLE;
                self.queued_audio.pop_front();
                self.queued_audio
                    .push_front(AudioFrame::new(send_end, frame.samples[offset..].to_vec()));
                break;
            }
        }
        if let Some(limit) = limit {
            if self.segment_sent_until >= limit {
                self.flush_audio(seg_id);
                let marker = self.next_boundary.as_ref().and_then(|b| b.marker);
                let tag = self
                    .segment
                    .as_ref()
                    .map(|segment| segment.tag.as_str().to_string())
                    .unwrap_or_default();
                if let Some(segment) = self.segment.as_mut() {
                    segment.ending = true;
                }
                self.stt.end(seg_id);
                let marker_text = match marker {
                    Some(number) => number.to_string(),
                    None => "None".to_string(),
                };
                (self.log)(&format!(
                    "segment {seg_id} ending tag={tag} marker={marker_text} at={limit}"
                ));
            }
        }
    }

    fn buffer_audio(&mut self, segment_id: u64, data: &[u8]) {
        self.feed_buffer.extend_from_slice(data);
        let feed_ms = self.config.stt_feed_ms.max(1) as usize;
        let feed_bytes = feed_ms
            .saturating_mul(SAMPLE_RATE as usize)
            .saturating_mul(BYTES_PER_SAMPLE)
            / 1000;
        if self.feed_buffer.len() >= feed_bytes {
            self.stt.feed(segment_id, &self.feed_buffer);
            self.feed_buffer.clear();
        }
    }

    fn flush_audio(&mut self, segment_id: u64) {
        if !self.feed_buffer.is_empty() {
            self.stt.feed(segment_id, &self.feed_buffer);
            self.feed_buffer.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::AudioFrame;
    use crate::stream::{Action, CoreSink, Event, OutputOp, TransformResult, Transformer};
    use crate::tokens::{SttToken, Token};
    use serde_json::{json, Map, Value};
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};

    static TEST_COUNTER: AtomicU32 = AtomicU32::new(0);

    fn temp_markers() -> PathBuf {
        let n = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir()
            .join(format!("voice-bridge-daemon-{}-{}", std::process::id(), n))
            .join("markers.md")
    }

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
                OutputOp::Marker { number } => buf.push_str(&format!("[M{}] ", number)),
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
    }

    impl Capture for FakeCapture {
        fn start(
            &mut self,
            on_frame: Box<dyn Fn(AudioFrame) + Send>,
            on_error: Box<dyn Fn(String) + Send>,
        ) -> io::Result<()> {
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
        markers_path: PathBuf,
        logs: Arc<Mutex<Vec<String>>>,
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
        fn markers_text(&self) -> String {
            std::fs::read_to_string(&self.markers_path).unwrap_or_default()
        }
        fn timeline_payload(&self) -> Value {
            self.daemon
                .inner
                .lock()
                .unwrap()
                .timeline
                .payload()
        }
        fn finish_open_segment_output(&self) {
            let mut inner = self.daemon.inner.lock().unwrap();
            if let Some(segment) = inner.segment.as_mut() {
                segment.output.finish();
            }
        }
    }

    fn make() -> Harness {
        make_with(true, Vec::new(), |_| {})
    }

    fn make_with<F: FnOnce(&mut CoreConfig)>(
        live_typing: bool,
        plugins: Vec<Box<dyn Transformer>>,
        configure: F,
    ) -> Harness {
        let markers_path = temp_markers();
        let mut config = CoreConfig {
            socket_path: PathBuf::from("/tmp/unused-voice-bridge.sock"),
            capture_bin: "pw-record".to_string(),
            capture_target: None,
            stt_worker_bin: "stt-worker".to_string(),
            model_path: PathBuf::from("/tmp/model"),
            stt_stream_mode: SttStreamMode::CacheAware,
            stt_att_right: 6,
            stt_feed_ms: 20,
            stt_left_ms: 5600,
            stt_chunk_ms: 1040,
            stt_right_ms: 1040,
            stt_backend: "auto".to_string(),
            stt_perf_log: false,
            live_typing,
            markers_path: markers_path.clone(),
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
        let markers = MarkerStore::new(&config.markers_path).unwrap();
        let now: Arc<dyn Fn() -> String + Send + Sync> =
            Arc::new(|| "2026-12-30 12:34:56".to_string());
        let daemon = Daemon::build(
            config,
            Box::new(capture.clone()),
            Box::new(stt.clone()),
            stt_factory,
            pipeline,
            sink.clone(),
            markers,
            now,
            log,
        );
        Harness {
            daemon,
            capture,
            stt,
            factory_stts,
            sink,
            markers_path,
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
                    actions: vec![Action::Trigger {
                        command: "marker".to_string(),
                        args: Map::new(),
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
            json!({"ok": true, "state": "idle", "tag": "prose", "input_level": 0.0})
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
            m.insert("tag".to_string(), json!("prose"));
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
        let h = make_with(true, Vec::new(), |config| {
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
        let h = make_with(true, Vec::new(), |config| {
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
        assert_eq!(h.daemon.status()["tag"], json!("prose"));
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
    fn live_typing_off_types_at_final() {
        let h = make_with(false, Vec::new(), |_| {});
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
        assert_eq!(h.stt.samples()[&0], 8000);
        h.daemon.marker();
        h.capture.emit(1280);
        assert_eq!(h.stt.samples()[&0], 8000);
        h.stt.final_text("Hi");
        assert_eq!(h.stt.samples()[&1], 1280);
        assert_eq!(h.rendered(), "Hi [M1] ");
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
        h.stt.final_text("Hello.");
        assert_eq!(h.rendered(), "Hello. ");
        h.stt.update("note");
        assert_eq!(h.rendered(), "Hello. <!-- note");
        h.daemon.session_toggle();
        h.stt.final_text("note.");
        assert_eq!(h.rendered(), "Hello. <!-- note. -->\n\n");
        assert_eq!(h.daemon.status()["state"], json!("idle"));
        assert_eq!(h.daemon.status()["tag"], json!("prose"));
        let stops: Vec<_> = h
            .events()
            .into_iter()
            .filter(|e| e.name == "session_stop")
            .collect();
        assert_eq!(stops.len(), 1);
        assert_eq!(stops[0].at_sample, 9280);
        assert_eq!(stops[0].state, "idle");
        assert_eq!(stops[0].tag, crate::formatting::Tag::Prose);
        assert_eq!(stops[0].data["tag"], json!("comment"));
    }

    #[test]
    fn end_paragraph_break_and_continues_prose() {
        let h = make();
        h.daemon.tag("thought");
        h.start();
        h.capture.emit(8000);
        h.stt.update("a");
        h.daemon.end_paragraph();
        h.stt.final_text("a*");
        assert_eq!(h.rendered(), "*a\\**\n\n");
        assert_eq!(h.daemon.status()["state"], json!("recording"));
        assert_eq!(h.daemon.status()["tag"], json!("prose"));
    }

    #[test]
    fn marker_writes_after_text_then_continues() {
        let h = make();
        h.start();
        h.capture.emit(8000);
        h.stt.update("Hello");
        h.daemon.marker();
        h.stt.final_text("Hello.");
        assert_eq!(h.rendered(), "Hello. [M1] ");
        assert!(h
            .markers_text()
            .ends_with("- [M1] 2026-12-30 12:34:56 [prose] \u{2014} Hello.\n"));
        assert_eq!(
            h.ops().last(),
            Some(&OutputOp::Marker { number: 1 })
        );
        h.capture.emit(1280);
        h.stt.update_for(1, "Next", Vec::new());
        assert_eq!(h.rendered(), "Hello. [M1] Next");
    }

    #[test]
    fn empty_segment_marker_no_utterance() {
        let h = make();
        h.start();
        h.daemon.marker();
        h.stt.final_text("");
        assert_eq!(h.rendered(), "[M1] ");
        assert!(h
            .markers_text()
            .ends_with("[prose] \u{2014} (no utterance)\n"));
        assert_eq!(h.daemon.status()["state"], json!("recording"));
    }

    #[test]
    fn marker_then_tag_queues_both_boundaries() {
        let h = make();
        h.start();
        h.capture.emit(8000);
        h.daemon.marker();
        h.daemon.tag("comment");
        h.stt.final_text("one");
        assert_eq!(h.rendered(), "one [M1] ");
        h.stt.final_text("");
        assert_eq!(h.daemon.status()["tag"], json!("comment"));
        h.capture.emit(1280);
        h.stt.update_for(2, "two", Vec::new());
        h.daemon.session_toggle();
        h.stt.final_for_text(2, "two");
        assert_eq!(h.rendered(), "one [M1] <!-- two -->\n\n");
    }

    #[test]
    fn marker_while_idle_writes_immediately() {
        let h = make();
        h.daemon.tag("thought");
        let reply = h.daemon.marker();
        assert_eq!(reply["marker"], json!(1));
        assert_eq!(h.rendered(), "[M1] ");
        assert!(h
            .markers_text()
            .ends_with("[thought] \u{2014} (no utterance)\n"));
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
        let marker_reply = h.daemon.marker();
        assert!(marker_reply.get("marker").is_none());
        h.stt.final_text("bye");
        assert_eq!(h.rendered(), "bye\n\n");
        assert_eq!(
            h.daemon.status(),
            json!({"ok": true, "state": "idle", "tag": "prose", "input_level": 0.0})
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
        assert!(h.log_contains(
            "segment 1 final text revised the typed prefix; leaving already typed text and closing the wrapper"
        ));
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
        assert!(h.log_contains("ignoring final text for stale segment 99"));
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
    fn typing_failure_reports_error() {
        let h = make();
        h.start();
        h.capture.emit(8000);
        h.stt.update("Hi");
        h.daemon.fatal_plugin_failure("wtype failed".to_string());
        assert_eq!(h.daemon.status()["state"], json!("idle"));
        assert_eq!(h.daemon.status()["tag"], json!("prose"));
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
        assert_eq!(h.daemon.session_toggle()["ok"], json!(true));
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
    fn invalid_tag_is_error() {
        let h = make();
        let reply = h.daemon.tag("nope");
        assert_eq!(reply["ok"], json!(false));
        assert_eq!(reply["error"], json!("unknown tag: \"nope\""));
        assert_eq!(h.daemon.status()["state"], json!("idle"));
        assert!(h.log_contains("error: unknown tag: \"nope\""));
    }

    #[test]
    fn text_plugin_rewrites_live() {
        let h = make_with(true, vec![Box::new(Upper)], |_| {});
        h.start();
        h.capture.emit(16000);
        h.stt.update("Hello world");
        assert_eq!(h.rendered(), "HELLO WORLD");
        h.daemon.session_toggle();
        h.stt.final_text("Hello world.");
        assert_eq!(h.rendered(), "HELLO WORLD.\n\n");
    }

    #[test]
    fn live_typing_false_runs_plugins_on_final() {
        let h = make_with(false, vec![Box::new(Upper)], |_| {});
        h.start();
        h.capture.emit(16000);
        h.stt.update("helo");
        assert_eq!(h.rendered(), "");
        h.daemon.session_toggle();
        h.stt.final_text("Hello.");
        assert_eq!(h.rendered(), "HELLO.\n\n");
        assert!(!h.events().iter().any(|e| e.name == "error"));
    }

    #[test]
    fn failing_plugin_bypassed() {
        let (broken, _calls) = Broken::new();
        let h = make_with(true, vec![broken], |_| {});
        h.start();
        h.capture.emit(16000);
        h.stt.update("Hello");
        assert_eq!(h.rendered(), "Hello");
        assert!(h.log_contains("text plugin Broken disabled: boom"));
    }

    #[test]
    fn append_action_types_after_token() {
        let h = make_with(
            true,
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
            true,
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
            true,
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
            true,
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
        let h = make_with(true, vec![Box::new(ParserPlugin)], |_| {});
        h.start();
        h.capture.emit(8000);
        h.stt.update("marker ");
        assert_eq!(h.daemon.status()["state"], json!("recording"));
        h.stt.final_text("marker ");
        assert!(h.rendered().contains("[M1] "));
    }

    #[test]
    fn command_action_dispatches_op() {
        let h = make_with(
            true,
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
            false,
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
        let h = make_with(false, vec![Box::new(WordActionPlugin)], |_| {});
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
        assert!(h.ops().is_empty());
        assert!(h.log_contains("unknown plugin trigger command: \"nope\""));
        assert!(h.log_contains("plugin trigger tag ignored: unknown tag: \"typo\""));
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
        h.daemon.tag("comment");
        h.capture.emit(1280);
        h.stt.final_text("one");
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
                    "tag": "prose",
                    "text": "one",
                    "marker": null,
                    "next_tag": "comment",
                }
            })]
        );
        assert!(!events.iter().any(|e| e["name"] == "session_stop"));
    }

    #[test]
    fn timeline_records_original_tokens_before_plugins() {
        let h = make_with(true, vec![Box::new(Upper)], |_| {});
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
        assert_eq!(h.daemon.status()["tag"], json!("prose"));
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
                    live,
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
        let h = make_with(true, vec![broken], |_| {});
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
        let h = make_with(true, vec![plugin], |_| {});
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
}
