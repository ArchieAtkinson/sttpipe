use serde_json::{json, Map as JsonMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use voice_bridge_toolkit::formatting::Tag;
use voice_bridge_toolkit::plugin::dispatch::{ActionSink, Dispatcher, LuaConsumer};
use voice_bridge_toolkit::plugin::host::LogFn;
use voice_bridge_toolkit::plugin::loader::load_plugin;
use voice_bridge_toolkit::stream::{Action, CoreSink, Event};

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "voice-bridge-dictation-{}-{}-{}",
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
    commands: Option<Vec<String>>,
    _logs: Arc<Mutex<Vec<String>>>,
}

impl Harness {
    fn new(dir: &Path) -> Self {
        let (log, logs) = capture_logs();
        let config = json!({
            "plugin_dir": dir.to_string_lossy(),
            "state_dir": dir.to_string_lossy(),
            "plugins": ["dictation"],
        });
        let plugin = load_plugin(&config, "dictation", log.clone()).unwrap();
        assert!(plugin.roles.consumer, "dictation plugin must be a consumer");
        let commands = plugin.commands.clone();
        let consumer = LuaConsumer::from_plugin(plugin);
        let sink = Arc::new(RecordingSink::new());
        let dispatcher = Dispatcher::new(vec![consumer], sink.clone(), log.clone());
        Self {
            dispatcher,
            sink,
            commands,
            _logs: logs,
        }
    }

    fn send_event(&self, event: Event) {
        self.dispatcher.event(event);
        assert!(self.dispatcher.drain(Duration::from_secs(5)));
    }

    fn command(&self, name: &str) -> Vec<Action> {
        self.dispatcher.command(name, json!({}));
        assert!(self.dispatcher.drain(Duration::from_secs(5)));
        self.sink.actions()
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.dispatcher.close();
    }
}

fn event(
    name: &str,
    state: &str,
    tag: Option<Tag>,
    data: JsonMap<String, serde_json::Value>,
) -> Event {
    Event::lifecycle(name, 0, state, tag, data, json!({}))
}

#[test]
fn dictation_sets_prose_on_startup() {
    let dir = temp_dir("startup");
    let harness = Harness::new(&dir);
    harness.send_event(event("startup", "idle", None, JsonMap::new()));
    assert_eq!(harness.sink.actions(), vec![set_prose_action()]);
}

#[test]
fn dictation_defaults_session_start_to_prose() {
    let dir = temp_dir("start");
    let harness = Harness::new(&dir);
    assert_eq!(
        harness.commands,
        Some(vec!["end-paragraph".to_string()])
    );

    harness.send_event(event("session_start", "recording", None, JsonMap::new()));
    assert_eq!(
        harness.sink.actions(),
        vec![Action::Trigger {
            command: "tag".to_string(),
            args: [("name".to_string(), json!("prose"))]
                .into_iter()
                .collect(),
        }]
    );

    // Any non-prose tag observed at session start is reset to prose, so a
    // fast stop -> start cannot keep the previous tag.
    let dir = temp_dir("start-existing");
    let harness = Harness::new(&dir);
    harness.send_event(event(
        "session_start",
        "recording",
        Some(Tag::new("comment")),
        JsonMap::new(),
    ));
    assert_eq!(
        harness.sink.actions(),
        vec![Action::Trigger {
            command: "tag".to_string(),
            args: [("name".to_string(), json!("prose"))]
                .into_iter()
                .collect(),
        }]
    );
}

#[test]
fn dictation_reset_to_prose_on_stop_and_idle_error() {
    let dir = temp_dir("reset");
    let harness = Harness::new(&dir);
    harness.send_event(event(
        "session_start",
        "recording",
        Some(Tag::new("prose")),
        JsonMap::new(),
    ));
    harness.send_event(event(
        "session_stop",
        "idle",
        Some(Tag::new("thought")),
        JsonMap::new(),
    ));
    let expected = vec![Action::Trigger {
        command: "tag".to_string(),
        args: [("name".to_string(), json!("prose"))]
            .into_iter()
            .collect(),
    }];
    assert_eq!(harness.sink.actions(), expected);

    let dir = temp_dir("reset-error");
    let harness = Harness::new(&dir);
    harness.send_event(event(
        "error",
        "recording",
        Some(Tag::new("thought")),
        JsonMap::new(),
    ));
    assert!(harness.sink.actions().is_empty());
    harness.send_event(event(
        "error",
        "idle",
        Some(Tag::new("thought")),
        JsonMap::new(),
    ));
    assert_eq!(harness.sink.actions(), expected);

    // Already-prose stop is a no-op.
    let dir = temp_dir("reset-noop");
    let harness = Harness::new(&dir);
    harness.send_event(event(
        "session_stop",
        "idle",
        Some(Tag::new("prose")),
        JsonMap::new(),
    ));
    assert!(harness.sink.actions().is_empty());
}

fn set_prose_action() -> Action {
    Action::Trigger {
        command: "tag".to_string(),
        args: [("name".to_string(), json!("prose"))]
            .into_iter()
            .collect(),
    }
}

#[test]
fn dictation_preserves_explicit_idle_tag_at_session_start() {
    let dir = temp_dir("idle-selected-tag");
    let harness = Harness::new(&dir);
    let mut tag_data = JsonMap::new();
    tag_data.insert("name".to_string(), json!("thought"));
    harness.send_event(event(
        "tag",
        "idle",
        Some(Tag::new("thought")),
        tag_data,
    ));
    assert!(harness.sink.actions().is_empty());

    let mut start_data = JsonMap::new();
    start_data.insert("tag".to_string(), json!("thought"));
    harness.send_event(event(
        "session_start",
        "recording",
        Some(Tag::new("thought")),
        start_data,
    ));
    assert!(
        harness.sink.actions().is_empty(),
        "idle-selected tag must survive session start"
    );
}

#[test]
fn dictation_fast_stop_start_without_idle_tag_resets_to_prose() {
    let dir = temp_dir("fast-stop-start");
    let harness = Harness::new(&dir);
    let mut tag_data = JsonMap::new();
    tag_data.insert("name".to_string(), json!("thought"));
    harness.send_event(event(
        "tag",
        "recording",
        Some(Tag::new("thought")),
        tag_data,
    ));
    harness.send_event(event(
        "session_stop",
        "idle",
        Some(Tag::new("thought")),
        JsonMap::new(),
    ));
    let after_stop = harness.sink.actions();
    assert_eq!(after_stop, vec![set_prose_action()]);

    let mut start_data = JsonMap::new();
    start_data.insert("tag".to_string(), json!("thought"));
    harness.send_event(event(
        "session_start",
        "recording",
        Some(Tag::new("thought")),
        start_data,
    ));
    let after_start = harness.sink.actions();
    assert_eq!(after_start.len(), 2, "{after_start:?}");
    assert_eq!(
        after_start.last(),
        Some(&set_prose_action()),
        "a leftover mid-session tag must reset even if the stop reset was lost"
    );
}

#[test]
fn dictation_end_paragraph_command_breaks_and_resumes_prose() {
    let dir = temp_dir("end-paragraph");
    let harness = Harness::new(&dir);
    let actions = harness.command("end-paragraph");
    assert_eq!(
        actions,
        vec![Action::Boundary {
            paragraph_end: true,
            next_tag: Some("prose".to_string()),
            after: Vec::new(),
        }]
    );
    assert!(harness.sink.fatals().is_empty());

    // Other command names are ignored; command dispatch filters by declaration.
    let dir = temp_dir("end-paragraph-unknown");
    let harness = Harness::new(&dir);
    harness.dispatcher.command("marker", json!({}));
    assert!(harness.dispatcher.drain(Duration::from_secs(5)));
    assert!(harness.sink.actions().is_empty());
}
