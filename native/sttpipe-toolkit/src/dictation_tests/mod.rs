// Test harness shared across the toolkit dictation tests; some helpers are only
// needed by a subset of the test files, so dead_code is expected here.
#![allow(dead_code)]

use std::collections::HashMap;
use std::io;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use sttpipe_core::capture::{AudioFrame, Capture};
use sttpipe_core::stt::{SttBackend, SttCallbacks};

use crate::dictation::{
    value_map, ControlAction, CoreConfig, Daemon, LogFn, OutputMode, SttStreamMode,
};
use crate::display::DisplayStore;
use crate::formatting::Formatter;
use crate::pipeline::TextPipeline;
use crate::server::{Broadcaster, Server};
use crate::stream::{Action, CoreSink, Event, OutputOp, Transformer};
use crate::tokens::SttToken;

mod broadcaster;
mod default_plugins;
mod draft;
mod plugin_flow;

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
    fn rendered(&self) -> String {
        self.sink.rendered()
    }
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
