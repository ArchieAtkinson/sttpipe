use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use sttpipe_core::capture::{AudioFrame, Capture};
use sttpipe_core::stt::{SttBackend, SttCallbacks};

use crate::display::DisplayStore;
use crate::formatting::Formatter;
use crate::pipeline::TextPipeline;
use crate::stream::{Action, CoreSink, Event, OutputOp, TransformResult, Transformer};
use crate::tokens::{SttToken, Token};

use super::*;

mod actions;
mod commands;
mod draft;
mod engine;
mod session;

struct RecordingSink {
    ops: Mutex<Vec<OutputOp>>,
    events: Mutex<Vec<Event>>,
    ticks: Mutex<Vec<i64>>,
    tokens: Mutex<Vec<(Token, i64)>>,
    tentatives: Mutex<Vec<(String, i64)>>,
}

impl RecordingSink {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            ops: Mutex::new(Vec::new()),
            events: Mutex::new(Vec::new()),
            ticks: Mutex::new(Vec::new()),
            tokens: Mutex::new(Vec::new()),
            tentatives: Mutex::new(Vec::new()),
        })
    }
    fn ops(&self) -> Vec<OutputOp> {
        self.ops.lock().unwrap().clone()
    }
    fn events(&self) -> Vec<Event> {
        self.events.lock().unwrap().clone()
    }
    fn ticks(&self) -> Vec<i64> {
        self.ticks.lock().unwrap().clone()
    }
    fn tokens(&self) -> Vec<(Token, i64)> {
        self.tokens.lock().unwrap().clone()
    }
    fn tentatives(&self) -> Vec<(String, i64)> {
        self.tentatives.lock().unwrap().clone()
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
    fn tick(&self, at_sample: i64) {
        self.ticks.lock().unwrap().push(at_sample);
    }
    fn token(&self, token: &Token, at_sample: i64) {
        self.tokens.lock().unwrap().push((token.clone(), at_sample));
    }
    fn tentative(&self, text: &str, at_sample: i64) {
        self.tentatives
            .lock()
            .unwrap()
            .push((text.to_string(), at_sample));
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
            return Err(io::Error::other(message));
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
            return Err(io::Error::other(message));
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
    fn ticks(&self) -> Vec<i64> {
        self.sink.ticks()
    }
    fn tokens(&self) -> Vec<(Token, i64)> {
        self.sink.tokens()
    }
    fn tentatives(&self) -> Vec<(String, i64)> {
        self.sink.tentatives()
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
    let core_sink: Arc<dyn CoreSink> = sink.clone();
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
