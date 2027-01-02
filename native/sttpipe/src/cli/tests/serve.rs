use crate::cli::daemon::DaemonQueries;
use crate::cli::keybinds::keybinds_reply;
use crate::cli::serve::{answer_request, build_plugins, collect_keybinds, PluginServices};
use serde_json::Map;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use sttpipe_toolkit::display::DisplayStore;
use sttpipe_toolkit::pipeline::TextPipeline;
use sttpipe_toolkit::plugin::dispatch::{ActionSink, Dispatcher};
use sttpipe_toolkit::plugin::host::{KvStore, LogFn, TimerService};
use sttpipe_toolkit::plugin::loader::load_plugins;
use sttpipe_toolkit::stream::{Action, CoreSink};

struct FatalSink {
    fatals: Mutex<Vec<String>>,
}

impl ActionSink for FatalSink {
    fn apply(&self, _actions: Vec<Action>) {}
    fn fatal(&self, message: String) {
        self.fatals.lock().unwrap().push(message);
    }
}

fn plugin_temp_dir(tag: &str) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir =
        std::env::temp_dir().join(format!("sttpipe-cli-{}-{}-{}", std::process::id(), tag, n));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn plugin_logs() -> (LogFn, Arc<Mutex<Vec<String>>>) {
    let logs = Arc::new(Mutex::new(Vec::new()));
    let captured = logs.clone();
    let log: LogFn = Arc::new(move |line: &str| {
        captured.lock().unwrap().push(line.to_string());
    });
    (log, logs)
}

#[test]
fn keybinds_request_returns_declared_plugin() {
    let dir = plugin_temp_dir("keybinds-query");
    let (log, _logs) = plugin_logs();
    fs::write(
        dir.join("marker.lua"),
        r#"
            return {
              keybinds = {
                { key = "m", label = "marker", command = "marker" },
              },
            }
            "#,
    )
    .unwrap();
    fs::write(
        dir.join("plain.lua"),
        r#"return { feed = function(t) return { tokens = { t } } end }"#,
    )
    .unwrap();
    let config = serde_json::json!({
        "plugin_dir": dir.to_string_lossy(),
        "state_dir": dir.to_string_lossy(),
        "plugins": ["marker", "plain"],
    });
    let loaded = load_plugins(&config, log.clone()).unwrap();
    let reply = keybinds_reply(&collect_keybinds(&loaded));
    let answer = answer_request(&reply, serde_json::json!({ "cmd": "keybinds" }), |_| {
        panic!("keybinds must not reach dispatch_request")
    });
    assert_eq!(
        answer,
        serde_json::json!({
            "ok": true,
            "plugins": [{
                "plugin": "marker",
                "binds": [{ "key": "m", "label": "marker", "command": "marker" }],
            }],
        })
    );
    let other = answer_request(&reply, serde_json::json!({ "cmd": "status" }), |request| {
        request
    });
    assert_eq!(other, serde_json::json!({ "cmd": "status" }));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn transformer_only_fatal_reaches_action_sink() {
    let dir = plugin_temp_dir("transformer-fatal");
    let (log, _logs) = plugin_logs();
    fs::write(
        dir.join("boom.lua"),
        r#"
            local vb = require("sttpipe")
            return {
              feed = function(token)
                vb.fail("transformer exploded")
                return { tokens = { token } }
              end,
            }
            "#,
    )
    .unwrap();
    let config = serde_json::json!({
        "plugin_dir": dir.to_string_lossy(),
        "state_dir": dir.to_string_lossy(),
        "plugins": ["boom"],
    });
    let loaded = load_plugins(&config, log.clone()).unwrap();
    assert_eq!(loaded.len(), 1);
    let sink = Arc::new(FatalSink {
        fatals: Mutex::new(Vec::new()),
    });
    let queries = Arc::new(DaemonQueries::new());
    let display = Arc::new(DisplayStore::new());
    let kv = KvStore::new(dir.join("kv.json"), log.clone());
    let timer = TimerService::new();
    let context_provider: sttpipe_toolkit::plugin::host::ContextProviderRef =
        Arc::new(sttpipe_toolkit::plugin::host::NoneProvider);
    let input_service: Arc<sttpipe_toolkit::plugin::host::InputService> =
        Arc::new(sttpipe_toolkit::plugin::host::InputService::new("wtype"));
    let services = PluginServices {
        actions: sink.clone(),
        display,
        kv,
        timer,
        queries,
        context_provider,
        input_service,
        log: log.clone(),
    };
    let (transformers, _formatters, consumers) = build_plugins(loaded, &services);
    assert!(consumers.is_empty());
    let mut pipeline = TextPipeline::new(transformers, log.clone());
    let token = sttpipe_toolkit::tokens::Token {
        text: "a".to_string(),
        segment: 0,
        tag: Some(sttpipe_toolkit::formatting::Tag::prose()),
        t0_sample: None,
        t1_sample: None,
    };
    let _ = pipeline.feed(token);
    assert_eq!(
        *sink.fatals.lock().unwrap(),
        vec!["transformer exploded".to_string()]
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn dual_role_plugin_gets_separate_vms_and_both_roles_work() {
    let dir = plugin_temp_dir("dual-role");
    let (log, logs) = plugin_logs();
    fs::write(
        dir.join("dual.lua"),
        r#"
            local vb = require("sttpipe")
            local count = 0
            return {
              feed = function(token)
                count = count + 1
                token.text = token.text .. ":" .. count
                return { tokens = { token } }
              end,
              on_event = function(event)
                count = count + 1
                vb.log("dual-event:" .. event.event .. ":" .. count)
              end,
            }
            "#,
    )
    .unwrap();
    let config = serde_json::json!({
        "plugin_dir": dir.to_string_lossy(),
        "state_dir": dir.to_string_lossy(),
        "plugins": ["dual"],
    });
    let loaded = load_plugins(&config, log.clone()).unwrap();
    assert_eq!(loaded.len(), 2, "dual-role plugin must load per role");
    let sink = Arc::new(FatalSink {
        fatals: Mutex::new(Vec::new()),
    });
    let queries = Arc::new(DaemonQueries::new());
    let display = Arc::new(DisplayStore::new());
    let kv = KvStore::new(dir.join("kv.json"), log.clone());
    let timer = TimerService::new();
    let context_provider: sttpipe_toolkit::plugin::host::ContextProviderRef =
        Arc::new(sttpipe_toolkit::plugin::host::NoneProvider);
    let input_service: Arc<sttpipe_toolkit::plugin::host::InputService> =
        Arc::new(sttpipe_toolkit::plugin::host::InputService::new("wtype"));
    let services = PluginServices {
        actions: sink.clone(),
        display,
        kv,
        timer,
        queries,
        context_provider,
        input_service,
        log: log.clone(),
    };
    let (transformers, _formatters, consumers) = build_plugins(loaded, &services);
    assert_eq!(transformers.len(), 1);
    assert_eq!(consumers.len(), 1);
    let mut pipeline = TextPipeline::new(transformers, log.clone());
    let dispatcher = Dispatcher::new(consumers, sink, log.clone());

    let event = sttpipe_toolkit::stream::Event::lifecycle(
        "ping",
        0,
        "recording",
        sttpipe_toolkit::formatting::Tag::prose(),
        Map::new(),
        serde_json::json!({}),
    );
    dispatcher.event(event.clone());
    let deadline = Instant::now() + Duration::from_secs(5);
    while !logs
        .lock()
        .unwrap()
        .iter()
        .any(|line| line == "dual-event:ping:1")
    {
        assert!(Instant::now() < deadline, "consumer event timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
    let token = |text: &str| sttpipe_toolkit::tokens::Token {
        text: text.to_string(),
        segment: 0,
        tag: Some(sttpipe_toolkit::formatting::Tag::prose()),
        t0_sample: None,
        t1_sample: None,
    };
    let (tokens, _) = pipeline.feed(token("a"));
    assert_eq!(tokens[0].text, "a:1");
    dispatcher.event(event);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !logs
        .lock()
        .unwrap()
        .iter()
        .any(|line| line == "dual-event:ping:2")
    {
        assert!(Instant::now() < deadline, "second consumer event timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
    let (tokens, _) = pipeline.feed(token("b"));
    assert_eq!(tokens[0].text, "b:2");
    assert!(dispatcher.drain(Duration::from_secs(2)));
    dispatcher.close();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn input_service_registers_all_builtin_backends() {
    use crate::cli::serve::build_input_service;
    use sttpipe_toolkit::config::InputConfig;
    let input = InputConfig {
        backend: "wtype".to_string(),
        text: None,
        key: None,
    };
    let service = build_input_service("wtype", &input);
    let names = service.names();
    for expected in ["wtype", "command", "zellij"] {
        assert!(
            names.iter().any(|name| name == expected),
            "missing backend {expected}: {names:?}"
        );
    }
}

#[test]
fn startup_diagnostics_reports_config_and_context() {
    use sttpipe_toolkit::config::RouteConfig;
    let routes = vec![RouteConfig {
        when: [("app_id".to_string(), "foot".to_string())]
            .into_iter()
            .collect(),
        backend: "zellij".to_string(),
        session: Some("dev".to_string()),
        pane: None,
        match_: Some("hx|helix".to_string()),
    }];
    let lines = crate::cli::serve::startup_diagnostics(
        "niri",
        None,
        "wtype",
        &["wtype".to_string(), "zellij".to_string()],
        &routes,
        &serde_json::json!({ "kind": "generic" }),
    );
    let text = lines.join("\n");
    assert!(text.contains("focus provider = niri"), "{text}");
    assert!(text.contains("route[0]"), "{text}");
    assert!(text.contains("returned no focused window"), "{text}");
}
