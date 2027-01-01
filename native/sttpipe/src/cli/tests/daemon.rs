use crate::cli::daemon::dispatch_request;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use sttpipe_core::capture::{AudioFrame, Capture};
use sttpipe_core::stt::SttProcess;
use sttpipe_toolkit::dictation::Daemon;
use sttpipe_toolkit::display::DisplayStore;
use sttpipe_toolkit::formatting::{Formatter, FormatterChain};
use sttpipe_toolkit::pipeline::TextPipeline;
use sttpipe_toolkit::plugin::host::LogFn;
use sttpipe_toolkit::stream::CoreSink;

struct NullCapture;

impl Capture for NullCapture {
    fn start(
        &mut self,
        _on_frame: Box<dyn Fn(AudioFrame) + Send>,
        _on_error: Box<dyn Fn(String) + Send>,
    ) -> io::Result<()> {
        Ok(())
    }

    fn stop(&mut self) {}
}

struct NullSink;

impl CoreSink for NullSink {
    fn output(&self, _op: sttpipe_toolkit::stream::OutputOp) {}

    fn event(&self, _event: sttpipe_toolkit::stream::Event) {}
}

fn test_daemon() -> (Arc<Daemon>, Arc<DisplayStore>) {
    let log: LogFn = Arc::new(|_| {});
    let display = Arc::new(DisplayStore::new());
    let config = sttpipe_toolkit::dictation::CoreConfig {
        socket_path: PathBuf::from("/tmp/unused-sttpipe.sock"),
        capture_bin: "pw-record".to_string(),
        capture_target: None,
        stt_worker_bin: "sttpipe-worker".to_string(),
        model_path: PathBuf::from("/tmp/model"),
        stt_stream_mode: sttpipe_toolkit::dictation::SttStreamMode::CacheAware,
        stt_att_right: 6,
        stt_feed_ms: 20,
        stt_left_ms: 5600,
        stt_chunk_ms: 1040,
        stt_right_ms: 1040,
        stt_backend: "auto".to_string(),
        stt_perf_log: false,
        output_mode: sttpipe_toolkit::dictation::OutputMode::Stream,
    };
    let pipeline = TextPipeline::new(Vec::new(), log.clone());
    let formatter: Arc<dyn Formatter> = Arc::new(FormatterChain::plain());
    let stt_log = log.clone();
    let stt = SttProcess::new(vec!["/bin/false".to_string()], stt_log);
    let factory_log = log.clone();
    let factory: Box<dyn Fn() -> SttProcess + Send> =
        Box::new(move || SttProcess::new(vec!["/bin/false".to_string()], factory_log.clone()));
    let daemon = Daemon::new(
        config,
        Arc::clone(&display),
        Box::new(NullCapture),
        stt,
        factory,
        pipeline,
        formatter,
        Arc::new(NullSink),
        log,
    );
    (daemon, display)
}

#[test]
fn dispatch_request_queries_commands_and_validation_errors() {
    let (daemon, display) = test_daemon();
    display
        .publish(
            "demo",
            "mode",
            Some(&serde_json::json!({"type": "badge", "text": "idle"})),
        )
        .unwrap();

    let status = dispatch_request(&daemon, serde_json::json!({"cmd": "status"}));
    assert_eq!(status["ok"], serde_json::json!(true));
    assert_eq!(
        status["display"]["demo.mode"],
        serde_json::json!({"type": "badge", "text": "idle"})
    );
    let display_reply = dispatch_request(&daemon, serde_json::json!({"cmd": "display"}));
    assert_eq!(
        display_reply,
        serde_json::json!({
            "ok": true,
            "items": {"demo.mode": {"type": "badge", "text": "idle"}}
        })
    );
    let timeline = dispatch_request(&daemon, serde_json::json!({"cmd": "timeline"}));
    assert_eq!(timeline["ok"], serde_json::json!(true));
    assert!(timeline["events"].is_array());
    assert!(timeline["tokens"].is_array());

    assert_eq!(
        dispatch_request(&daemon, serde_json::json!({"cmd": "command"})),
        serde_json::json!({"ok": false, "error": "command requires a name"})
    );
    assert_eq!(
        dispatch_request(&daemon, serde_json::json!({"cmd": "command", "name": ""})),
        serde_json::json!({"ok": false, "error": "command name must not be empty"})
    );
    assert_eq!(
        dispatch_request(
            &daemon,
            serde_json::json!({"cmd": "command", "name": "x", "args": []})
        ),
        serde_json::json!({"ok": false, "error": "command args must be an object"})
    );
    let accepted = dispatch_request(
        &daemon,
        serde_json::json!({"cmd": "command", "name": "x", "args": null}),
    );
    assert_eq!(accepted["ok"], serde_json::json!(true));
    let timeline = daemon.timeline();
    let command_event = timeline["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["name"] == "command")
        .expect("generic command event");
    assert_eq!(command_event["data"]["name"], serde_json::json!("x"));
    assert_eq!(command_event["data"]["args"], serde_json::json!({}));

    assert_eq!(
        dispatch_request(&daemon, serde_json::json!({"cmd": "end-paragraph"})),
        serde_json::json!({"ok": false, "error": "unknown command: end-paragraph"})
    );
    assert_eq!(
        dispatch_request(&daemon, serde_json::json!({"cmd": "marker"})),
        serde_json::json!({"ok": false, "error": "unknown command: marker"})
    );
    assert_eq!(
        dispatch_request(&daemon, serde_json::json!({"cmd": "tag"})),
        serde_json::json!({"ok": false, "error": "tag requires a name"})
    );
    assert_eq!(
        dispatch_request(&daemon, serde_json::json!({"cmd": "tag", "tag": 3})),
        serde_json::json!({"ok": false, "error": "tag must be a string"})
    );
    let set_tag = dispatch_request(
        &daemon,
        serde_json::json!({"cmd": "tag", "tag": "thought"}),
    );
    assert_eq!(set_tag["ok"], serde_json::json!(true));
    let before_empty = dispatch_request(&daemon, serde_json::json!({"cmd": "status"}));
    assert_eq!(before_empty["state"], serde_json::json!("idle"));
    assert_eq!(before_empty["tag"], serde_json::json!("thought"));
    let empty_tag = dispatch_request(&daemon, serde_json::json!({"cmd": "tag", "tag": ""}));
    assert_eq!(empty_tag["ok"], serde_json::json!(false));
    assert_eq!(empty_tag["error"], serde_json::json!("tag must not be empty"));
    assert_eq!(empty_tag["state"], before_empty["state"]);
    assert_eq!(empty_tag["tag"], before_empty["tag"]);
    let empty_command_tag = dispatch_request(
        &daemon,
        serde_json::json!({"cmd": "command", "name": "tag", "args": {"name": ""}}),
    );
    assert_eq!(empty_command_tag["ok"], serde_json::json!(false));
    assert_eq!(
        empty_command_tag["error"],
        serde_json::json!("tag must not be empty")
    );
    assert_eq!(empty_command_tag["state"], before_empty["state"]);
    assert_eq!(empty_command_tag["tag"], before_empty["tag"]);
}
