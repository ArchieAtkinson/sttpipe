use serde_json::{json, Map as JsonMap, Value as JsonValue};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use sttpipe_toolkit::formatting::Tag;
use sttpipe_toolkit::plugin::dispatch::{ActionSink, Dispatcher, LuaConsumer};
use sttpipe_toolkit::plugin::host::LogFn;
use sttpipe_toolkit::plugin::loader::load_plugin;
use sttpipe_toolkit::stream::{Action, CoreSink, Event};

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "sttpipe-pause-{}-{}-{}",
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
    logs: Arc<Mutex<Vec<String>>>,
}

impl Harness {
    fn new(pause: JsonValue) -> Self {
        let dir = temp_dir("plugin");
        let (log, logs) = capture_logs();
        let config = json!({
            "plugin_dir": dir.to_string_lossy(),
            "state_dir": dir.to_string_lossy(),
            "plugins": ["pause"],
            "plugin_config": { "pause": pause },
        });
        let plugin = load_plugin(&config, "pause", log.clone()).unwrap();
        assert!(plugin.roles.consumer, "pause plugin must be a consumer");
        let consumer = LuaConsumer::from_plugin(plugin);
        let sink = Arc::new(RecordingSink::new());
        let dispatcher = Dispatcher::new(vec![consumer], sink.clone(), log.clone());
        Self {
            dispatcher,
            sink,
            logs,
        }
    }

    fn send(&self, event: Event) {
        self.dispatcher.event(event);
        assert!(self.dispatcher.drain(Duration::from_secs(5)));
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.dispatcher.close();
    }
}

fn event(name: &str, state: &str, data: JsonMap<String, JsonValue>, tokens: usize) -> Event {
    let token_list: Vec<JsonValue> = (0..tokens)
        .map(|index| {
            json!({
                "text": format!("word{index} "),
                "segment": 0,
                "tag": "prose",
                "t0_sample": null,
                "t1_sample": null,
            })
        })
        .collect();
    Event::lifecycle(
        name,
        0,
        state,
        Tag::prose(),
        data,
        json!({"events": [], "tokens": token_list}),
    )
}

fn silence_tick(silent_ms: i64, tokens: usize) -> Event {
    let mut data = JsonMap::new();
    data.insert("silent_ms".to_string(), json!(silent_ms));
    event("silence_tick", "recording", data, tokens)
}

fn silence_start(tokens: usize) -> Event {
    event("silence_start", "recording", JsonMap::new(), tokens)
}

fn session_start(tokens: usize) -> Event {
    event("session_start", "recording", JsonMap::new(), tokens)
}

#[test]
fn pause_triggers_paragraph_once_per_silence_stretch() {
    let harness = Harness::new(json!({}));
    harness.send(session_start(0));
    harness.send(silence_start(0));
    harness.send(silence_tick(1000, 1));
    assert!(harness.sink.actions().is_empty());

    harness.send(silence_tick(1500, 1));
    let command_args = JsonMap::new();
    assert_eq!(
        harness.sink.actions(),
        vec![Action::Command {
            name: "end-paragraph".to_string(),
            args: command_args,
        }]
    );

    harness.send(silence_tick(2000, 1));
    harness.send(silence_tick(2500, 1));
    assert_eq!(harness.sink.actions().len(), 1);
    assert!(harness.logs.lock().unwrap().is_empty());
    assert!(harness.sink.fatals().is_empty());
}

#[test]
fn pause_requires_new_tokens_since_session_or_last_action() {
    let harness = Harness::new(json!({}));
    harness.send(session_start(5));
    harness.send(silence_start(5));
    harness.send(silence_tick(1500, 5));
    assert!(harness.sink.actions().is_empty());

    harness.send(silence_tick(1750, 6));
    assert_eq!(harness.sink.actions().len(), 1);

    harness.send(silence_start(6));
    harness.send(silence_tick(1500, 6));
    assert_eq!(harness.sink.actions().len(), 1);

    harness.send(silence_tick(1750, 7));
    assert_eq!(harness.sink.actions().len(), 2);
}

#[test]
fn pause_marker_action_emits_silence_marker_first() {
    let harness = Harness::new(json!({
        "pause_ms": 500,
        "action": "marker",
        "emit_marker": true,
    }));
    harness.send(session_start(0));
    harness.send(silence_start(0));
    harness.send(silence_tick(500, 1));
    assert_eq!(
        harness.sink.actions(),
        vec![
            Action::Event {
                name: "silence".to_string(),
                data: [("duration_ms".to_string(), json!(500))]
                    .into_iter()
                    .collect(),
                at_sample: None,
            },
            Action::Command {
                name: "marker".to_string(),
                args: JsonMap::new(),
            },
        ]
    );
}

#[test]
fn pause_supports_tag_stop_and_none_actions() {
    let tag = Harness::new(json!({
        "pause_ms": 100,
        "action": "tag",
        "tag": "thought",
    }));
    tag.send(session_start(0));
    tag.send(silence_start(0));
    tag.send(silence_tick(100, 1));
    let mut args = JsonMap::new();
    args.insert("name".to_string(), json!("thought"));
    assert_eq!(
        tag.sink.actions(),
        vec![Action::Trigger {
            command: "tag".to_string(),
            args,
        }]
    );

    let stop = Harness::new(json!({
        "pause_ms": 100,
        "action": "stop",
    }));
    stop.send(session_start(0));
    stop.send(silence_start(0));
    stop.send(silence_tick(100, 1));
    assert_eq!(
        stop.sink.actions(),
        vec![Action::Trigger {
            command: "session-toggle".to_string(),
            args: JsonMap::new(),
        }]
    );

    let none = Harness::new(json!({
        "pause_ms": 100,
        "action": "none",
        "emit_marker": true,
    }));
    none.send(session_start(0));
    none.send(silence_start(0));
    none.send(silence_tick(100, 1));
    assert_eq!(
        none.sink.actions(),
        vec![Action::Event {
            name: "silence".to_string(),
            data: [("duration_ms".to_string(), json!(100))]
                .into_iter()
                .collect(),
            at_sample: None,
        }]
    );
}

#[test]
fn pause_ignores_idle_ticks_and_short_silence() {
    let harness = Harness::new(json!({"pause_ms": 1000}));
    harness.send(session_start(0));
    harness.send(silence_start(0));
    harness.send(event(
        "silence_tick",
        "idle",
        {
            let mut data = JsonMap::new();
            data.insert("silent_ms".to_string(), json!(5000));
            data
        },
        1,
    ));
    harness.send(silence_tick(999, 1));
    assert!(harness.sink.actions().is_empty());
}

#[test]
fn pause_invalid_config_aborts_startup() {
    let dir = temp_dir("validate");
    let cases = [
        (json!({"wat": 1}), "unknown plugin_config.pause key: wat"),
        (
            json!({"pause_ms": 0}),
            "pause_ms must be a positive integer",
        ),
        (
            json!({"pause_ms": 1.5}),
            "pause_ms must be a positive integer",
        ),
        (
            json!({"action": "nope"}),
            "action must be one of paragraph, marker, tag, stop, none",
        ),
        (json!({"action": "tag"}), "tag is required"),
        (
            json!({"emit_marker": "yes"}),
            "emit_marker must be a boolean",
        ),
    ];
    for (pause, expected) in cases {
        let (log, _) = capture_logs();
        let config = json!({
            "plugin_dir": dir.to_string_lossy(),
            "state_dir": dir.to_string_lossy(),
            "plugins": ["pause"],
            "plugin_config": { "pause": pause },
        });
        let err = match load_plugin(&config, "pause", log) {
            Ok(_) => panic!("invalid pause config should abort startup: {pause}"),
            Err(err) => err.to_string(),
        };
        assert!(err.contains(expected), "expected {expected:?}, got {err:?}");
    }
}

#[test]
fn pause_rejects_non_table_pause_section() {
    let dir = temp_dir("validate-table");
    let (log, _) = capture_logs();
    let config = json!({
        "plugin_dir": dir.to_string_lossy(),
        "state_dir": dir.to_string_lossy(),
        "plugins": ["pause"],
        "plugin_config": { "pause": "nope" },
    });
    let err = match load_plugin(&config, "pause", log) {
        Ok(_) => panic!("non-table pause config should abort startup"),
        Err(err) => err.to_string(),
    };
    assert!(err.contains("plugin_config.pause must be a table"), "{err}");
}

#[test]
fn pause_does_not_action_on_session_stop_end() {
    let harness = Harness::new(json!({"pause_ms": 100}));
    harness.send(session_start(0));
    harness.send(silence_start(0));
    let mut data = JsonMap::new();
    data.insert("silent_ms".to_string(), json!(100));
    data.insert("reason".to_string(), json!("session_stop"));
    harness.send(event("silence_end", "idle", data, 1));
    assert!(harness.sink.actions().is_empty());
}
