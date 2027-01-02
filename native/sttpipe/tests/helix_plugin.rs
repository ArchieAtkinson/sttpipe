use mlua::LuaSerdeExt;
use serde_json::{json, Value as JsonValue};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use sttpipe_toolkit::plugin::dispatch::{ActionSink, Dispatcher, LuaConsumer};
use sttpipe_toolkit::plugin::host::{CommandBackend, CommandProvider, InputService, LogFn};
use sttpipe_toolkit::plugin::loader::load_plugin;
use sttpipe_toolkit::stream::{CoreSink, OutputOp};

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "sttpipe-helix-{}-{}-{}",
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
    fatals: Mutex<Vec<String>>,
}

impl RecordingSink {
    fn fatals(&self) -> Vec<String> {
        self.fatals.lock().unwrap().clone()
    }
}

impl ActionSink for RecordingSink {
    fn apply(&self, _actions: Vec<sttpipe_toolkit::stream::Action>) {}

    fn fatal(&self, message: String) {
        self.fatals.lock().unwrap().push(message);
    }
}

#[derive(Debug)]
struct Call {
    t_ns: u128,
    argv: Vec<String>,
}

fn read_calls(log_path: &Path) -> Vec<Call> {
    let text = fs::read_to_string(log_path).unwrap_or_default();
    text.lines()
        .filter(|line| !line.is_empty())
        .map(|line| {
            let mut parts = line.split('\u{1f}');
            let t_ns = parts.next().unwrap().parse::<u128>().unwrap();
            let argv = parts.map(str::to_string).collect();
            Call { t_ns, argv }
        })
        .collect()
}

fn write_fake_wtype(dir: &Path, fail_on: Option<usize>) -> (PathBuf, PathBuf) {
    let script = dir.join("fake-wtype.sh");
    let log = dir.join("wtype.log");
    let count = dir.join("wtype.count");
    let fail_check = match fail_on {
        Some(n) => format!("if [ \"$n\" -eq {n} ]; then exit 1; fi\n"),
        None => String::new(),
    };
    let body = format!(
        r#"#!/bin/sh
log='{log}'
count='{count}'
n=0
if [ -f "$count" ]; then n=$(cat "$count"); fi
n=$((n + 1))
printf '%s\n' "$n" > "$count"
now=$(python3 -c 'import time; print(time.time_ns())')
sep=$(printf '\037')
{{
  printf '%s' "$now"
  for arg in "$@"; do
    printf '%s%s' "$sep" "$arg"
  done
  printf '\n'
}} >> "$log"
if [ "$2" = "BLOCK" ]; then sleep 0.3; fi
{fail_check}exit 0
"#,
        log = log.display(),
        count = count.display(),
    );
    fs::write(&script, body).unwrap();
    let mut perms = fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&script, perms).unwrap();
    (script, log)
}

fn config_for(dir: &Path, script: &Path, key_delay_ms: i64) -> JsonValue {
    json!({
        "plugin_dir": dir.to_string_lossy(),
        "state_dir": dir.to_string_lossy(),
        "plugins": ["helix"],
        "wtype_bin": script.to_string_lossy(),
        "key_delay_ms": key_delay_ms,
    })
}

struct Harness {
    dispatcher: Dispatcher,
    sink: Arc<RecordingSink>,
    log_path: PathBuf,
}

impl Harness {
    fn new(dir: &Path, key_delay_ms: i64, fail_on: Option<usize>) -> Self {
        let (script, log_path) = write_fake_wtype(dir, fail_on);
        let (log, _logs) = capture_logs();
        let config = config_for(dir, &script, key_delay_ms);
        let plugin = load_plugin(&config, "helix", log.clone()).unwrap();
        assert!(plugin.roles.consumer, "helix plugin must be a consumer");
        let consumer = LuaConsumer::from_plugin(plugin);
        let sink = Arc::new(RecordingSink::default());
        let dispatcher = Dispatcher::new(vec![consumer], sink.clone(), log.clone());
        Self {
            dispatcher,
            sink,
            log_path,
        }
    }

    fn send(&self, ops: Vec<OutputOp>) {
        for op in ops {
            self.dispatcher.output(op);
        }
        assert!(self.dispatcher.drain(Duration::from_secs(5)));
    }

    fn calls(&self) -> Vec<Call> {
        read_calls(&self.log_path)
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.dispatcher.close();
    }
}

fn argv(calls: &[Call]) -> Vec<Vec<String>> {
    calls.iter().map(|call| call.argv.clone()).collect()
}

fn strs(items: &[&[&str]]) -> Vec<Vec<String>> {
    items
        .iter()
        .map(|argv| argv.iter().map(|s| s.to_string()).collect())
        .collect()
}

fn append(text: &str) -> OutputOp {
    OutputOp::Append {
        segment: Some(0),
        text: text.to_string(),
    }
}

#[test]
fn helix_types_text_without_preparation() {
    let dir = temp_dir("types");
    let harness = Harness::new(&dir, 0, None);
    harness.send(vec![append("hi\nthere")]);
    assert_eq!(
        argv(&harness.calls()),
        strs(&[&["--", "hi"], &["-k", "Return"], &["--", "there"]])
    );
}

#[test]
fn delete_sends_backspaces() {
    let dir = temp_dir("delete2");
    let harness = Harness::new(&dir, 0, None);
    harness.send(vec![OutputOp::Replace {
        segment: 0,
        count: 2,
        text: String::new(),
    }]);
    assert_eq!(
        argv(&harness.calls()),
        strs(&[&["-k", "BackSpace"], &["-k", "BackSpace"]])
    );

    let dir0 = temp_dir("delete0");
    let harness0 = Harness::new(&dir0, 0, None);
    harness0.send(vec![OutputOp::Replace {
        segment: 0,
        count: 0,
        text: String::new(),
    }]);
    assert!(harness0.calls().is_empty());
}

#[test]
fn helix_replace_with_text_deletes_then_types() {
    let dir = temp_dir("replace-text");
    let harness = Harness::new(&dir, 0, None);

    // Queue the append and replace in one drained batch while the worker is
    // busy so the pending append text must flush before the replacement.
    harness.dispatcher.output(append("BLOCK"));
    let deadline = Instant::now() + Duration::from_secs(3);
    while read_calls(&harness.log_path).is_empty() {
        assert!(
            Instant::now() < deadline,
            "fake wtype BLOCK call never started"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    for op in [
        append("ab"),
        OutputOp::Replace {
            segment: 0,
            count: 2,
            text: "xy".to_string(),
        },
    ] {
        harness.dispatcher.output(op);
    }
    assert!(harness.dispatcher.drain(Duration::from_secs(5)));
    assert_eq!(
        argv(&harness.calls()),
        strs(&[
            &["--", "BLOCK"],
            &["--", "ab"],
            &["-k", "BackSpace"],
            &["-k", "BackSpace"],
            &["--", "xy"],
        ])
    );
}

#[test]
fn marker_steps_order() {
    let dir = temp_dir("marker");
    let harness = Harness::new(&dir, 0, None);
    harness.send(vec![OutputOp::Command {
        name: "type_marker".to_string(),
        args: json!({"number": 1}),
    }]);
    assert_eq!(
        argv(&harness.calls()),
        strs(&[
            &["--", "[M1] "],
            &["-k", "Escape"],
            &["-M", "ctrl", "-k", "s", "-m", "ctrl"],
            &["-k", "i"],
        ])
    );
}

#[test]
fn jumplist_and_unknown_command() {
    let dir = temp_dir("commands");
    let (script, log_path) = write_fake_wtype(&dir, None);
    let (log, logs) = capture_logs();
    let config = config_for(&dir, &script, 0);
    let plugin = load_plugin(&config, "helix", log).unwrap();
    let lua = plugin.host.lua();
    let on_command: mlua::Function = plugin.table.get("on_command").unwrap();
    let args: mlua::Value = lua.to_value(&json!({})).unwrap();

    let handled: bool = on_command.call(("jumplist", args.clone())).unwrap();
    assert!(handled);
    let unknown: bool = on_command.call(("bogus", args)).unwrap();
    assert!(!unknown);

    assert_eq!(
        argv(&read_calls(&log_path)),
        strs(&[
            &["-k", "Escape"],
            &["-M", "ctrl", "-k", "s", "-m", "ctrl"],
            &["-k", "i"],
        ])
    );
    let logs = logs.lock().unwrap();
    assert!(
        logs.iter()
            .any(|line| line == "unsupported plugin command: bogus"),
        "logs: {logs:?}"
    );
}

#[test]
fn helix_on_ops_coalesces_text_only_batches() {
    let dir = temp_dir("coalesce");
    let harness = Harness::new(&dir, 0, None);

    // Keep the worker occupied while queuing the batch so the queued append
    // ops are drained together and text merges before the marker barrier.
    harness.dispatcher.output(append("BLOCK"));
    let deadline = Instant::now() + Duration::from_secs(3);
    while read_calls(&harness.log_path).is_empty() {
        assert!(
            Instant::now() < deadline,
            "fake wtype BLOCK call never started"
        );
        std::thread::sleep(Duration::from_millis(5));
    }

    for op in [
        append("a "),
        append("b"),
        OutputOp::Command {
            name: "type_marker".to_string(),
            args: json!({"number": 1}),
        },
        append("c"),
        OutputOp::Replace {
            segment: 0,
            count: 1,
            text: String::new(),
        },
    ] {
        harness.dispatcher.output(op);
    }
    assert!(harness.dispatcher.drain(Duration::from_secs(5)));

    assert_eq!(
        argv(&harness.calls()),
        strs(&[
            &["--", "BLOCK"],
            &["--", "a b"],
            &["--", "[M1] "],
            &["-k", "Escape"],
            &["-M", "ctrl", "-k", "s", "-m", "ctrl"],
            &["-k", "i"],
            &["--", "c"],
            &["-k", "BackSpace"],
        ])
    );
}

#[test]
fn helix_key_delay_between_steps() {
    let dir = temp_dir("delay");
    let harness = Harness::new(&dir, 40, None);
    harness.send(vec![append("a\nb")]);
    let calls = harness.calls();
    assert_eq!(
        argv(&calls),
        strs(&[&["--", "a"], &["-k", "Return"], &["--", "b"]])
    );
    assert_eq!(calls.len(), 3);
    for pair in calls.windows(2) {
        let delta_ns = pair[1].t_ns - pair[0].t_ns;
        assert!(
            delta_ns >= 35_000_000,
            "delta was {} ms",
            delta_ns as f64 / 1_000_000.0
        );
    }
    drop(harness);

    // A single-step batch must not sleep after its last (only) step.
    let dir_single = temp_dir("delay-single");
    let single = Harness::new(&dir_single, 500, None);
    let started = Instant::now();
    single.send(vec![append("x")]);
    let elapsed = started.elapsed();
    assert_eq!(argv(&single.calls()), strs(&[&["--", "x"]]));
    assert!(
        elapsed < Duration::from_millis(350),
        "slept after last step: {elapsed:?}"
    );
}

#[test]
fn helix_wtype_failure_marks_fatal() {
    let dir = temp_dir("fatal");
    let harness = Harness::new(&dir, 0, Some(2));
    harness.send(vec![append("one\ntwo")]);

    let fatals = harness.sink.fatals();
    assert_eq!(fatals.len(), 1, "fatals: {fatals:?}");
    assert!(fatals[0].contains("failed"), "fatals: {fatals:?}");
    assert_eq!(
        argv(&harness.calls()),
        strs(&[&["--", "one"], &["-k", "Return"]])
    );

    harness.send(vec![append("after")]);
    assert_eq!(
        argv(&harness.calls()),
        strs(&[&["--", "one"], &["-k", "Return"]])
    );
}

#[test]
fn helix_silently_ignores_generic_commands_in_ops() {
    let dir = temp_dir("generic-ops-commands");
    let (script, log_path) = write_fake_wtype(&dir, None);
    let (log, logs) = capture_logs();
    let config = config_for(&dir, &script, 0);
    let plugin = load_plugin(&config, "helix", log).unwrap();
    let lua = plugin.host.lua();
    let on_ops: mlua::Function = plugin.table.get("on_ops").unwrap();
    let ops: mlua::Value = lua
        .to_value(&json!([
            {"op": "command", "name": "marker", "args": {}},
            {"op": "command", "name": "end-paragraph", "args": {}},
            {"op": "append", "segment": 0, "text": "typed"},
        ]))
        .unwrap();
    on_ops.call::<()>(ops).unwrap();
    assert_eq!(argv(&read_calls(&log_path)), strs(&[&["--", "typed"]]));
    let logs = logs.lock().unwrap();
    assert!(
        !logs
            .iter()
            .any(|line| line.contains("unsupported plugin command")),
        "logs: {logs:?}"
    );
}

#[test]
fn helix_pastes_routed_target_as_one_paste() {
    let dir = temp_dir("routed");
    let focus = dir.join("focus.sh");
    fs::write(
        &focus,
        "#!/bin/sh\nprintf '{\"app_id\":\"foot\",\"title\":\"hx main.rs\"}'\n",
    )
    .unwrap();
    let recorder = dir.join("rec.sh");
    let log = dir.join("rec.log");
    fs::write(
        &recorder,
        format!(
            "#!/bin/sh\n{{ printf '%s' \"$*\" | tr '\\n' '~'; printf '\\n'; }} >> {}\n",
            log.display()
        ),
    )
    .unwrap();
    for script in [&focus, &recorder] {
        let mut perms = fs::metadata(script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(script, perms).unwrap();
    }
    let (logfn, _logs) = capture_logs();
    let focus_s = focus.to_string_lossy().into_owned();
    let recorder_s = recorder.to_string_lossy().into_owned();
    let config = json!({
        "plugin_dir": dir.to_string_lossy(),
        "state_dir": dir.to_string_lossy(),
        "plugins": ["helix"],
        "input": {
            "backend": "command",
            "text": [recorder_s, "--"],
            "key": [recorder_s, "key"],
        },
        "focus": { "provider": "command", "query": [focus_s] },
        "routes": [ { "when": { "title": "hx" }, "backend": "command" } ],
    });
    let plugin = load_plugin(&config, "helix", logfn.clone()).unwrap();
    let service = InputService::new("command");
    service.register(Arc::new(CommandBackend::new(
        vec![recorder_s.clone(), "--".to_string()],
        vec![recorder_s.clone(), "key".to_string()],
    )));
    plugin.host.set_input_service(Arc::new(service));
    plugin
        .host
        .set_context_provider(Arc::new(CommandProvider::new(vec![focus_s])));
    let consumer = LuaConsumer::from_plugin(plugin);
    let sink = Arc::new(RecordingSink::default());
    let dispatcher = Dispatcher::new(vec![consumer], sink, logfn);
    dispatcher.output(OutputOp::Append {
        segment: Some(0),
        text: "hi\nthere".to_string(),
    });
    assert!(dispatcher.drain(Duration::from_secs(5)));
    dispatcher.close();
    let recorded = fs::read_to_string(&log).unwrap();
    assert_eq!(
        recorded.lines().collect::<Vec<_>>(),
        vec!["key Escape", "key i", "-- hi~there"],
        "recorded: {recorded:?}"
    );
}

#[test]
fn helix_leave_mode_normal_returns_to_normal() {
    let dir = temp_dir("routed-normal");
    let focus = dir.join("focus.sh");
    fs::write(
        &focus,
        "#!/bin/sh\nprintf '{\"app_id\":\"foot\",\"title\":\"hx main.rs\"}'\n",
    )
    .unwrap();
    let recorder = dir.join("rec.sh");
    let log = dir.join("rec.log");
    fs::write(
        &recorder,
        format!(
            "#!/bin/sh\n{{ printf '%s' \"$*\" | tr '\\n' '~'; printf '\\n'; }} >> {}\n",
            log.display()
        ),
    )
    .unwrap();
    for script in [&focus, &recorder] {
        let mut perms = fs::metadata(script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(script, perms).unwrap();
    }
    let (logfn, _logs) = capture_logs();
    let focus_s = focus.to_string_lossy().into_owned();
    let recorder_s = recorder.to_string_lossy().into_owned();
    let config = json!({
        "plugin_dir": dir.to_string_lossy(),
        "state_dir": dir.to_string_lossy(),
        "plugins": ["helix"],
        "plugin_config": { "helix": { "leave_mode": "normal" } },
        "input": {
            "backend": "command",
            "text": [recorder_s, "--"],
            "key": [recorder_s, "key"],
        },
        "focus": { "provider": "command", "query": [focus_s] },
        "routes": [ { "when": { "title": "hx" }, "backend": "command" } ],
    });
    let plugin = load_plugin(&config, "helix", logfn.clone()).unwrap();
    let service = InputService::new("command");
    service.register(Arc::new(CommandBackend::new(
        vec![recorder_s.clone(), "--".to_string()],
        vec![recorder_s.clone(), "key".to_string()],
    )));
    plugin.host.set_input_service(Arc::new(service));
    plugin
        .host
        .set_context_provider(Arc::new(CommandProvider::new(vec![focus_s])));
    let consumer = LuaConsumer::from_plugin(plugin);
    let sink = Arc::new(RecordingSink::default());
    let dispatcher = Dispatcher::new(vec![consumer], sink, logfn);
    dispatcher.output(OutputOp::Append {
        segment: Some(0),
        text: "hi".to_string(),
    });
    assert!(dispatcher.drain(Duration::from_secs(5)));
    dispatcher.close();
    let recorded = fs::read_to_string(&log).unwrap();
    assert_eq!(
        recorded.lines().collect::<Vec<_>>(),
        vec!["key Escape", "key i", "-- hi", "key Escape"],
        "recorded: {recorded:?}"
    );
}
