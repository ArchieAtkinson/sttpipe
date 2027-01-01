use serde_json::{json, Map as JsonMap, Value as JsonValue};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use sttpipe_toolkit::display::DisplayStore;
use sttpipe_toolkit::formatting::Tag;
use sttpipe_toolkit::plugin::dispatch::{ActionSink, Dispatcher, LuaConsumer};
use sttpipe_toolkit::plugin::host::LogFn;
use sttpipe_toolkit::plugin::loader::load_plugin;
use sttpipe_toolkit::stream::{Action, CoreSink, Event};
use sttpipe_toolkit::tokens::Token;

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "sttpipe-silence-{}-{}-{}",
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
    speech_sample: Arc<Mutex<i64>>,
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
        // Stand in for the daemon's `speech` service: the plugin reads the
        // last-activity sample from it rather than tracking tokens itself.
        let speech_sample = Arc::new(Mutex::new(0i64));
        {
            let sample = Arc::clone(&speech_sample);
            plugin.host.set_speech_provider(Arc::new(move || {
                json!({
                    "speaking": false,
                    "recording": true,
                    "last_activity_sample": *sample.lock().unwrap(),
                    "level": 0.0,
                })
            }));
        }
        let consumer = LuaConsumer::from_plugin(plugin);
        assert!(
            consumer.on_tick && consumer.on_token,
            "silence plugin must declare the on_tick and on_token callbacks"
        );
        let sink = Arc::new(RecordingSink::new());
        let dispatcher = Dispatcher::new(vec![consumer], sink.clone(), log.clone());
        Self {
            dispatcher,
            sink,
            display,
            speech_sample,
            _logs: logs,
        }
    }

    fn send(&self, event: Event) {
        if event.name == "session_start" {
            *self.speech_sample.lock().unwrap() = 0;
        }
        self.dispatcher.event(event);
        assert!(self.dispatcher.drain(Duration::from_secs(5)));
    }

    fn tick(&self, at_sample: i64) {
        CoreSink::tick(&self.dispatcher, at_sample);
        assert!(self.dispatcher.drain(Duration::from_secs(5)));
    }

    fn token(&self, text: &str, at_sample: i64) {
        *self.speech_sample.lock().unwrap() = at_sample;
        let token = Token {
            text: text.to_string(),
            segment: 0,
            tag: Some(Tag::prose()),
            t0_sample: Some(at_sample - 160),
            t1_sample: Some(at_sample),
        };
        CoreSink::token(&self.dispatcher, &token, at_sample);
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

fn data(pairs: &[(&str, JsonValue)]) -> JsonMap<String, JsonValue> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.clone()))
        .collect()
}

#[test]
fn silence_start_tick_and_end_follow_tick_and_token_samples() {
    let harness = Harness::new(None);
    harness.send(session_start());
    for at in (1280..=15360).step_by(1280) {
        harness.tick(at);
    }
    assert!(harness.sink.actions().is_empty());

    harness.tick(16000);
    assert_eq!(
        harness.sink.actions(),
        vec![event_action("silence_start", JsonMap::new(), 16000)]
    );
    harness.sink.actions.lock().unwrap().clear();

    harness.tick(19200);
    assert!(harness.sink.actions().is_empty());

    harness.tick(20000);
    assert_eq!(
        harness.sink.actions(),
        vec![event_action(
            "silence_tick",
            data(&[("silent_ms", json!(1250.0))]),
            20000
        )]
    );
    harness.sink.actions.lock().unwrap().clear();

    harness.token("hello", 24000);
    assert_eq!(
        harness.sink.actions(),
        vec![event_action(
            "silence_end",
            data(&[("silent_ms", json!(1500.0)), ("reason", json!("speech")),]),
            24000
        )]
    );
    assert!(harness.sink.fatals().is_empty());
}

#[test]
fn no_silence_before_timeout() {
    let harness = Harness::new(None);
    harness.send(session_start());
    harness.tick(15980);
    assert!(harness.sink.actions().is_empty());
    harness.tick(16000);
    assert_eq!(
        harness.sink.actions(),
        vec![event_action("silence_start", JsonMap::new(), 16000)]
    );
}

#[test]
fn token_resets_silence_timeout() {
    let harness = Harness::new(None);
    harness.send(session_start());
    harness.token("hello", 10000);
    harness.tick(25980);
    assert!(harness.sink.actions().is_empty());
    harness.tick(26000);
    assert_eq!(
        harness.sink.actions(),
        vec![event_action("silence_start", JsonMap::new(), 26000)]
    );
}

fn speaking_on(harness: &Harness) -> Option<bool> {
    match harness.display.payload().get("silence.speaking") {
        Some(JsonValue::Object(item)) => item.get("on").and_then(JsonValue::as_bool),
        _ => None,
    }
}

#[test]
fn speaking_light_tracks_token_activity() {
    let harness = Harness::new(None);
    harness.send(session_start());
    assert_eq!(speaking_on(&harness), Some(false));

    harness.token("hello", 1280);
    assert_eq!(speaking_on(&harness), Some(true));

    let mut at = 1280;
    let mut turned_off = false;
    for _ in 0..20 {
        at += 1280;
        harness.tick(at);
        if speaking_on(&harness) == Some(false) {
            turned_off = true;
            break;
        }
    }
    assert!(
        turned_off,
        "speaking light should turn off after a token timeout"
    );

    at += 1280;
    harness.token("again", at);
    assert_eq!(speaking_on(&harness), Some(true));

    harness.send(event("session_stop", at, "idle", JsonMap::new()));
    // The plugin only updates values; the overlay owns the light's lifetime and
    // animates it out, so the last value stays in the store.
    assert_eq!(speaking_on(&harness), Some(true));
    assert!(harness.sink.fatals().is_empty());
}

#[test]
fn speaking_light_stays_off_without_tokens() {
    let harness = Harness::new(None);
    harness.send(session_start());
    let mut at = 0;
    for _ in 0..30 {
        at += 1280;
        harness.tick(at);
        assert_eq!(speaking_on(&harness), Some(false), "at sample {at}");
    }
    assert!(harness.sink.fatals().is_empty());
}

#[test]
fn speaking_light_stays_on_with_steady_tokens() {
    let harness = Harness::new(None);
    harness.send(session_start());
    let mut at = 0;
    for _ in 0..25 {
        at += 1280;
        harness.token("word", at);
        assert_eq!(speaking_on(&harness), Some(true), "at sample {at}");
    }
    assert!(harness.sink.fatals().is_empty());
}

#[test]
fn speaking_light_tracks_multiple_token_and_silence_cycles() {
    let harness = Harness::new(None);
    harness.send(session_start());
    let mut at = 0;

    at += 1280;
    harness.token("first", at);
    assert_eq!(speaking_on(&harness), Some(true));

    let mut turned_off = false;
    for _ in 0..15 {
        at += 1280;
        harness.tick(at);
        if speaking_on(&harness) == Some(false) {
            turned_off = true;
            break;
        }
    }
    assert!(turned_off, "first silence cycle should dim the light");

    at += 1280;
    harness.token("resume", at);
    assert_eq!(speaking_on(&harness), Some(true));

    let mut turned_off_again = false;
    for _ in 0..15 {
        at += 1280;
        harness.tick(at);
        if speaking_on(&harness) == Some(false) {
            turned_off_again = true;
            break;
        }
    }
    assert!(
        turned_off_again,
        "second silence cycle should dim the light"
    );

    harness.send(event("session_stop", at, "idle", JsonMap::new()));
    assert_eq!(speaking_on(&harness), Some(false));
    assert!(harness.sink.fatals().is_empty());
}

#[test]
fn stopping_session_closes_active_silence() {
    let harness = Harness::new(None);
    harness.send(session_start());
    harness.tick(16000);
    assert!(!harness.sink.actions().is_empty());
    harness.sink.actions.lock().unwrap().clear();

    let mut stop_data = JsonMap::new();
    stop_data.insert("action".to_string(), json!("stop"));
    harness.send(event("session_toggle", 20000, "recording", stop_data));
    assert_eq!(
        harness.sink.actions(),
        vec![event_action(
            "silence_end",
            data(&[
                ("silent_ms", json!(1250.0)),
                ("reason", json!("session_stop")),
            ]),
            20000
        )]
    );

    harness.sink.actions.lock().unwrap().clear();
    harness.send(event("session_stop", 20000, "idle", JsonMap::new()));
    assert!(harness.sink.actions().is_empty());

    // Ticks after stop do not emit silence events.
    harness.tick(32000);
    assert!(harness.sink.actions().is_empty());
}

#[test]
fn silence_ignores_ticks_without_a_session() {
    let harness = Harness::new(None);
    harness.tick(16000);
    harness.tick(32000);
    harness.token("ignored", 32000);
    assert!(harness.sink.actions().is_empty());
}

#[test]
fn silence_config_timeout_and_tick_override_defaults() {
    let harness = Harness::new(Some(json!({"timeout_ms": 2000, "tick_ms": 500})));
    harness.send(session_start());
    harness.tick(8000);
    assert!(harness.sink.actions().is_empty());
    harness.tick(16000);
    assert!(harness.sink.actions().is_empty());
    harness.tick(24000);
    assert!(harness.sink.actions().is_empty());
    harness.tick(32000);
    assert_eq!(
        harness.sink.actions(),
        vec![event_action("silence_start", JsonMap::new(), 32000)]
    );
    harness.sink.actions.lock().unwrap().clear();

    harness.tick(40000);
    assert_eq!(
        harness.sink.actions(),
        vec![event_action(
            "silence_tick",
            data(&[("silent_ms", json!(2500.0))]),
            40000
        )]
    );
    harness.sink.actions.lock().unwrap().clear();

    harness.token("hello", 48000);
    assert_eq!(
        harness.sink.actions(),
        vec![event_action(
            "silence_end",
            data(&[("silent_ms", json!(3000.0)), ("reason", json!("speech")),]),
            48000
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
            json!({"timeout_ms": 0}),
            "timeout_ms must be a positive integer",
        ),
        (
            json!({"timeout_ms": 1.5}),
            "timeout_ms must be a positive integer",
        ),
        (
            json!({"timeout_ms": "100"}),
            "timeout_ms must be a positive integer",
        ),
        (json!({"tick_ms": 0}), "tick_ms must be a positive integer"),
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
    harness.tick(16000);
    assert!(!harness.sink.actions().is_empty());
    harness.sink.actions.lock().unwrap().clear();

    let mut stop_data = JsonMap::new();
    stop_data.insert("action".to_string(), json!("stop"));
    harness.send(event("session_toggle", 16000, "recording", stop_data));
    assert_eq!(
        harness.sink.actions(),
        vec![event_action(
            "silence_end",
            data(&[
                ("silent_ms", json!(1000.0)),
                ("reason", json!("session_stop")),
            ]),
            16000
        )]
    );
    harness.sink.actions.lock().unwrap().clear();
    harness.send(event("session_stop", 16000, "idle", JsonMap::new()));

    // New session starts fresh at sample 0.
    harness.send(session_start());
    harness.tick(16000);
    assert_eq!(
        harness.sink.actions(),
        vec![event_action("silence_start", JsonMap::new(), 16000)]
    );
    harness.sink.actions.lock().unwrap().clear();

    // A stt-final error while recording does not end silence detection.
    harness.send(event(
        "error",
        16000,
        "recording",
        data(&[("source", json!("stt-final"))]),
    ));
    harness.tick(20000);
    assert_eq!(
        harness.sink.actions(),
        vec![event_action(
            "silence_tick",
            data(&[("silent_ms", json!(1250.0))]),
            20000
        )]
    );
    harness.sink.actions.lock().unwrap().clear();

    // A fatal idle error closes the active stretch and resets.
    harness.send(event("error", 20000, "idle", JsonMap::new()));
    assert_eq!(
        harness.sink.actions(),
        vec![event_action(
            "silence_end",
            data(&[
                ("silent_ms", json!(1250.0)),
                ("reason", json!("session_stop")),
            ]),
            20000
        )]
    );
    harness.sink.actions.lock().unwrap().clear();
    harness.tick(40000);
    assert!(harness.sink.actions().is_empty());
}

#[test]
fn silence_ignores_ticks_before_session_start_event_on_restart() {
    let harness = Harness::new(None);
    harness.tick(16000);
    assert!(harness.sink.actions().is_empty());
    harness.send(session_start());
    harness.tick(16000);
    assert_eq!(
        harness.sink.actions(),
        vec![event_action("silence_start", JsonMap::new(), 16000)]
    );
}
