use serde_json::{json, Map, Value};

use crate::stream::OutputOp;

use super::*;

#[test]
fn command_dispatches_to_plugins_and_emits_event() {
    let h = make();
    h.start();
    let reply = h
        .daemon
        .command("marker", value_map(vec![("k", json!("v"))]));
    assert_eq!(reply["ok"], json!(true));
    assert_eq!(
        h.ops().last(),
        Some(&OutputOp::Command {
            name: "marker".to_string(),
            args: json!({"k": "v"})
        })
    );
    let event = h
        .events()
        .into_iter()
        .find(|e| e.name == "command")
        .unwrap();
    assert_eq!(event.data["name"], json!("marker"));
    assert_eq!(event.data["args"], json!({"k": "v"}));
}

#[test]
fn tag_while_idle_sets_tag() {
    let h = make();
    h.daemon.tag("comment");
    assert_eq!(h.daemon.status()["tag"], json!("comment"));
    let tag_events =
        |h: &Harness| -> usize { h.events().iter().filter(|e| e.name == "tag").count() };
    assert_eq!(tag_events(&h), 1);
    h.daemon.tag("comment");
    assert_eq!(tag_events(&h), 1);
}

#[test]
fn opaque_tags_are_accepted_and_empty_tag_is_error() {
    let h = make();
    let reply = h.daemon.tag("nope");
    assert_eq!(reply["ok"], json!(true));
    assert_eq!(h.daemon.status()["tag"], json!("nope"));
    let empty = h.daemon.tag("");
    assert_eq!(empty["ok"], json!(false));
    assert_eq!(empty["error"], json!("tag must not be empty"));
    assert_eq!(h.daemon.status()["tag"], json!("nope"));
    assert!(!h.events().iter().any(|event| event.name == "error"));
}

#[test]
fn plugin_status_and_timeline_are_available_without_daemon_lock() {
    let h = make();
    assert_eq!(h.daemon.plugin_status()["state"], json!("idle"));
    h.start();
    h.daemon.tag("thought");
    assert_eq!(h.daemon.plugin_status()["state"], json!("recording"));
    assert_eq!(h.daemon.plugin_status()["tag"], json!("thought"));
    let timeline = h.daemon.plugin_timeline();
    assert!(timeline["events"]
        .as_array()
        .unwrap()
        .iter()
        .any(|event| event["name"] == json!("tag")));
}

#[test]
fn command_session_toggle_is_builtin_without_generic_command_event() {
    let h = make();
    let reply = h.daemon.command("session-toggle", Map::new());
    assert_eq!(reply["ok"], json!(true));
    assert_eq!(h.daemon.status()["state"], json!("recording"));
    assert!(h.capture.is_running());
    assert!(!h.events().iter().any(|event| event.name == "command"));
    assert!(!h
        .ops()
        .iter()
        .any(|op| matches!(op, OutputOp::Command { .. })));
    let reply = h.daemon.command("session-toggle", Map::new());
    assert_eq!(reply["ok"], json!(true));
    h.stt.final_text("bye");
    assert_eq!(h.daemon.status()["state"], json!("idle"));
    assert!(!h.events().iter().any(|event| event.name == "command"));
    assert!(!h
        .ops()
        .iter()
        .any(|op| matches!(op, OutputOp::Command { .. })));
}

#[test]
fn command_tag_is_builtin_without_generic_command_event() {
    let h = make();
    h.start();
    let mut args = Map::new();
    args.insert("name".to_string(), json!("thought"));
    let reply = h.daemon.command("tag", args);
    assert_eq!(reply["ok"], json!(true));
    assert_eq!(reply["tag"], json!("thought"));
    assert_eq!(h.daemon.status()["tag"], json!("thought"));
    let tag_event = h
        .events()
        .into_iter()
        .find(|event| event.name == "tag")
        .expect("tag event");
    assert_eq!(tag_event.data["name"], json!("thought"));
    assert!(!h.events().iter().any(|event| event.name == "command"));
    assert!(!h
        .ops()
        .iter()
        .any(|op| matches!(op, OutputOp::Command { .. })));
}

#[test]
fn command_output_mode_switches_while_idle_without_generic_command_event() {
    let h = make();
    assert_eq!(h.daemon.status()["output_mode"], json!("stream"));

    let reply = h
        .daemon
        .command("output_mode", value_map(vec![("mode", json!("draft"))]));
    assert_eq!(reply["ok"], json!(true));
    assert_eq!(h.daemon.status()["output_mode"], json!("draft"));

    let reply = h
        .daemon
        .command("output_mode", value_map(vec![("mode", json!("segment"))]));
    assert_eq!(reply["ok"], json!(true));
    assert_eq!(h.daemon.status()["output_mode"], json!("segment"));

    let event = h
        .events()
        .into_iter()
        .find(|event| event.name == "output_mode")
        .expect("output_mode event");
    assert_eq!(event.data["mode"], json!("draft"));
    let modes: Vec<Value> = h
        .events()
        .into_iter()
        .filter(|event| event.name == "output_mode")
        .map(|event| event.data["mode"].clone())
        .collect();
    assert_eq!(modes, vec![json!("draft"), json!("segment")]);
    assert!(!h.events().iter().any(|event| event.name == "command"));
    assert!(!h
        .ops()
        .iter()
        .any(|op| matches!(op, OutputOp::Command { .. })));
}

#[test]
fn output_mode_invalid_or_missing_is_rejected_with_command_error() {
    let h = make();

    let reply = h
        .daemon
        .command("output_mode", value_map(vec![("mode", json!("nope"))]));
    assert_eq!(reply["ok"], json!(false));
    assert_eq!(
        reply["error"],
        json!("output_mode must be \"stream\", \"segment\" or \"draft\"")
    );

    let reply = h.daemon.command("output_mode", Map::new());
    assert_eq!(reply["ok"], json!(false));
    assert_eq!(reply["error"], json!("output_mode requires a mode"));

    assert_eq!(h.daemon.status()["output_mode"], json!("stream"));
    assert!(h.events().iter().any(|event| event.name == "command_error"));
    assert!(!h.events().iter().any(|event| event.name == "output_mode"));
}

#[test]
fn output_mode_refused_while_recording() {
    let h = make();
    h.start();

    let reply = h
        .daemon
        .command("output_mode", value_map(vec![("mode", json!("draft"))]));
    assert_eq!(reply["ok"], json!(false));
    assert_eq!(
        reply["error"],
        json!("cannot change output_mode while recording")
    );
    assert_eq!(h.daemon.status()["state"], json!("recording"));
    assert_eq!(h.daemon.status()["output_mode"], json!("stream"));

    let error_event = h
        .events()
        .into_iter()
        .find(|event| event.name == "command_error")
        .expect("command_error event");
    assert_eq!(error_event.data["name"], json!("output_mode"));
    assert!(!h.events().iter().any(|event| event.name == "output_mode"));
}

#[test]
fn plugin_trigger_can_switch_output_mode() {
    let h = make();
    h.daemon.apply_actions(vec![Action::Trigger {
        command: "output_mode".to_string(),
        args: value_map(vec![("mode", json!("draft"))]),
    }]);
    assert_eq!(h.daemon.status()["output_mode"], json!("draft"));
    assert!(h.events().iter().any(|event| event.name == "output_mode"));
}

#[test]
fn plugin_trigger_output_mode_is_refused_while_recording() {
    let h = make();
    h.start();
    h.daemon.apply_actions(vec![Action::Trigger {
        command: "output_mode".to_string(),
        args: value_map(vec![("mode", json!("draft"))]),
    }]);
    assert_eq!(h.daemon.status()["output_mode"], json!("stream"));
    assert!(!h.events().iter().any(|event| event.name == "output_mode"));
}

#[test]
fn plugin_speech_reports_activity_while_recording() {
    let h = make();
    assert_eq!(h.daemon.plugin_speech()["speaking"], json!(false));
    h.start();
    h.capture.emit(8000);
    h.stt.update_tokens(
        "hello",
        vec![SttToken {
            text: "Hello".to_string(),
            t0_ms: Some(0),
            t1_ms: Some(500),
        }],
    );
    let speech = h.daemon.plugin_speech();
    assert_eq!(speech["speaking"], json!(true));
    assert_eq!(speech["recording"], json!(true));
    assert_eq!(speech["last_activity_sample"], json!(8000));
}

#[test]
fn plugin_speech_clears_after_the_window() {
    let h = make();
    h.start();
    h.capture.emit(8000);
    h.stt.update_tokens(
        "hi",
        vec![SttToken {
            text: "hi".to_string(),
            t0_ms: Some(0),
            t1_ms: Some(500),
        }],
    );
    assert_eq!(h.daemon.plugin_speech()["speaking"], json!(true));
    // Advance the sample past the 1 s window.
    h.capture.emit(16000);
    assert_eq!(h.daemon.plugin_speech()["speaking"], json!(false));
}

#[test]
fn rejected_tag_emits_command_error() {
    let h = make();
    let reply = h.daemon.tag("");
    assert_eq!(reply["ok"], json!(false));
    assert_eq!(reply["error"], json!("tag must not be empty"));
    let event = h
        .events()
        .into_iter()
        .find(|event| event.name == "command_error")
        .expect("command_error event");
    assert_eq!(event.data["name"], json!("tag"));
}
