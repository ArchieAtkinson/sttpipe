use serde_json::{json, Map as JsonMap, Value as JsonValue};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use voice_bridge_toolkit::display::DisplayStore;
use voice_bridge_toolkit::formatting::Tag;
use voice_bridge_toolkit::plugin::dispatch::{ActionSink, Dispatcher, LuaConsumer};
use voice_bridge_toolkit::plugin::host::LogFn;
use voice_bridge_toolkit::plugin::loader::load_plugin;
use voice_bridge_toolkit::stream::{Action, CoreSink, Event};

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "voice-bridge-silence-{}-{}-{}",
        std::process::id(),
        tag,
        n
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn capture_logs() -> (LogFn, Arc<Mutex<Vec<String>>>) {
    let logs = Arc::new(Mutex::new(Vec::new()));
    let captured = logs.clone();
    let log: LogFn = Arc::new(move |line: &str| {
        captured.lock().unwrap().push(line.to_string());
    });
    (log, logs)
}

#[derive(Default)]
struct RecordingSink {
    actions: Mutex<Vec<Action>>,
    fatals: Mutex<Vec<String>>,
}

impl RecordingSink {
    fn new() -> Self {
        Self::default()
    }

    fn actions(&self) -> Vec<Action> {
        self.actions.lock().unwrap().clone()
    }

    fn fatals(&self) -> Vec<String> {
        self.fatals.lock().unwrap().clone()
    }
}

impl ActionSink for RecordingSink {
    fn apply(&self, actions: Vec<Action>) {
        self.actions.lock().unwrap().extend(actions);
    }

    fn fatal(&self, message: String) {
        self.fatals.lock().unwrap().push(message);
    }
}

struct Harness {
    dispatcher: Dispatcher,
    sink: Arc<RecordingSink>,
    display: Arc<DisplayStore>,
    _logs: Arc<Mutex<Vec<String>>>,
}

impl Harness {
    fn new(silence: Option<JsonValue>) -> Self {
        let dir = temp_dir("plugin");
        let (log, logs) = capture_logs();
        let mut config = json!({
            "plugin_dir": dir.to_string_lossy(),
            "state_dir": dir.to_string_lossy(),
            "plugins": ["silence"],
        });
        if let Some(silence) = silence {
            config["plugin_config"] = json!({ "silence": silence });
        }
        let plugin = load_plugin(&config, "silence", log.clone()).unwrap();
        assert!(plugin.roles.consumer, "silence plugin must be a consumer");
        let display = Arc::new(DisplayStore::new());
        plugin.host.set_display_store(Arc::clone(&display));
        let consumer = LuaConsumer::from_plugin(plugin);
        assert!(
            consumer.on_level,
            "silence plugin must declare the on_level callback"
        );
        let sink = Arc::new(RecordingSink::new());
        let dispatcher = Dispatcher::new(vec![consumer], sink.clone(), log.clone());
        Self {
            dispatcher,
            sink,
            display,
            _logs: logs,
        }
    }

    fn send(&self, event: Event) {
        self.dispatcher.event(event);
        assert!(self.dispatcher.drain(Duration::from_secs(5)));
    }

    fn level(&self, level: f32, at_sample: i64) {
        CoreSink::level(&self.dispatcher, level, at_sample);
        assert!(self.dispatcher.drain(Duration::from_secs(5)));
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.dispatcher.close();
    }
}

fn event(name: &str, at_sample: i64, state: &str, data: JsonMap<String, JsonValue>) -> Event {
    Event::lifecycle(name, at_sample, state, Tag::prose(), data, json!({}))
}

fn session_start() -> Event {
    event("session_start", 0, "recording", JsonMap::new())
}

fn event_action(name: &str, data: JsonMap<String, JsonValue>, at_sample: i64) -> Action {
    Action::Event {
        name: name.to_string(),
        data,
        at_sample: Some(at_sample),
    }
}

#[test]
fn silence_start_tick_and_end_follow_level_samples() {
    let harness = Harness::new(None);
    harness.send(session_start());
    harness.level(0.0, 1280);
    assert_eq!(
        harness.sink.actions(),
        vec![event_action("silence_start", JsonMap::new(), 0)]
    );
    harness.sink.actions.lock().unwrap().clear();

    harness.level(0.0, 2560);
    assert!(harness.sink.actions().is_empty());

    harness.level(0.0, 5120);
    assert_eq!(
        harness.sink.actions(),
        vec![event_action(
            "silence_tick",
            [("silent_ms".to_string(), json!(250.0))]
                .into_iter()
                .collect(),
            4000
        )]
    );
    harness.sink.actions.lock().unwrap().clear();

    harness.level(0.5, 6400);
    assert_eq!(
        harness.sink.actions(),
        vec![event_action(
            "silence_end",
            [
                ("silent_ms".to_string(), json!(320.0)),
                ("reason".to_string(), json!("speech")),
            ]
            .into_iter()
            .collect(),
            5120
        )]
    );
    assert!(harness.sink.fatals().is_empty());
}

fn speaking_on(harness: &Harness) -> Option<bool> {
    match harness.display.payload().get("silence.speaking") {
        Some(JsonValue::Object(item)) => item.get("on").and_then(JsonValue::as_bool),
        _ => None,
    }
}

fn feed(harness: &Harness, level: f32, at: &mut i64, frames: usize) {
    for _ in 0..frames {
        *at += 1280;
        harness.level(level, *at);
    }
}

#[test]
fn speaking_light_tracks_voice_activity() {
    let harness = Harness::new(None);
    harness.send(session_start());
    assert_eq!(speaking_on(&harness), Some(false));
    let mut at = 0;
    // Quiet baseline calibrates the noise floor.
    feed(&harness, 0.02, &mut at, 3);
    assert_eq!(speaking_on(&harness), Some(false));
    // The debounce needs sustained speech before turning on.
    feed(&harness, 0.5, &mut at, 4);
    assert_eq!(speaking_on(&harness), Some(true));

    let mut turned_off = false;
    for _ in 0..30 {
        feed(&harness, 0.02, &mut at, 1);
        if speaking_on(&harness) == Some(false) {
            turned_off = true;
            break;
        }
    }
    assert!(turned_off, "speaking light should turn off after a pause");

    feed(&harness, 0.5, &mut at, 4);
    assert_eq!(speaking_on(&harness), Some(true));

    harness.send(event("session_stop", at, "idle", JsonMap::new()));
    assert!(harness.display.is_empty());
    assert!(harness.sink.fatals().is_empty());
}

#[test]
fn speaking_light_ignores_steady_ambient_noise() {
    let harness = Harness::new(None);
    harness.send(session_start());
    let mut at = 0;
    for _ in 0..30 {
        feed(&harness, 0.2, &mut at, 1);
        assert_eq!(speaking_on(&harness), Some(false), "at sample {at}");
    }
    assert!(harness.sink.fatals().is_empty());
}

#[test]
fn speaking_light_handles_immediate_speech_at_session_start() {
    let harness = Harness::new(None);
    harness.send(session_start());
    let mut at = 0;
    let mut turned_on = false;
    for level in [0.6, 0.35, 0.6, 0.35, 0.6, 0.3, 0.6, 0.6, 0.6] {
        feed(&harness, level, &mut at, 1);
        if speaking_on(&harness) == Some(true) {
            turned_on = true;
            break;
        }
    }
    assert!(turned_on, "speech right at session start should light up");
    let mut turned_off = false;
    for _ in 0..30 {
        feed(&harness, 0.02, &mut at, 1);
        if speaking_on(&harness) == Some(false) {
            turned_off = true;
            break;
        }
    }
    assert!(turned_off, "light should turn off after speech ends");
    assert!(harness.sink.fatals().is_empty());
}

#[test]
fn speaking_light_triggers_over_moderate_ambient_noise() {
    for (ambient, speech) in [(0.3, 0.55), (0.2, 0.4), (0.45, 0.7)] {
        let harness = Harness::new(None);
        harness.send(session_start());
        let mut at = 0;
        feed(&harness, ambient, &mut at, 8);
        assert_eq!(
            speaking_on(&harness),
            Some(false),
            "ambient {ambient} should stay quiet"
        );
        feed(&harness, speech, &mut at, 6);
        assert_eq!(
            speaking_on(&harness),
            Some(true),
            "speech {speech} over ambient {ambient} should light up"
        );
        feed(&harness, ambient, &mut at, 15);
        assert_eq!(
            speaking_on(&harness),
            Some(false),
            "light should turn off back at ambient {ambient}"
        );
        assert!(harness.sink.fatals().is_empty());
    }
}

#[test]
fn stopping_session_closes_active_silence() {
    let harness = Harness::new(None);
    harness.send(session_start());
    harness.level(0.0, 1280);
    harness.sink.actions.lock().unwrap().clear();

    let mut data = JsonMap::new();
    data.insert("action".to_string(), json!("stop"));
    harness.send(event("session_toggle", 1280, "recording", data));
    assert_eq!(
        harness.sink.actions(),
        vec![event_action(
            "silence_end",
            [
                ("silent_ms".to_string(), json!(80.0)),
                ("reason".to_string(), json!("session_stop")),
            ]
            .into_iter()
            .collect(),
            1280
        )]
    );

    harness.sink.actions.lock().unwrap().clear();
    harness.send(event("session_stop", 1280, "idle", JsonMap::new()));
    assert!(harness.sink.actions().is_empty());

    // Levels after stop do not emit silence events.
    harness.level(0.0, 2560);
    assert!(harness.sink.actions().is_empty());
}

#[test]
fn silence_ignores_levels_without_a_session() {
    let harness = Harness::new(None);
    harness.level(0.0, 1280);
    harness.level(0.5, 2560);
    assert!(harness.sink.actions().is_empty());
}

#[test]
fn silence_config_threshold_and_tick_override_defaults() {
    let harness = Harness::new(Some(json!({"threshold": 0.2, "tick_ms": 500})));
    harness.send(session_start());
    harness.level(0.15, 8000);
    assert_eq!(
        harness.sink.actions(),
        vec![
            event_action("silence_start", JsonMap::new(), 0),
            event_action(
                "silence_tick",
                [("silent_ms".to_string(), json!(500.0))]
                    .into_iter()
                    .collect(),
                8000
            ),
        ]
    );
    harness.sink.actions.lock().unwrap().clear();
    harness.level(0.3, 9600);
    assert_eq!(
        harness.sink.actions(),
        vec![event_action(
            "silence_end",
            [
                ("silent_ms".to_string(), json!(500.0)),
                ("reason".to_string(), json!("speech")),
            ]
            .into_iter()
            .collect(),
            8000
        )]
    );
}

#[test]
fn silence_invalid_config_aborts_startup() {
    let dir = temp_dir("validate");
    let cases = [
        (json!("nope"), "plugin_config.silence must be a table"),
        (json!({"wat": 1}), "unknown plugin_config.silence key: wat"),
        (
            json!({"threshold": 0}),
            "threshold must be a number between 0 and 1",
        ),
        (
            json!({"threshold": 1.5}),
            "threshold must be a number between 0 and 1",
        ),
        (
            json!({"tick_ms": 0}),
            "tick_ms must be a positive integer",
        ),
        (
            json!({"tick_ms": 1.5}),
            "tick_ms must be a positive integer",
        ),
    ];
    for (silence, expected) in cases {
        let (log, _) = capture_logs();
        let config = json!({
            "plugin_dir": dir.to_string_lossy(),
            "state_dir": dir.to_string_lossy(),
            "plugins": ["silence"],
            "plugin_config": { "silence": silence },
        });
        let err = match load_plugin(&config, "silence", log) {
            Ok(_) => panic!("invalid silence config should abort startup: {silence}"),
            Err(err) => err.to_string(),
        };
        assert!(err.contains(expected), "expected {expected:?}, got {err:?}");
    }
}

#[test]
fn silence_resets_across_multiple_sessions_and_ignores_recording_errors() {
    let harness = Harness::new(None);
    harness.send(session_start());
    harness.level(0.0, 1280);
    harness.sink.actions.lock().unwrap().clear();

    let mut stop_data = JsonMap::new();
    stop_data.insert("action".to_string(), json!("stop"));
    harness.send(event("session_toggle", 1280, "recording", stop_data));
    assert_eq!(
        harness.sink.actions(),
        vec![event_action(
            "silence_end",
            [
                ("silent_ms".to_string(), json!(80.0)),
                ("reason".to_string(), json!("session_stop")),
            ]
            .into_iter()
            .collect(),
            1280
        )]
    );
    harness.sink.actions.lock().unwrap().clear();
    harness.send(event("session_stop", 1280, "idle", JsonMap::new()));

    // New session starts fresh at sample 0.
    harness.send(session_start());
    harness.level(0.0, 1280);
    assert_eq!(
        harness.sink.actions(),
        vec![event_action("silence_start", JsonMap::new(), 0)]
    );
    harness.sink.actions.lock().unwrap().clear();

    // A stt-final error while recording does not end silence detection.
    harness.send(event(
        "error",
        1280,
        "recording",
        [("source".to_string(), json!("stt-final"))]
            .into_iter()
            .collect(),
    ));
    harness.level(0.0, 5120);
    assert_eq!(
        harness.sink.actions(),
        vec![event_action(
            "silence_tick",
            [("silent_ms".to_string(), json!(250.0))]
                .into_iter()
                .collect(),
            4000
        )]
    );
    harness.sink.actions.lock().unwrap().clear();

    // A fatal idle error clears the active stretch without emitting end.
    harness.send(event("error", 5120, "idle", JsonMap::new()));
    assert!(harness.sink.actions().is_empty());
    harness.level(0.0, 6400);
    assert!(harness.sink.actions().is_empty());
}

#[test]
fn silence_ignores_levels_before_session_start_event_on_restart() {
    let harness = Harness::new(None);
    harness.level(0.0, 1280);
    assert!(harness.sink.actions().is_empty());
    harness.send(session_start());
    harness.level(0.0, 1280);
    assert_eq!(
        harness.sink.actions(),
        vec![event_action("silence_start", JsonMap::new(), 0)]
    );
}
