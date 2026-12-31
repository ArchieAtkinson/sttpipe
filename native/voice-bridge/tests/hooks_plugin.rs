use voice_bridge_toolkit::plugin::dispatch::{ActionSink, Dispatcher, LuaConsumer};
use voice_bridge_toolkit::plugin::host::LogFn;
use voice_bridge_toolkit::plugin::loader::{load_plugin, load_plugins};
use serde_json::{json, Map as JsonMap, Value as JsonValue};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use voice_bridge_toolkit::formatting::Tag;
use voice_bridge_toolkit::stream::{Action, CoreSink, Event};

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "voice-bridge-hooks-{}-{}-{}",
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

fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, body).unwrap();
    let mut perms = fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).unwrap();
    path
}

fn quoted(path: &Path) -> String {
    format!("'{}'", path.display())
}

#[derive(Default)]
struct RecordingSink {
    actions: Mutex<Vec<Action>>,
    fatals: Mutex<Vec<String>>,
}

impl RecordingSink {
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
    fn new(dir: &Path, hooks: JsonValue, timeout_ms: i64) -> Self {
        let (log, logs) = capture_logs();
        let config = json!({
            "plugin_dir": dir.to_string_lossy(),
            "state_dir": dir.to_string_lossy(),
            "plugins": ["hooks"],
            "hook_timeout_ms": timeout_ms,
            "hooks": hooks,
        });
        let plugin = load_plugin(&config, "hooks", log.clone()).unwrap();
        assert!(plugin.roles.consumer, "hooks plugin must be a consumer");
        let consumer = LuaConsumer::from_plugin(plugin);
        let sink = Arc::new(RecordingSink::default());
        let dispatcher = Dispatcher::new(vec![consumer], sink.clone(), log.clone());
        Self {
            dispatcher,
            sink,
            logs,
        }
    }

    fn send(&self, event: Event) {
        self.dispatcher.event(event);
        assert!(self.dispatcher.drain(Duration::from_secs(6)));
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.dispatcher.close();
    }
}

fn event(name: &str, data: JsonMap<String, JsonValue>) -> Event {
    Event::lifecycle(name, 16, "recording", Tag::prose(), data, json!({}))
}

fn wait_until(timeout: Duration, cond: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if cond() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_log_count(logs: &Arc<Mutex<Vec<String>>>, count: usize, timeout: Duration) -> bool {
    wait_until(timeout, || logs.lock().unwrap().len() >= count)
}

#[test]
fn hooks_sends_payload_and_returns_actions() {
    let dir = temp_dir("payload");
    let payload_path = dir.join("payload.json");
    let script = write_script(
        &dir,
        "hook.sh",
        &format!(
            "#!/bin/sh\ncat > '{}'\nprintf '%s' '[{{\"op\":\"append\",\"text\":\" [hooked]\"}}]'\n",
            payload_path.display()
        ),
    );
    let harness = Harness::new(&dir, json!({"marker": [quoted(&script)]}), 2000);
    let mut data = JsonMap::new();
    data.insert("number".to_string(), json!(1));
    harness.send(event("marker", data));

    assert_eq!(
        harness.sink.actions(),
        vec![Action::Append {
            text: " [hooked]".to_string()
        }]
    );
    let payload: JsonValue =
        serde_json::from_str(&fs::read_to_string(&payload_path).unwrap()).unwrap();
    assert_eq!(payload["event"], json!("marker"));
    assert_eq!(payload["at_sample"], json!(16));
    assert_eq!(payload["at_ms"], json!(1.0));
    assert_eq!(payload["state"], json!("recording"));
    assert_eq!(payload["tag"], json!("prose"));
    assert_eq!(payload["data"]["number"], json!(1));
    assert!(payload["timeline"].is_object());
    assert!(harness.sink.fatals().is_empty());
}

#[test]
fn hooks_parse_actions_all_ops() {
    let dir = temp_dir("all-ops");
    let out = r#"[{"op":"append","text":"x"},{"op":"remove","count":2},{"op":"replace","count":1,"text":"y"},{"op":"trigger","command":"tag","args":{"name":"thought"}},{"op":"command","name":"jumplist","args":{}}]"#;
    let script = write_script(
        &dir,
        "all.sh",
        &format!("#!/bin/sh\nprintf '%s' '{}'\n", out),
    );
    let harness = Harness::new(&dir, json!({"marker": [quoted(&script)]}), 2000);
    harness.send(event("marker", JsonMap::new()));

    let mut trigger_args = JsonMap::new();
    trigger_args.insert("name".to_string(), json!("thought"));
    assert_eq!(
        harness.sink.actions(),
        vec![
            Action::Append {
                text: "x".to_string()
            },
            Action::Remove { count: 2 },
            Action::Replace {
                count: 1,
                text: "y".to_string()
            },
            Action::Trigger {
                command: "tag".to_string(),
                args: trigger_args,
            },
            Action::Command {
                name: "jumplist".to_string(),
                args: JsonMap::new(),
            },
        ]
    );
    assert!(harness.logs.lock().unwrap().is_empty());
}

#[test]
fn hooks_parse_generic_event_action() {
    let dir = temp_dir("event-action");
    let out = r#"[{"op":"event","name":"silence"},{"op":"event","name":"silence","data":{"duration_ms":120}}]"#;
    let script = write_script(
        &dir,
        "silence.sh",
        &format!("#!/bin/sh\nprintf '%s' '{}'\n", out),
    );
    let harness = Harness::new(&dir, json!({"marker": [quoted(&script)]}), 2000);
    harness.send(event("marker", JsonMap::new()));
    assert_eq!(
        harness.sink.actions(),
        vec![
            Action::Event {
                name: "silence".to_string(),
                data: serde_json::Map::new(),
                at_sample: None,
            },
            Action::Event {
                name: "silence".to_string(),
                data: [("duration_ms".to_string(), json!(120))].into_iter().collect(),
                at_sample: None,
            },
        ]
    );
    assert!(harness.logs.lock().unwrap().is_empty());
}

#[test]
fn hooks_accept_generic_event_names() {
    let dir = temp_dir("generic-events");
    let (log, _) = capture_logs();
    let config = json!({
        "plugin_dir": dir.to_string_lossy(),
        "state_dir": dir.to_string_lossy(),
        "plugins": ["hooks"],
        "hook_timeout_ms": 2000,
        "hooks": {
            "error": ["/bin/true"],
            "silence_start": ["/bin/true"],
            "silence_tick": ["/bin/true"],
            "custom_event": ["/bin/true"],
        },
    });
    let loaded = load_plugins(&config, log).expect("generic event names are valid");
    assert_eq!(loaded.len(), 1);
}

#[test]
fn hooks_empty_action_list_returns_no_actions() {
    let dir = temp_dir("empty-list");
    let script = write_script(
        &dir,
        "empty.sh",
        "#!/bin/sh\nprintf '%s' '[]'\n",
    );
    let harness = Harness::new(&dir, json!({"marker": [quoted(&script)]}), 2000);
    harness.send(event("marker", JsonMap::new()));
    assert!(harness.sink.actions().is_empty());
    assert!(harness.logs.lock().unwrap().is_empty());
}

#[test]
fn hooks_parse_actions_rejects_bad_output() {
    let dir = temp_dir("bad-output");
    let script = write_script(&dir, "echo.sh", "#!/bin/sh\nprintf '%s' \"$1\"\n");
    let cases = [
        ("not json", "invalid hook action JSON:"),
        ("{}", "hook actions must be a JSON list"),
        ("[1]", "each hook action must be an object"),
        (
            r#"[{"op":"append"}]"#,
            "hook action field 'text' must be a string",
        ),
        (r#"[{"op":"nope"}]"#, "unknown hook action op: 'nope'"),
        (
            r#"[{"op":"remove","count":true}]"#,
            "hook action field 'count' must be a non-negative integer",
        ),
        (
            r#"[{"op":"remove","count":-1}]"#,
            "hook action field 'count' must be a non-negative integer",
        ),
        (
            r#"[{"op":"remove","count":1.5}]"#,
            "hook action field 'count' must be a non-negative integer",
        ),
        (
            r#"[{"op":"append","text":7}]"#,
            "hook action field 'text' must be a string",
        ),
        (
            r#"[{"op":"trigger","command":"tag","args":[]}]"#,
            "hook action field 'args' must be an object",
        ),
    ];
    let commands: Vec<String> = cases
        .iter()
        .map(|(bad, _)| format!("{} '{}'", quoted(&script), bad))
        .collect();
    let harness = Harness::new(&dir, json!({"marker": commands}), 2000);
    harness.send(event("marker", JsonMap::new()));

    assert!(
        wait_log_count(&harness.logs, cases.len(), Duration::from_secs(3)),
        "logs: {:?}",
        harness.logs.lock().unwrap()
    );
    let logs = harness.logs.lock().unwrap().clone();
    for (_, expected) in cases {
        assert!(
            logs.iter().any(|line| line.contains(expected)),
            "missing {expected:?} in logs: {logs:?}"
        );
    }
    assert!(harness.sink.actions().is_empty());
    assert!(!logs.iter().any(|line| line.contains("disabled")));
}

#[test]
fn hooks_failures_logged_and_ignored() {
    let dir = temp_dir("failures");
    let bad = write_script(
        &dir,
        "bad.sh",
        "#!/bin/sh\nprintf '%s' 'not json'\n",
    );
    let failed = write_script(&dir, "fail.sh", "#!/bin/sh\nexit 3\n");
    let slow = write_script(&dir, "slow.sh", "#!/bin/sh\nsleep 5\n");
    let good = write_script(
        &dir,
        "good.sh",
        "#!/bin/sh\nprintf '%s' '[{\"op\":\"append\",\"text\":\"after\"}]'\n",
    );
    let bad_cmd = quoted(&bad);
    let failed_cmd = quoted(&failed);
    let slow_cmd = quoted(&slow);
    let good_cmd = quoted(&good);
    let harness = Harness::new(
        &dir,
        json!({
            "marker": [bad_cmd.clone(), failed_cmd.clone(), slow_cmd.clone()],
            "tag": [good_cmd],
        }),
        300,
    );
    let started = Instant::now();
    harness.dispatcher.event(event("marker", JsonMap::new()));
    assert!(
        wait_log_count(&harness.logs, 3, Duration::from_secs(5)),
        "logs: {:?}",
        harness.logs.lock().unwrap()
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "timeout did not cut off the slow hook"
    );
    {
        let logs = harness.logs.lock().unwrap().clone();
        assert!(
            logs.iter()
                .any(|line| line.contains("invalid hook action JSON:")),
            "logs: {logs:?}"
        );
        let failed_line = format!("hook command failed (3): {failed_cmd}");
        assert!(
            logs.iter().any(|line| line == &failed_line),
            "missing {failed_line:?} in logs: {logs:?}"
        );
        let timeout_line = format!("hook command timed out: {slow_cmd}");
        assert!(
            logs.iter().any(|line| line == &timeout_line),
            "missing {timeout_line:?} in logs: {logs:?}"
        );
        assert!(
            logs.iter().any(|line| line.contains(&bad_cmd)),
            "bad hook command not named in logs: {logs:?}"
        );
    }
    assert!(harness.sink.actions().is_empty());

    // The plugin stays enabled for later events.
    harness.dispatcher.event(event("tag", JsonMap::new()));
    assert!(wait_until(Duration::from_secs(3), || !harness
        .sink
        .actions()
        .is_empty()));
    assert_eq!(
        harness.sink.actions(),
        vec![Action::Append {
            text: "after".to_string()
        }]
    );
    assert!(harness.dispatcher.drain(Duration::from_secs(3)));
    assert!(!harness
        .logs
        .lock()
        .unwrap()
        .iter()
        .any(|line| line.contains("disabled")));
}

#[test]
fn hooks_concurrent_jobs_apply_actions_out_of_order() {
    let dir = temp_dir("concurrent");
    let slow = write_script(
        &dir,
        "slow.sh",
        "#!/bin/sh\nsleep 0.3\nprintf '%s' '[{\"op\":\"append\",\"text\":\"slow\"}]'\n",
    );
    let fast = write_script(
        &dir,
        "fast.sh",
        "#!/bin/sh\nprintf '%s' '[{\"op\":\"append\",\"text\":\"fast\"}]'\n",
    );
    let harness = Harness::new(
        &dir,
        json!({"marker": [quoted(&slow), quoted(&fast)]}),
        2000,
    );
    let started = Instant::now();
    harness.send(event("marker", JsonMap::new()));
    assert!(
        started.elapsed() >= Duration::from_millis(250),
        "drain returned before the slow hook finished"
    );
    assert_eq!(
        harness.sink.actions(),
        vec![
            Action::Append {
                text: "fast".to_string()
            },
            Action::Append {
                text: "slow".to_string()
            },
        ]
    );
}

#[test]
fn hooks_validate_rejects_empty_event_name() {
    let dir = temp_dir("validate");
    let (log, _) = capture_logs();
    let config = json!({
        "plugin_dir": dir.to_string_lossy(),
        "state_dir": dir.to_string_lossy(),
        "plugins": ["hooks"],
        "hook_timeout_ms": 2000,
        "hooks": {" ": ["/bin/true"]},
    });
    let err = match load_plugins(&config, log) {
        Ok(_) => panic!("empty hook event name should abort startup"),
        Err(err) => err,
    };
    assert_eq!(
        err,
        "plugin hooks validate failed: hook event name must be a non-empty string"
    );
}

#[test]
fn hooks_ignores_events_after_close() {
    let dir = temp_dir("closed");
    let ran = dir.join("ran");
    let script = write_script(
        &dir,
        "hook.sh",
        &format!(
            "#!/bin/sh\ntouch '{}'\nprintf '%s' '[{{\"op\":\"append\",\"text\":\"late\"}}]'\n",
            ran.display()
        ),
    );
    let harness = Harness::new(&dir, json!({"marker": [quoted(&script)]}), 2000);
    harness.dispatcher.close();
    harness.dispatcher.event(event("marker", JsonMap::new()));
    std::thread::sleep(Duration::from_millis(150));
    assert!(harness.sink.actions().is_empty());
    assert!(!ran.exists(), "hook ran after dispatcher close");
}
