use super::*;
use crate::host::KvStore;
use crate::host::LogFn;
use crate::host::TimerService;
use crate::loader::load_plugin;
use serde_json::{json, Map as JsonMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use sttpipe_dictation::display::DisplayStore;
use sttpipe_dictation::formatting::Tag;
use sttpipe_dictation::stream::{Action, CoreSink, Event, OutputOp};
use sttpipe_dictation::tokens::Token;

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "sttpipe-dispatch-{}-{}-{}",
        std::process::id(),
        tag,
        n
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn config_for(dir: &Path) -> JsonValue {
    json!({
        "plugin_dir": dir.to_string_lossy(),
        "state_dir": dir.to_string_lossy(),
        "plugins": [],
    })
}

fn capture_logs() -> (LogFn, Arc<Mutex<Vec<String>>>) {
    let logs = Arc::new(Mutex::new(Vec::new()));
    let captured = logs.clone();
    let log: LogFn = Arc::new(move |line: &str| {
        captured.lock().unwrap().push(line.to_string());
    });
    (log, logs)
}

fn load_consumer(dir: &Path, name: &str, body: &str, log: LogFn) -> LuaConsumer {
    std::fs::write(dir.join(format!("{name}.lua")), body).unwrap();
    let plugin = load_plugin(&config_for(dir), name, log).unwrap();
    LuaConsumer::from_plugin(plugin)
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

fn wait_log(logs: &Arc<Mutex<Vec<String>>>, needle: &str, timeout: Duration) -> bool {
    wait_until(timeout, || {
        logs.lock()
            .unwrap()
            .iter()
            .any(|line| line.contains(needle))
    })
}

struct SessionSink {
    current: std::sync::atomic::AtomicU64,
    applied: Mutex<Vec<(u64, Action)>>,
    dropped: Mutex<Vec<(u64, Action)>>,
}

impl SessionSink {
    fn new(current: u64) -> Self {
        Self {
            current: std::sync::atomic::AtomicU64::new(current),
            applied: Mutex::new(Vec::new()),
            dropped: Mutex::new(Vec::new()),
        }
    }
}

impl ActionSink for SessionSink {
    fn apply(&self, actions: Vec<Action>) {
        self.applied
            .lock()
            .unwrap()
            .extend(actions.into_iter().map(|a| (0, a)));
    }

    fn apply_for_session(&self, session: u64, actions: Vec<Action>) {
        use std::sync::atomic::Ordering;
        if session == self.current.load(Ordering::SeqCst) {
            self.applied
                .lock()
                .unwrap()
                .extend(actions.into_iter().map(|a| (session, a)));
        } else {
            self.dropped
                .lock()
                .unwrap()
                .extend(actions.into_iter().map(|a| (session, a)));
        }
    }

    fn fatal(&self, _message: String) {}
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

#[test]
fn dispatcher_batches_consecutive_ops_preserving_order() {
    let dir = temp_dir("batch");
    let (log, logs) = capture_logs();
    let consumer = load_consumer(
        &dir,
        "batcher",
        r#"
            local vb = require("sttpipe")
            return {
              on_event = function(event)
                if event.event == "block" then
                  vb.log("blocking")
                  vb.sleep(0.2)
                end
              end,
              on_ops = function(ops)
                local parts = {}
                for _, op in ipairs(ops) do
                  if op.op == "append" then
                    table.insert(parts, op.text)
                  elseif op.op == "marker" then
                    table.insert(parts, "m" .. tostring(op.number))
                  else
                    table.insert(parts, op.op)
                  end
                end
                vb.log("batch:" .. table.concat(parts, ",") .. ":" .. tostring(#ops))
              end,
            }
            "#,
        log.clone(),
    );
    let sink = Arc::new(RecordingSink::new());
    let dispatcher = Dispatcher::new(vec![consumer], sink.clone(), log.clone());

    dispatcher.event(Event::lifecycle(
        "block",
        0,
        "recording",
        Tag::prose(),
        JsonMap::new(),
        json!({}),
    ));
    assert!(wait_log(&logs, "blocking", Duration::from_secs(2)));

    dispatcher.output(OutputOp::Append {
        segment: Some(0),
        text: "a".to_string(),
    });
    dispatcher.output(OutputOp::Append {
        segment: Some(0),
        text: "b".to_string(),
    });
    dispatcher.output(OutputOp::Command {
        name: "marker".to_string(),
        args: json!({}),
    });
    dispatcher.output(OutputOp::Append {
        segment: Some(0),
        text: "c".to_string(),
    });

    assert!(wait_log(&logs, "batch:c:1", Duration::from_secs(2)));
    assert!(dispatcher.drain(Duration::from_secs(2)));
    {
        let captured = logs.lock().unwrap();
        let batches: Vec<&String> = captured
            .iter()
            .filter(|line| line.starts_with("batch:"))
            .collect();
        assert_eq!(
            batches,
            vec![&"batch:a,b:2".to_string(), &"batch:c:1".to_string()]
        );
    }
    dispatcher.close();
}

#[test]
fn event_delivered_alone_with_event_key_and_at_ms() {
    let dir = temp_dir("event");
    let (log, logs) = capture_logs();
    let consumer = load_consumer(
        &dir,
        "events",
        r#"
            local vb = require("sttpipe")
            return {
              on_event = function(event)
                if event.event == "block" then
                  vb.log("blocking")
                  vb.sleep(0.2)
                  return nil
                end
                assert(event.name == nil)
                assert(event.at_ms == 10.0)
                vb.log(
                  "event:" .. tostring(event.event)
                    .. ":" .. string.format("%.3f", event.at_ms)
                    .. ":" .. tostring(event.name)
                    .. ":" .. event.state
                    .. ":" .. event.tag
                    .. ":" .. tostring(event.data.name)
                )
                return { { op = "append", text = "ev-action" } }
              end,
              on_ops = function(ops)
                local parts = {}
                for _, op in ipairs(ops) do
                  table.insert(parts, op.text or op.op)
                end
                local joined = table.concat(parts, ",")
                vb.log("ops:" .. joined)
                return { { op = "append", text = "act:" .. joined } }
              end,
            }
            "#,
        log.clone(),
    );
    let sink = Arc::new(RecordingSink::new());
    let dispatcher = Dispatcher::new(vec![consumer], sink.clone(), log.clone());

    dispatcher.event(Event::lifecycle(
        "block",
        0,
        "recording",
        Tag::prose(),
        JsonMap::new(),
        json!({}),
    ));
    assert!(wait_log(&logs, "blocking", Duration::from_secs(2)));

    dispatcher.output(OutputOp::Append {
        segment: Some(0),
        text: "a".to_string(),
    });
    let mut data = JsonMap::new();
    data.insert("name".to_string(), json!("thought"));
    dispatcher.event(Event::lifecycle(
        "tag",
        160,
        "recording",
        Tag::prose(),
        data,
        json!({"events": [], "tokens": []}),
    ));
    dispatcher.output(OutputOp::Append {
        segment: Some(0),
        text: "b".to_string(),
    });

    assert!(wait_log(
        &logs,
        "event:tag:10.000:nil:recording:prose:thought",
        Duration::from_secs(2)
    ));
    assert!(dispatcher.drain(Duration::from_secs(2)));
    {
        let captured = logs.lock().unwrap();
        let lines: Vec<&String> = captured
            .iter()
            .filter(|line| line.starts_with("ops:") || line.starts_with("event:tag"))
            .collect();
        assert_eq!(
            lines,
            vec![
                &"ops:a".to_string(),
                &"event:tag:10.000:nil:recording:prose:thought".to_string(),
                &"ops:b".to_string(),
            ]
        );
    }
    let actions = sink.actions();
    assert!(actions.contains(&Action::Append {
        text: "ev-action".to_string(),
    }));
    assert!(actions.contains(&Action::Append {
        text: "act:a".to_string(),
    }));
    assert!(actions.contains(&Action::Append {
        text: "act:b".to_string(),
    }));
    dispatcher.close();
}

#[test]
fn command_returns_handled_and_dispatcher_logs_nothing() {
    let dir = temp_dir("command");
    let (log, logs) = capture_logs();
    let consumer = load_consumer(
        &dir,
        "commander",
        r#"
            local vb = require("sttpipe")
            return {
              on_command = function(name, args)
                vb.log("cmd:" .. name .. ":" .. tostring(args and args.x))
                if name == "jumplist" then
                  return true
                end
                if name == "nilret" then
                  return nil
                end
                vb.log("unsupported plugin command: " .. name)
                return false
              end,
            }
            "#,
        log.clone(),
    );
    let sink = Arc::new(RecordingSink::new());
    let dispatcher = Dispatcher::new(vec![consumer], sink.clone(), log.clone());

    dispatcher.command("jumplist", json!({"x": 1}));
    dispatcher.command("bogus", json!({}));
    dispatcher.command("nilret", json!({"x": 2}));
    dispatcher.output(OutputOp::Command {
        name: "jumplist".to_string(),
        args: json!({"x": 9}),
    });
    assert!(dispatcher.drain(Duration::from_secs(2)));

    let captured = logs.lock().unwrap().clone();
    assert_eq!(
        captured,
        vec![
            "cmd:jumplist:1".to_string(),
            "cmd:bogus:nil".to_string(),
            "unsupported plugin command: bogus".to_string(),
            "cmd:nilret:2".to_string(),
            "cmd:jumplist:9".to_string(),
        ]
    );
    dispatcher.close();
}

#[test]
fn slow_consumer_does_not_block_enqueue() {
    let dir = temp_dir("slow");
    let (log, logs) = capture_logs();
    let consumer = load_consumer(
        &dir,
        "slow",
        r#"
            local vb = require("sttpipe")
            return {
              on_ops = function(ops)
                local op = ops[1]
                vb.log("start:" .. (op.text or op.op))
                vb.sleep(0.25)
                vb.log("end:" .. (op.text or op.op))
              end,
            }
            "#,
        log.clone(),
    );
    let sink = Arc::new(RecordingSink::new());
    let dispatcher = Arc::new(Dispatcher::new(vec![consumer], sink, log.clone()));

    dispatcher.output(OutputOp::Append {
        segment: Some(0),
        text: "first".to_string(),
    });
    assert!(wait_log(&logs, "start:first", Duration::from_secs(2)));

    let started = Instant::now();
    dispatcher.output(OutputOp::Append {
        segment: Some(0),
        text: "second".to_string(),
    });
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(100),
        "enqueue blocked for {elapsed:?}"
    );
    dispatcher.close();
    assert!(wait_log(&logs, "end:first", Duration::from_secs(2)));
}

#[test]
fn consumer_callback_error_disables_only_that_consumer() {
    let dir = temp_dir("disable");
    let (log, logs) = capture_logs();
    let bad = load_consumer(
        &dir,
        "bad",
        r#"
            local vb = require("sttpipe")
            return {
              on_ops = function(ops)
                vb.log("bad-called:" .. (ops[1].text or ops[1].op))
                error("bad boom")
              end,
            }
            "#,
        log.clone(),
    );
    let good = load_consumer(
        &dir,
        "good",
        r#"
            local vb = require("sttpipe")
            return {
              on_ops = function(ops)
                vb.log("good-called:" .. (ops[1].text or ops[1].op))
              end,
            }
            "#,
        log.clone(),
    );
    let sink = Arc::new(RecordingSink::new());
    let dispatcher = Dispatcher::new(vec![bad, good], sink, log.clone());

    dispatcher.output(OutputOp::Append {
        segment: Some(0),
        text: "one".to_string(),
    });
    assert!(wait_log(&logs, "good-called:one", Duration::from_secs(2)));
    assert!(wait_log(
        &logs,
        "plugin bad disabled:",
        Duration::from_secs(2)
    ));

    dispatcher.output(OutputOp::Append {
        segment: Some(0),
        text: "two".to_string(),
    });
    assert!(wait_log(&logs, "good-called:two", Duration::from_secs(2)));
    assert!(dispatcher.drain(Duration::from_secs(2)));

    {
        let captured = logs.lock().unwrap();
        assert_eq!(
            captured
                .iter()
                .filter(|line| line.starts_with("bad-called:"))
                .count(),
            1,
            "logs: {captured:?}"
        );
        assert_eq!(
            captured
                .iter()
                .filter(|line| line.starts_with("good-called:"))
                .count(),
            2,
            "logs: {captured:?}"
        );
        let disabled: Vec<&String> = captured
            .iter()
            .filter(|line| line.contains("disabled:"))
            .collect();
        assert_eq!(disabled.len(), 1, "logs: {captured:?}");
        assert!(disabled[0].starts_with("plugin bad disabled:"));
        assert!(disabled[0].contains("boom"));
    }
    dispatcher.close();
}

#[test]
fn job_result_delivered_to_on_job_and_actions_applied() {
    let dir = temp_dir("job");
    let (log, logs) = capture_logs();
    let consumer = load_consumer(
        &dir,
        "jobs",
        r#"
            local vb = require("sttpipe")
            local started = false
            return {
              on_ops = function(ops)
                if not started then
                  started = true
                  local id = vb.spawn({"/bin/sh", "-c", "printf jobout"}, {})
                  vb.log("spawn:" .. tostring(id))
                end
              end,
              on_job = function(job, result)
                vb.log(
                  "job:" .. tostring(job.id)
                    .. ":" .. tostring(job.argv[1])
                    .. ":" .. tostring(result.stdout)
                    .. ":" .. tostring(result.code)
                    .. ":" .. tostring(result.error)
                    .. ":" .. tostring(result.timed_out)
                )
                return {
                  { op = "append", text = "from-job" },
                  { op = "command", name = "done", args = { k = "v" } },
                }
              end,
            }
            "#,
        log.clone(),
    );
    let sink = Arc::new(RecordingSink::new());
    let dispatcher = Dispatcher::new(vec![consumer], sink.clone(), log.clone());

    dispatcher.output(OutputOp::Append {
        segment: Some(0),
        text: "go".to_string(),
    });
    assert!(wait_log(&logs, "spawn:1", Duration::from_secs(2)));
    assert!(wait_until(Duration::from_secs(5), || {
        sink.actions().len() >= 2
    }));
    assert!(wait_log(
        &logs,
        "job:1:/bin/sh:jobout:0:nil:false",
        Duration::from_secs(2)
    ));

    let mut expected_args = JsonMap::new();
    expected_args.insert("k".to_string(), json!("v"));
    let actions = sink.actions();
    assert_eq!(
        actions,
        vec![
            Action::Append {
                text: "from-job".to_string()
            },
            Action::Command {
                name: "done".to_string(),
                args: expected_args,
            },
        ]
    );
    assert!(sink.fatals().is_empty());
    dispatcher.close();
}

#[test]
fn drain_waits_for_pending_then_closes() {
    let dir = temp_dir("drain");
    let (log, logs) = capture_logs();
    let consumer = load_consumer(
        &dir,
        "drainer",
        r#"
            local vb = require("sttpipe")
            return {
              on_ops = function(ops)
                vb.sleep(0.15)
                local parts = {}
                for _, op in ipairs(ops) do
                  table.insert(parts, op.text or op.op)
                end
                vb.log("processed:" .. table.concat(parts, ","))
              end,
            }
            "#,
        log.clone(),
    );
    let sink = Arc::new(RecordingSink::new());
    let dispatcher = Dispatcher::new(vec![consumer], sink, log.clone());

    dispatcher.output(OutputOp::Append {
        segment: Some(0),
        text: "x".to_string(),
    });
    assert!(!logs
        .lock()
        .unwrap()
        .iter()
        .any(|line| line == "processed:x"));
    let drained = dispatcher.drain(Duration::from_secs(2));
    assert!(drained, "drain timed out waiting for pending ops");
    assert!(logs
        .lock()
        .unwrap()
        .iter()
        .any(|line| line == "processed:x"));

    let before = logs.lock().unwrap().len();
    dispatcher.close();
    std::thread::sleep(Duration::from_millis(30));
    assert_eq!(logs.lock().unwrap().len(), before);
}

#[test]
fn host_fail_reports_fatal_to_action_sink() {
    let dir = temp_dir("fatal");
    let (log, logs) = capture_logs();
    let consumer = load_consumer(
        &dir,
        "fatal",
        r#"
            local vb = require("sttpipe")
            return {
              on_ops = function(ops)
                vb.fail("plugin exploded")
                vb.log("after-fail")
              end,
            }
            "#,
        log.clone(),
    );
    let sink = Arc::new(RecordingSink::new());
    let dispatcher = Dispatcher::new(vec![consumer], sink.clone(), log.clone());

    dispatcher.output(OutputOp::Append {
        segment: Some(0),
        text: "x".to_string(),
    });
    assert!(dispatcher.drain(Duration::from_secs(2)));
    assert_eq!(sink.fatals(), vec!["plugin exploded".to_string()]);
    assert!(wait_log(&logs, "after-fail", Duration::from_secs(2)));
    dispatcher.close();
}

#[test]
fn drain_timeout_returns_false_when_work_stays_pending() {
    let dir = temp_dir("drain-timeout");
    let (log, logs) = capture_logs();
    let consumer = load_consumer(
        &dir,
        "blocked",
        r#"
            local vb = require("sttpipe")
            return {
              on_ops = function(ops)
                vb.sleep(0.2)
                vb.log("processed:" .. (ops[1].text or ops[1].op))
              end,
            }
            "#,
        log.clone(),
    );
    let sink = Arc::new(RecordingSink::new());
    let dispatcher = Dispatcher::new(vec![consumer], sink, log.clone());

    dispatcher.output(OutputOp::Append {
        segment: Some(0),
        text: "slow".to_string(),
    });
    assert!(!dispatcher.drain(Duration::from_millis(30)));
    assert!(dispatcher.drain(Duration::from_secs(2)));
    assert!(wait_log(&logs, "processed:slow", Duration::from_secs(2)));
    dispatcher.close();
}

#[test]
fn in_flight_spawned_job_keeps_drain_pending() {
    let dir = temp_dir("drain-job");
    let (log, logs) = capture_logs();
    let consumer = load_consumer(
        &dir,
        "slowjob",
        r#"
            local vb = require("sttpipe")
            return {
              on_ops = function(ops)
                vb.spawn({"/bin/sh", "-c", "sleep 0.2; printf slowjob"}, {})
              end,
              on_job = function(job, result)
                vb.log("job:" .. tostring(job.id) .. ":" .. tostring(result.stdout))
              end,
            }
            "#,
        log.clone(),
    );
    let sink = Arc::new(RecordingSink::new());
    let dispatcher = Dispatcher::new(vec![consumer], sink, log.clone());

    dispatcher.output(OutputOp::Append {
        segment: Some(0),
        text: "go".to_string(),
    });
    let started = Instant::now();
    let drained = dispatcher.drain(Duration::from_secs(5));
    let elapsed = started.elapsed();
    assert!(drained, "drain timed out waiting for spawned job");
    assert!(
        elapsed >= Duration::from_millis(150),
        "drain returned before active job finished: {elapsed:?}"
    );
    assert!(
        logs.lock()
            .unwrap()
            .iter()
            .any(|line| line == "job:1:slowjob"),
        "job result was not delivered before drain returned; logs: {:?}",
        logs.lock().unwrap()
    );
    dispatcher.close();
}

#[test]
fn null_json_fields_are_lua_nil_in_events_and_commands() {
    let dir = temp_dir("null-fields");
    let (log, logs) = capture_logs();
    let consumer = load_consumer(
        &dir,
        "nulls",
        r#"
            local vb = require("sttpipe")
            return {
              on_event = function(event)
                vb.log(
                  "event:" .. tostring(event.data.marker == nil)
                    .. ":" .. tostring(event.data.marker)
                    .. ":" .. tostring(event.timeline.tokens[1].t0_ms == nil)
                    .. ":" .. tostring(event.timeline.tokens[1].t0_ms)
                )
              end,
              on_command = function(name, args)
                vb.log("command:" .. tostring(args.arg == nil) .. ":" .. tostring(args.arg))
              end,
            }
            "#,
        log.clone(),
    );
    let sink = Arc::new(RecordingSink::new());
    let dispatcher = Dispatcher::new(vec![consumer], sink, log.clone());

    let mut data = JsonMap::new();
    data.insert("marker".to_string(), JsonValue::Null);
    dispatcher.event(Event::lifecycle(
        "marker",
        0,
        "recording",
        Tag::prose(),
        data,
        json!({"tokens": [{"text": "x", "t0_ms": null}]}),
    ));
    dispatcher.command("cmd", json!({"arg": null}));
    assert!(dispatcher.drain(Duration::from_secs(2)));

    let captured = logs.lock().unwrap().clone();
    assert_eq!(
        captured,
        vec![
            "event:true:nil:true:nil".to_string(),
            "command:true:nil".to_string(),
        ]
    );
    dispatcher.close();
}

fn pid_alive(pid: u32) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let Some((_, rest)) = stat.rsplit_once(')') else {
        return false;
    };
    let state = rest.split_whitespace().next().unwrap_or("");
    state != "Z" && state != "X"
}

fn read_pid(path: &Path) -> u32 {
    std::fs::read_to_string(path)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

#[test]
fn close_bounds_blocked_callbacks_and_kills_children() {
    let dir = temp_dir("close-cancel");
    let (log, logs) = capture_logs();
    let run_sh = dir.join("run-sh.pid");
    let run_sleep = dir.join("run-sleep.pid");
    let spawn_sh = dir.join("spawn-sh.pid");
    let runner = load_consumer(
        &dir,
        "runner",
        &format!(
            r#"
                local vb = require("sttpipe")
                local started = false
                return {{
                  on_ops = function(ops)
                    if started then return end
                    started = true
                    vb.log("runner-started")
                    local r = vb.run({{"/bin/sh", "-c", "echo $$ > {run_sh}; sleep 30 & echo $! > {run_sleep}; wait"}})
                    vb.log("runner-done:" .. tostring(r.error))
                  end,
                }}
                "#,
            run_sh = run_sh.display(),
            run_sleep = run_sleep.display(),
        ),
        log.clone(),
    );
    let spawner = load_consumer(
        &dir,
        "spawner",
        &format!(
            r#"
                local vb = require("sttpipe")
                local started = false
                return {{
                  on_ops = function(ops)
                    if started then return end
                    started = true
                    vb.log("spawner-started")
                    vb.spawn({{"/bin/sh", "-c", "echo $$ > {spawn_sh}; exec sleep 30"}}, {{}})
                  end,
                }}
                "#,
            spawn_sh = spawn_sh.display(),
        ),
        log.clone(),
    );
    let sleeper = load_consumer(
        &dir,
        "sleeper",
        r#"
            local vb = require("sttpipe")
            return {
              on_ops = function(ops)
                vb.log("sleeper-started")
                vb.sleep(30)
                vb.log("sleeper-done")
              end,
            }
            "#,
        log.clone(),
    );
    let sink = Arc::new(RecordingSink::new());
    let dispatcher = Arc::new(Dispatcher::new(
        vec![runner, spawner, sleeper],
        sink,
        log.clone(),
    ));

    dispatcher.output(OutputOp::Append {
        segment: Some(0),
        text: "go".to_string(),
    });
    assert!(wait_log(&logs, "runner-started", Duration::from_secs(2)));
    assert!(wait_log(&logs, "spawner-started", Duration::from_secs(2)));
    assert!(wait_log(&logs, "sleeper-started", Duration::from_secs(2)));
    assert!(wait_until(Duration::from_secs(2), || {
        run_sh.exists() && run_sleep.exists() && spawn_sh.exists()
    }));

    let closing = dispatcher.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        closing.close_with_timeout(Duration::from_millis(100));
        let _ = tx.send(());
    });
    rx.recv_timeout(Duration::from_secs(2))
        .expect("dispatcher.close() hung on blocked callbacks");
    let pids = [read_pid(&run_sh), read_pid(&run_sleep), read_pid(&spawn_sh)];
    assert!(
        wait_until(Duration::from_secs(2), || pids
            .iter()
            .all(|pid| !pid_alive(*pid))),
        "child processes survived close: {pids:?}"
    );
}

#[test]
fn invalid_consumer_action_disables_plugin() {
    let dir = temp_dir("bad-action-consumer");
    let (log, logs) = capture_logs();
    let consumer = load_consumer(
        &dir,
        "badact",
        r#"
            return {
              on_event = function(event)
                return { { op = "bogus" } }
              end,
            }
            "#,
        log.clone(),
    );
    let sink = Arc::new(RecordingSink::new());
    let dispatcher = Dispatcher::new(vec![consumer], sink.clone(), log.clone());
    dispatcher.event(Event::lifecycle(
        "tag",
        0,
        "recording",
        Tag::prose(),
        JsonMap::new(),
        json!({}),
    ));
    assert!(dispatcher.drain(Duration::from_secs(2)));
    assert!(sink.actions().is_empty());
    let logs = logs.lock().unwrap();
    assert!(
        logs.iter()
            .any(|line| line.starts_with("plugin badact disabled:")
                && line.contains("invalid plugin action")),
        "logs: {logs:?}"
    );
    drop(logs);
    dispatcher.close();
}

#[test]
fn consumer_on_message_receives_cross_role_message_and_returns_actions() {
    let dir = temp_dir("on-message");
    let (log, _logs) = capture_logs();
    let consumer = load_consumer(
        &dir,
        "messenger",
        r#"
            return {
              on_message = function(from, message)
                return {
                  { op = "append", text = tostring(from) .. ":" .. tostring(message.n) },
                }
              end,
            }
            "#,
        log.clone(),
    );
    let bus = consumer
        .host
        .shared()
        .message_bus()
        .expect("loader installs a message bus");
    let sink = Arc::new(RecordingSink::new());
    let dispatcher = Dispatcher::new(vec![consumer], sink.clone(), log.clone());
    assert!(bus
        .send_with_session("transformer", "consumer", 0, json!({"n": 3}))
        .unwrap());
    assert!(dispatcher.drain(Duration::from_secs(2)));
    assert_eq!(
        sink.actions(),
        vec![Action::Append {
            text: "transformer:3".to_string(),
        }]
    );
    dispatcher.close();
}

#[test]
fn declared_commands_filter_dispatch() {
    let dir = temp_dir("declared-commands");
    let (log, logs) = capture_logs();
    let consumer = load_consumer(
        &dir,
        "declared",
        r#"
            local vb = require("sttpipe")
            return {
              commands = { "only" },
              on_command = function(name)
                vb.log("got:" .. name)
              end,
            }
            "#,
        log.clone(),
    );
    let sink = Arc::new(RecordingSink::new());
    let dispatcher = Dispatcher::new(vec![consumer], sink, log.clone());
    dispatcher.command("only", json!({}));
    dispatcher.command("other", json!({}));
    assert!(dispatcher.drain(Duration::from_secs(2)));
    assert_eq!(logs.lock().unwrap().clone(), vec!["got:only".to_string()]);
    dispatcher.close();
}

#[test]
fn consumer_display_item_is_cleared_when_plugin_disables() {
    let dir = temp_dir("consumer-display");
    let (log, logs) = capture_logs();
    std::fs::write(
        dir.join("displayer.lua"),
        r#"
            local vb = require("sttpipe")
            return {
              on_ops = function(ops)
                vb.display("state", { type = "text", text = ops[1].text })
                error("boom")
              end,
            }
            "#,
    )
    .unwrap();
    let plugin = load_plugin(&config_for(&dir), "displayer", log.clone()).unwrap();
    let store = Arc::new(DisplayStore::new());
    plugin.host.set_display_store(Arc::clone(&store));
    let consumer = LuaConsumer::from_plugin(plugin);
    let sink = Arc::new(RecordingSink::new());
    let dispatcher = Dispatcher::new(vec![consumer], sink, log.clone());
    dispatcher.output(OutputOp::Append {
        segment: Some(0),
        text: "a".to_string(),
    });
    assert!(wait_log(
        &logs,
        "plugin displayer disabled:",
        Duration::from_secs(2)
    ));
    assert!(store.payload().is_empty());
    dispatcher.close();
}

#[test]
fn on_tick_and_token_deliver_clock_and_tokens_and_apply_actions() {
    let dir = temp_dir("on-tick-token");
    let (log, logs) = capture_logs();
    let consumer = load_consumer(
        &dir,
        "clocker",
        r#"
            local vb = require("sttpipe")
            return {
              on_tick = function(at_sample)
                vb.log("tick:" .. at_sample)
                if at_sample == 1280 then
                  return {
                    {
                      op = "event",
                      name = "silence_start",
                      data = {},
                      at_sample = 0,
                    },
                  }
                end
              end,
              on_token = function(token, at_sample)
                vb.log(
                  "token:" .. token.text .. ":" .. token.segment
                    .. ":" .. tostring(token.tag) .. ":" .. at_sample
                    .. ":" .. tostring(token.t0_sample)
                    .. ":" .. tostring(token.t1_sample)
                )
                return {
                  {
                    op = "event",
                    name = "speech",
                    data = {},
                    at_sample = at_sample,
                  },
                }
              end,
            }
            "#,
        log.clone(),
    );
    let ignored = load_consumer(
        &dir,
        "plain",
        r#"
            local vb = require("sttpipe")
            return {
              on_event = function()
                vb.log("plain-event")
              end,
            }
            "#,
        log.clone(),
    );
    let sink = Arc::new(RecordingSink::new());
    let dispatcher = Dispatcher::new(vec![consumer, ignored], sink.clone(), log.clone());
    dispatcher.tick(1280);
    dispatcher.tick(2560);
    dispatcher.token(
        &Token {
            text: "hi".to_string(),
            segment: 2,
            tag: Some(Tag::prose()),
            t0_sample: Some(100),
            t1_sample: Some(200),
        },
        2560,
    );
    assert!(wait_log(
        &logs,
        "token:hi:2:prose:2560:100:200",
        Duration::from_secs(2)
    ));
    assert!(dispatcher.drain(Duration::from_secs(2)));
    assert_eq!(
        sink.actions(),
        vec![
            Action::Event {
                name: "silence_start".to_string(),
                data: JsonMap::new(),
                at_sample: Some(0),
            },
            Action::Event {
                name: "speech".to_string(),
                data: JsonMap::new(),
                at_sample: Some(2560),
            },
        ]
    );
    let captured = logs.lock().unwrap();
    assert!(captured.iter().any(|line| line == "tick:1280"));
    assert!(captured.iter().any(|line| line == "tick:2560"));
    assert_eq!(
        captured
            .iter()
            .filter(|line| line.starts_with("tick:"))
            .count(),
        2,
        "only on_tick consumers receive ticks: {captured:?}"
    );
    assert_eq!(
        captured
            .iter()
            .filter(|line| line.starts_with("token:"))
            .count(),
        1,
        "only on_token consumers receive tokens: {captured:?}"
    );
    drop(captured);
    dispatcher.close();
}

#[test]
fn on_tentative_delivers_text_and_ignores_consumers_without_it() {
    let dir = temp_dir("on-tentative");
    let (log, logs) = capture_logs();
    let consumer = load_consumer(
        &dir,
        "tent",
        r#"
            local vb = require("sttpipe")
            return {
              on_tentative = function(text, at_sample)
                vb.log("tent:" .. text .. ":" .. at_sample)
              end,
            }
            "#,
        log.clone(),
    );
    let ignored = load_consumer(
        &dir,
        "plain",
        r#"
            local vb = require("sttpipe")
            return {
              on_event = function()
                vb.log("plain-event")
              end,
            }
            "#,
        log.clone(),
    );
    let sink = Arc::new(RecordingSink::new());
    let dispatcher = Dispatcher::new(vec![consumer, ignored], sink.clone(), log.clone());
    dispatcher.tentative(" wor", 8000);
    assert!(wait_log(&logs, "tent: wor:8000", Duration::from_secs(2)));
    assert!(dispatcher.drain(Duration::from_secs(2)));
    let captured = logs.lock().unwrap();
    assert_eq!(
        captured
            .iter()
            .filter(|line| line.starts_with("tent:"))
            .count(),
        1,
        "only on_tentative consumers receive tentative text: {captured:?}"
    );
    drop(captured);
    dispatcher.close();
}

#[test]
fn declared_events_filter_consumer_delivery() {
    let dir = temp_dir("events-filter");
    let (log, logs) = capture_logs();
    let only = load_consumer(
        &dir,
        "only",
        r#"
            local vb = require("sttpipe")
            return {
              events = { "silence_start" },
              on_event = function(event)
                vb.log("only:" .. event.event)
              end,
            }
            "#,
        log.clone(),
    );
    let all = load_consumer(
        &dir,
        "all",
        r#"
            local vb = require("sttpipe")
            return {
              on_event = function(event)
                vb.log("all:" .. event.event)
              end,
            }
            "#,
        log.clone(),
    );
    let sink = Arc::new(RecordingSink::new());
    let dispatcher = Dispatcher::new(vec![only, all], sink.clone(), log.clone());
    dispatcher.event(Event::lifecycle(
        "session_start",
        0,
        "recording",
        None,
        JsonMap::new(),
        json!({}),
    ));
    dispatcher.event(Event::lifecycle(
        "silence_start",
        0,
        "recording",
        None,
        JsonMap::new(),
        json!({}),
    ));
    assert!(wait_log(
        &logs,
        "only:silence_start",
        Duration::from_secs(2)
    ));
    assert!(dispatcher.drain(Duration::from_secs(2)));
    let captured = logs.lock().unwrap();
    assert!(
        !captured.iter().any(|line| line == "only:session_start"),
        "a declared consumer must not receive unlisted events: {captured:?}"
    );
    assert_eq!(
        captured
            .iter()
            .filter(|line| line.as_str() == "only:silence_start")
            .count(),
        1
    );
    assert_eq!(
        captured
            .iter()
            .filter(|line| line.starts_with("all:"))
            .count(),
        2,
        "an undeclared consumer receives every event: {captured:?}"
    );
    drop(captured);
    dispatcher.close();
}

#[test]
fn shared_kv_set_emits_kv_change_action() {
    let dir = temp_dir("kv-change");
    let (log, logs) = capture_logs();
    let consumer = load_consumer(
        &dir,
        "writer",
        r#"
            local vb = require("sttpipe")
            return {
              on_event = function(event)
                if event.event == "session_start" then
                  vb.kv.set("shared.count", 41)
                  vb.kv.delete("shared.count")
                  vb.log("read:" .. tostring(vb.kv.get("shared.count")))
                end
              end,
            }
            "#,
        log.clone(),
    );
    consumer
        .host
        .set_kv_store(KvStore::new(dir.join("kv.json"), log.clone()));
    let sink = Arc::new(RecordingSink::new());
    let dispatcher = Dispatcher::new(vec![consumer], sink.clone(), log.clone());
    dispatcher.event(Event::lifecycle(
        "session_start",
        0,
        "recording",
        None,
        JsonMap::new(),
        json!({}),
    ));
    assert!(wait_log(&logs, "read:nil", Duration::from_secs(2)));
    assert!(dispatcher.drain(Duration::from_secs(2)));
    let actions = sink.actions();
    let changes: Vec<_> = actions
        .iter()
        .filter_map(|action| match action {
            Action::Event { name, data, .. } if name == "kv_change" => Some(data.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        changes.len(),
        2,
        "shared kv.set and kv.delete each emit kv_change: {changes:?}"
    );
    assert_eq!(changes[0]["key"], json!("shared.count"));
    assert_eq!(changes[0]["deleted"], json!(false));
    assert_eq!(changes[1]["deleted"], json!(true));
    dispatcher.close();
}

#[test]
fn timer_after_emits_event_through_the_sink() {
    let dir = temp_dir("timer");
    let (log, logs) = capture_logs();
    let consumer = load_consumer(
        &dir,
        "scheduler",
        r#"
            local vb = require("sttpipe")
            return {
              on_event = function(event)
                if event.event == "session_start" then
                  vb.timer.after(10, "later", { n = 7 })
                  vb.log("scheduled")
                end
              end,
            }
            "#,
        log.clone(),
    );
    let timer = TimerService::new();
    let sink = Arc::new(RecordingSink::new());
    let sink_for_timer = sink.clone();
    timer.set_emitter(Arc::new(move |_session, action| {
        sink_for_timer.apply(vec![action])
    }));
    consumer.host.set_timer_service(timer);
    let dispatcher = Dispatcher::new(vec![consumer], sink.clone(), log.clone());
    dispatcher.event(Event::lifecycle(
        "session_start",
        0,
        "recording",
        None,
        JsonMap::new(),
        json!({}),
    ));
    assert!(wait_log(&logs, "scheduled", Duration::from_secs(2)));
    assert!(
        wait_until(Duration::from_secs(2), || {
            sink.actions()
                .iter()
                .any(|action| matches!(action, Action::Event { name, .. } if name == "later"))
        }),
        "timer must emit its event: {:?}",
        sink.actions()
    );
    dispatcher.close();
}

#[test]
fn stale_ops_action_is_dropped_via_apply_for_session() {
    let dir = temp_dir("stale-ops-session");
    let (log, logs) = capture_logs();
    let consumer = load_consumer(
        &dir,
        "ops",
        r#"
            local vb = require("sttpipe")
            return {
              on_ops = function(ops)
                vb.log("ops-start")
                vb.sleep(0.1)
                return { { op = "append", text = "stale-ops" } }
              end,
            }
            "#,
        log.clone(),
    );
    let sink = Arc::new(SessionSink::new(1));
    let dispatcher = Dispatcher::new(vec![consumer], sink.clone(), log.clone());
    let mut event = Event::lifecycle(
        "session_start",
        0,
        "recording",
        Tag::prose(),
        JsonMap::new(),
        json!({}),
    );
    event.session = 1;
    dispatcher.event(event);
    dispatcher.output(OutputOp::Append {
        segment: Some(0),
        text: "x".to_string(),
    });
    assert!(wait_log(&logs, "ops-start", Duration::from_secs(2)));
    sink.current.store(2, std::sync::atomic::Ordering::SeqCst);
    assert!(dispatcher.drain(Duration::from_secs(2)));
    assert!(sink.applied.lock().unwrap().is_empty());
    let dropped = sink.dropped.lock().unwrap();
    assert_eq!(dropped.len(), 1, "dropped: {dropped:?}");
    assert_eq!(dropped[0].0, 1);
    assert!(matches!(&dropped[0].1, Action::Append { text } if text == "stale-ops"));
    drop(dropped);
    dispatcher.close();
}

#[test]
fn stale_command_action_is_dropped_via_apply_for_session() {
    let dir = temp_dir("stale-command-session");
    let (log, logs) = capture_logs();
    let consumer = load_consumer(
        &dir,
        "commander",
        r#"
            local vb = require("sttpipe")
            return {
              commands = { "go" },
              on_command = function(name)
                vb.log("command-start")
                vb.sleep(0.1)
                return { { op = "append", text = "stale-command" } }
              end,
            }
            "#,
        log.clone(),
    );
    let sink = Arc::new(SessionSink::new(1));
    let dispatcher = Dispatcher::new(vec![consumer], sink.clone(), log.clone());
    let mut event = Event::lifecycle(
        "session_start",
        0,
        "recording",
        Tag::prose(),
        JsonMap::new(),
        json!({}),
    );
    event.session = 1;
    dispatcher.event(event);
    dispatcher.command("go", json!({}));
    assert!(wait_log(&logs, "command-start", Duration::from_secs(2)));
    sink.current.store(2, std::sync::atomic::Ordering::SeqCst);
    assert!(dispatcher.drain(Duration::from_secs(2)));
    assert!(sink.applied.lock().unwrap().is_empty());
    let dropped = sink.dropped.lock().unwrap();
    assert_eq!(dropped.len(), 1, "dropped: {dropped:?}");
    assert_eq!(dropped[0].0, 1);
    assert!(matches!(&dropped[0].1, Action::Append { text } if text == "stale-command"));
    drop(dropped);
    dispatcher.close();
}

#[test]
fn stale_job_action_is_dropped_via_apply_for_session() {
    let dir = temp_dir("stale-job-session");
    let (log, logs) = capture_logs();
    let consumer = load_consumer(
        &dir,
        "jobber",
        r#"
            local vb = require("sttpipe")
            return {
              on_ops = function(ops)
                vb.spawn({"/bin/sh", "-c", "printf jobout"}, {})
              end,
              on_job = function(job, result)
                vb.log("job-start")
                vb.sleep(0.1)
                return { { op = "append", text = "stale-job" } }
              end,
            }
            "#,
        log.clone(),
    );
    let sink = Arc::new(SessionSink::new(1));
    let dispatcher = Dispatcher::new(vec![consumer], sink.clone(), log.clone());
    let mut event = Event::lifecycle(
        "session_start",
        0,
        "recording",
        Tag::prose(),
        JsonMap::new(),
        json!({}),
    );
    event.session = 1;
    dispatcher.event(event);
    dispatcher.output(OutputOp::Append {
        segment: Some(0),
        text: "x".to_string(),
    });
    assert!(wait_log(&logs, "job-start", Duration::from_secs(3)));
    sink.current.store(2, std::sync::atomic::Ordering::SeqCst);
    assert!(dispatcher.drain(Duration::from_secs(3)));
    assert!(sink.applied.lock().unwrap().is_empty());
    let dropped = sink.dropped.lock().unwrap();
    assert_eq!(dropped.len(), 1, "dropped: {dropped:?}");
    assert_eq!(dropped[0].0, 1);
    assert!(matches!(&dropped[0].1, Action::Append { text } if text == "stale-job"));
    drop(dropped);
    dispatcher.close();
}

#[test]
fn stale_plugin_message_action_uses_sender_session() {
    let dir = temp_dir("stale-message-session");
    let (log, logs) = capture_logs();
    let consumer = load_consumer(
        &dir,
        "messenger",
        r#"
            local vb = require("sttpipe")
            return {
              on_message = function(from, message)
                vb.log("message-start")
                vb.sleep(0.1)
                return { { op = "append", text = "stale-message" } }
              end,
            }
            "#,
        log.clone(),
    );
    let bus = consumer
        .host
        .shared()
        .message_bus()
        .expect("loader installs a message bus");
    let sink = Arc::new(SessionSink::new(2));
    let dispatcher = Dispatcher::new(vec![consumer], sink.clone(), log.clone());
    let mut event = Event::lifecycle(
        "session_start",
        0,
        "recording",
        Tag::prose(),
        JsonMap::new(),
        json!({}),
    );
    event.session = 2;
    dispatcher.event(event);
    // A sender from session 1 must not launder its message into the
    // current session 2: the deliverer stamps the sender's generation.
    assert!(bus
        .send_with_session("transformer", "consumer", 1, json!({"n": 1}))
        .unwrap());
    assert!(wait_log(&logs, "message-start", Duration::from_secs(2)));
    assert!(dispatcher.drain(Duration::from_secs(2)));
    assert!(sink.applied.lock().unwrap().is_empty());
    let dropped = sink.dropped.lock().unwrap();
    assert_eq!(dropped.len(), 1, "dropped: {dropped:?}");
    assert_eq!(dropped[0].0, 1);
    assert!(matches!(&dropped[0].1, Action::Append { text } if text == "stale-message"));
    drop(dropped);
    dispatcher.close();
}

#[test]
fn producer_send_uses_active_session_and_stale_producer_is_dropped() {
    use crate::loader::load_plugins;
    use crate::transform::LuaTransformer;
    use sttpipe_dictation::stream::Transformer;
    use sttpipe_dictation::tokens::Token;

    let dir = temp_dir("producer-session");
    let (log, logs) = capture_logs();
    std::fs::write(
        dir.join("producer.lua"),
        r#"
            local vb = require("sttpipe")
            return {
              feed = function(token)
                vb.send("consumer", { n = token.text })
                return { tokens = { token } }
              end,
              flush = function() return {} end,
              on_message = function(from, message)
                vb.log("message:" .. tostring(message.n))
                return { { op = "append", text = "produced:" .. tostring(message.n) } }
              end,
            }
            "#,
    )
    .unwrap();
    let config = json!({
        "plugin_dir": dir.to_string_lossy(),
        "state_dir": dir.to_string_lossy(),
        "plugins": ["producer"],
    });
    let loaded = load_plugins(&config, log.clone()).unwrap();
    assert_eq!(loaded.len(), 2);
    let mut transformer_plugin = None;
    let mut consumer_plugin = None;
    for plugin in loaded {
        if plugin.roles.transformer {
            transformer_plugin = Some(plugin);
        } else if plugin.roles.consumer {
            consumer_plugin = Some(plugin);
        }
    }
    let transformer_plugin = transformer_plugin.expect("transformer role");
    let consumer_plugin = consumer_plugin.expect("consumer role");
    let session = Arc::new(std::sync::atomic::AtomicU64::new(2));
    let provider_session = Arc::clone(&session);
    transformer_plugin
        .host
        .set_session_provider(Arc::new(move || {
            provider_session.load(std::sync::atomic::Ordering::SeqCst)
        }));
    let sink = Arc::new(SessionSink::new(2));
    let consumer = LuaConsumer::from_plugin(consumer_plugin);
    let dispatcher = Dispatcher::new(vec![consumer], sink.clone(), log.clone());
    let mut transformer = LuaTransformer::from_plugin(&transformer_plugin).unwrap();

    let live = Token {
        text: "live".to_string(),
        segment: 0,
        tag: Some(Tag::prose()),
        t0_sample: Some(0),
        t1_sample: Some(16),
    };
    transformer.feed(live).unwrap();
    assert!(wait_log(&logs, "message:live", Duration::from_secs(2)));
    assert!(dispatcher.drain(Duration::from_secs(2)));
    {
        let applied = sink.applied.lock().unwrap();
        assert_eq!(applied.len(), 1, "applied: {applied:?}");
        assert_eq!(applied[0].0, 2);
        assert!(matches!(&applied[0].1, Action::Append { text } if text == "produced:live"));
        assert!(sink.dropped.lock().unwrap().is_empty());
    }

    // A producer callback still tagged with an older session generation
    // cannot deliver actions into the current session.
    session.store(1, std::sync::atomic::Ordering::SeqCst);
    let stale = Token {
        text: "stale".to_string(),
        segment: 0,
        tag: Some(Tag::prose()),
        t0_sample: Some(16),
        t1_sample: Some(32),
    };
    transformer.feed(stale).unwrap();
    assert!(wait_log(&logs, "message:stale", Duration::from_secs(2)));
    assert!(dispatcher.drain(Duration::from_secs(2)));
    assert_eq!(sink.applied.lock().unwrap().len(), 1);
    let dropped = sink.dropped.lock().unwrap();
    assert_eq!(dropped.len(), 1, "dropped: {dropped:?}");
    assert_eq!(dropped[0].0, 1);
    assert!(matches!(&dropped[0].1, Action::Append { text } if text == "produced:stale"));
    drop(dropped);
    dispatcher.close();
}

#[test]
fn stale_tick_action_is_dropped_via_apply_for_session() {
    let dir = temp_dir("stale-tick-session");
    let (log, logs) = capture_logs();
    let consumer = load_consumer(
        &dir,
        "clocker",
        r#"
            local vb = require("sttpipe")
            return {
              on_tick = function(at_sample)
                if at_sample ~= 1280 then
                  return nil
                end
                vb.log("tick-start")
                vb.sleep(0.1)
                return {
                  {
                    op = "event",
                    name = "silence_start",
                    data = {},
                    at_sample = 0,
                  },
                }
              end,
            }
            "#,
        log.clone(),
    );
    let sink = Arc::new(SessionSink::new(1));
    let dispatcher = Dispatcher::new(vec![consumer], sink.clone(), log.clone());
    let mut event = Event::lifecycle(
        "session_start",
        0,
        "recording",
        Tag::prose(),
        JsonMap::new(),
        json!({}),
    );
    event.session = 1;
    dispatcher.event(event);
    dispatcher.tick(1280);
    assert!(wait_log(&logs, "tick-start", Duration::from_secs(2)));
    // Simulate the session generation advancing while the tick callback
    // is still running; its returned action must be dropped.
    sink.current.store(2, std::sync::atomic::Ordering::SeqCst);
    assert!(dispatcher.drain(Duration::from_secs(2)));
    assert!(sink.applied.lock().unwrap().is_empty());
    let dropped = sink.dropped.lock().unwrap();
    assert_eq!(dropped.len(), 1, "dropped: {dropped:?}");
    assert_eq!(dropped[0].0, 1);
    assert!(matches!(&dropped[0].1, Action::Event { name, .. } if name == "silence_start"));
    drop(dropped);
    dispatcher.close();
}
