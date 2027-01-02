use serde_json::{json, Map as JsonMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use sttpipe_toolkit::formatting::Tag;
use sttpipe_toolkit::formatting::{Formatter, FormatterChain};
use sttpipe_toolkit::plugin::dispatch::{ActionSink, Dispatcher, LuaConsumer};
use sttpipe_toolkit::plugin::format::LuaFormatter;
use sttpipe_toolkit::plugin::host::LogFn;
use sttpipe_toolkit::plugin::loader::{load_plugin, load_plugins};
use sttpipe_toolkit::stream::{Action, CoreSink, Event};

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "sttpipe-markdown-{}-{}-{}",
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

fn config_for(dir: &Path) -> serde_json::Value {
    json!({
        "plugin_dir": dir.to_string_lossy(),
        "state_dir": dir.to_string_lossy(),
        "markers_path": dir.join("markers.md").to_string_lossy(),
        "plugins": ["markdown"],
    })
}

#[test]
fn format_comment_and_thought() {
    let dir = temp_dir("format");
    let (log, _) = capture_logs();
    let plugin = load_plugin(&config_for(&dir), "markdown", log).unwrap();
    let format: mlua::Function = plugin.table.get("format").unwrap();
    let call = |tag: &str, raw: &str, final_: bool| -> Option<String> {
        format
            .call::<mlua::Value>((tag, raw, final_))
            .unwrap()
            .as_str()
            .map(|s| s.to_string())
    };

    assert_eq!(call("prose", " hi ", false), None);
    assert_eq!(call("note", "x", true), None);
    assert_eq!(call("thought", "  hello  ", false).unwrap(), "*hello");
    assert_eq!(call("thought", "a*b", true).unwrap(), "*a\\*b*");
    assert_eq!(call("comment", "a-", false).unwrap(), "<!-- a");
    assert_eq!(call("comment", "a--", false).unwrap(), "<!-- a- -");
    assert_eq!(call("comment", "a--b", true).unwrap(), "<!-- a- -b -->");
    assert_eq!(call("comment", "   ", true).unwrap(), "");
    assert_eq!(call("bullet", "  item one  ", false).unwrap(), "- item one");
    assert_eq!(call("bullet", "item", true).unwrap(), "- item");
    assert_eq!(call("numbered", "item", true).unwrap(), "1. item");
    assert_eq!(
        call("quote", "line one\nline two", true).unwrap(),
        "> line one\n> line two"
    );
    assert_eq!(call("heading", "Title", true).unwrap(), "## Title");
    assert_eq!(call("bullet", "   ", true).unwrap(), "");
    assert_eq!(call("bullet", "a\nb", true).unwrap(), "- a\n  b");
    assert_eq!(call("numbered", "a\nb", true).unwrap(), "1. a\n   b");
    assert_eq!(call("heading", "a\nb", true).unwrap(), "## a b");
}

#[derive(Default)]
struct RecordingSink {
    actions: Mutex<Vec<Action>>,
}

impl RecordingSink {
    fn actions(&self) -> Vec<Action> {
        self.actions.lock().unwrap().clone()
    }
}

impl ActionSink for RecordingSink {
    fn apply(&self, actions: Vec<Action>) {
        self.actions.lock().unwrap().extend(actions);
    }
    fn fatal(&self, _message: String) {}
}

struct Harness {
    dispatcher: Dispatcher,
    sink: Arc<RecordingSink>,
    markers_path: PathBuf,
    logs: Arc<Mutex<Vec<String>>>,
}

impl Harness {
    fn new(dir: &Path) -> Self {
        let (log, logs) = capture_logs();
        let plugin = load_plugin(&config_for(dir), "markdown", log.clone()).unwrap();
        let consumer = LuaConsumer::from_plugin(plugin);
        let sink = Arc::new(RecordingSink::default());
        let dispatcher = Dispatcher::new(vec![consumer], sink.clone(), log);
        Self {
            dispatcher,
            sink,
            markers_path: dir.join("markers.md"),
            logs,
        }
    }

    fn event(&self, name: &str, state: &str, tag: &str, data: JsonMap<String, serde_json::Value>) {
        self.dispatcher.event(Event::lifecycle(
            name,
            0,
            state,
            Tag::new(tag),
            data,
            json!({}),
        ));
    }

    fn command(&self, name: &str) -> Vec<Action> {
        self.dispatcher.command(name, json!({}));
        assert!(self.dispatcher.drain(Duration::from_secs(3)));
        self.sink.actions()
    }

    fn markers(&self) -> String {
        fs::read_to_string(&self.markers_path).unwrap_or_default()
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.dispatcher.close();
    }
}

#[test]
fn marker_while_recording_boundary_and_log() {
    let dir = temp_dir("marker");
    let harness = Harness::new(&dir);
    harness.event("session_start", "recording", "prose", JsonMap::new());
    assert!(harness.dispatcher.drain(Duration::from_secs(2)));

    let actions = harness.command("marker");
    assert_eq!(
        actions,
        vec![Action::Boundary {
            paragraph_end: false,
            next_tag: None,
            after: vec![Action::Command {
                name: "type_marker".to_string(),
                args: {
                    let mut map = JsonMap::new();
                    map.insert("number".to_string(), json!(1));
                    map
                },
            }],
        }]
    );

    let mut data = JsonMap::new();
    data.insert("tag".to_string(), json!("prose"));
    data.insert("text".to_string(), json!("Hello\nworld"));
    harness.event("segment_final", "recording", "prose", data);
    assert!(harness.dispatcher.drain(Duration::from_secs(2)));

    let text = harness.markers();
    assert!(text.starts_with("# sttpipe markers\n\n"), "{text:?}");
    assert!(
        text.lines().any(|line| {
            line.starts_with("- [M1] ") && line.ends_with(" [prose] \u{2014} Hello world")
        }),
        "{text:?}"
    );
}

#[test]
fn marker_while_idle_types_and_logs_no_utterance() {
    let dir = temp_dir("idle");
    let harness = Harness::new(&dir);
    harness.event("session_stop", "idle", "thought", JsonMap::new());
    assert!(harness.dispatcher.drain(Duration::from_secs(2)));

    let actions = harness.command("marker");
    assert_eq!(
        actions,
        vec![Action::Command {
            name: "type_marker".to_string(),
            args: {
                let mut map = JsonMap::new();
                map.insert("number".to_string(), json!(1));
                map
            },
        }]
    );
    let text = harness.markers();
    assert!(
        text.lines().any(|line| {
            line.starts_with("- [M1] ") && line.ends_with(" [thought] \u{2014} (no utterance)")
        }),
        "{text:?}"
    );
    assert!(harness.logs.lock().unwrap().is_empty());
}

#[test]
fn marker_numbering_continues_from_file() {
    let dir = temp_dir("continue");
    fs::write(
        dir.join("markers.md"),
        "# sttpipe markers\n\n- [M4] 2026-01-01 00:00:00 [prose] \u{2014} four\n",
    )
    .unwrap();
    let harness = Harness::new(&dir);
    harness.event("session_stop", "idle", "prose", JsonMap::new());
    assert!(harness.dispatcher.drain(Duration::from_secs(2)));
    let actions = harness.command("marker");
    assert!(matches!(
        &actions[0],
        Action::Command { name, args }
            if name == "type_marker" && args["number"] == json!(5)
    ));
    assert!(harness
        .markers()
        .lines()
        .any(|line| line.starts_with("- [M5] ")));
}

#[test]
fn marker_ignored_while_stopping() {
    let dir = temp_dir("stopping");
    let harness = Harness::new(&dir);
    harness.event("session_start", "recording", "prose", JsonMap::new());
    let mut data = JsonMap::new();
    data.insert("action".to_string(), json!("stop"));
    harness.event("session_toggle", "recording", "prose", data);
    assert!(harness.dispatcher.drain(Duration::from_secs(2)));
    let actions = harness.command("marker");
    assert!(actions.is_empty(), "{actions:?}");
    assert!(!harness.markers_path.exists());
}

#[test]
fn block_command_starts_new_segment_with_tag_while_recording() {
    let dir = temp_dir("block-recording");
    let harness = Harness::new(&dir);
    harness.event("session_start", "recording", "prose", JsonMap::new());
    assert!(harness.dispatcher.drain(Duration::from_secs(2)));

    let actions = harness.command("bullet");
    assert_eq!(
        actions,
        vec![Action::Boundary {
            paragraph_end: true,
            next_tag: Some("bullet".to_string()),
            after: Vec::new(),
        }]
    );
}

#[test]
fn block_command_sets_tag_while_idle() {
    let dir = temp_dir("block-idle");
    let harness = Harness::new(&dir);

    let actions = harness.command("quote");
    let mut args = JsonMap::new();
    args.insert("name".to_string(), json!("quote"));
    assert_eq!(
        actions,
        vec![Action::Trigger {
            command: "tag".to_string(),
            args,
        }]
    );
}

#[test]
fn markdown_loads_as_separate_formatter_and_consumer_hosts() {
    let dir = temp_dir("roles");
    let (log, _) = capture_logs();
    let loaded = load_plugins(&config_for(&dir), log).unwrap();
    assert_eq!(loaded.len(), 2);
    assert!(loaded
        .iter()
        .any(|p| p.roles.formatter && !p.roles.consumer));
    assert!(loaded
        .iter()
        .any(|p| p.roles.consumer && !p.roles.formatter));
}

#[test]
fn lua_formatter_chain_uses_markdown_and_plain_fallback() {
    let dir = temp_dir("chain");
    let (log, _) = capture_logs();
    let plugin = load_plugin(&config_for(&dir), "markdown", log).unwrap();
    let formatter = Arc::new(LuaFormatter::from_plugin(&plugin).unwrap());
    let chain = FormatterChain::new(vec![formatter]);
    assert_eq!(chain.format("thought", "a*b", true).unwrap(), "*a\\*b*");
    assert_eq!(chain.format("comment", "a--", false).unwrap(), "<!-- a- -");
    assert_eq!(chain.format("prose", "  hi  ", false).unwrap(), "hi");
    assert_eq!(chain.format("custom", " x ", true).unwrap(), "x");
}

#[test]
fn failing_formatter_disables_and_falls_back_to_plain() {
    let dir = temp_dir("bad-format");
    fs::write(
        dir.join("bad.lua"),
        "return { format = function(tag, raw, final_) return 42 end }\n",
    )
    .unwrap();
    let (log, logs) = capture_logs();
    let mut config = config_for(&dir);
    config["plugins"] = json!(["bad"]);
    let plugin = load_plugin(&config, "bad", log).unwrap();
    assert!(plugin.roles.formatter);
    let formatter = Arc::new(LuaFormatter::from_plugin(&plugin).unwrap());
    let chain = FormatterChain::new(vec![formatter]);
    assert_eq!(chain.format("comment", " hi ", true).unwrap(), "hi");
    assert_eq!(chain.format("comment", " hi ", true).unwrap(), "hi");
    let logs = logs.lock().unwrap();
    assert_eq!(
        logs.iter()
            .filter(|line| line.contains("formatter plugin bad disabled"))
            .count(),
        1,
        "{logs:?}"
    );
}

#[test]
fn idle_error_clears_stopping_and_pending_marker() {
    let dir = temp_dir("error-idle");
    let harness = Harness::new(&dir);
    harness.event("session_start", "recording", "prose", JsonMap::new());
    assert!(harness.dispatcher.drain(Duration::from_secs(2)));
    let initial = harness.command("marker");
    assert!(!initial.is_empty());
    // Enter the stopping state via a session_toggle stop event, then confirm
    // markers are ignored while stopping and that the idle error clears it.
    let mut stop = JsonMap::new();
    stop.insert("action".to_string(), json!("stop"));
    harness.event("session_toggle", "recording", "prose", stop);
    assert!(harness.dispatcher.drain(Duration::from_secs(2)));
    let while_stopping = harness.command("marker");
    assert_eq!(while_stopping.len(), initial.len());
    harness.event("error", "idle", "prose", JsonMap::new());
    assert!(harness.dispatcher.drain(Duration::from_secs(2)));

    // The failed session's pending marker must not log on a later segment_final.
    let mut data = JsonMap::new();
    data.insert("tag".to_string(), json!("prose"));
    data.insert("text".to_string(), json!("stale"));
    harness.event("segment_final", "idle", "prose", data);
    assert!(harness.dispatcher.drain(Duration::from_secs(2)));
    assert!(harness.markers().is_empty());

    // An idle error also clears stopping, so a marker command works again.
    let actions = harness.command("marker");
    assert!(matches!(
        actions.last(),
        Some(Action::Command { name, .. }) if name == "type_marker"
    ));
    assert!(harness
        .markers()
        .lines()
        .any(|line| line.ends_with(" [prose] \u{2014} (no utterance)")));
}

#[test]
fn marker_empty_segment_logs_no_utterance() {
    let dir = temp_dir("empty");
    let harness = Harness::new(&dir);
    harness.event("session_start", "recording", "comment", JsonMap::new());
    assert!(harness.dispatcher.drain(Duration::from_secs(2)));
    let _ = harness.command("marker");
    let mut data = JsonMap::new();
    data.insert("tag".to_string(), json!("comment"));
    data.insert("text".to_string(), json!(""));
    harness.event("segment_final", "recording", "comment", data);
    assert!(harness.dispatcher.drain(Duration::from_secs(2)));
    assert!(harness
        .markers()
        .lines()
        .any(|line| line.ends_with(" [comment] \u{2014} (no utterance)")));
}
