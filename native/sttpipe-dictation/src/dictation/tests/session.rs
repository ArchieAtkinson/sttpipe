use serde_json::{json, Map, Value};

use crate::stream::{Action, OutputOp};
use crate::tokens::SttToken;

use super::*;

#[test]
fn initial_status() {
    let h = make();
    assert_eq!(
        h.daemon.status(),
        json!({"ok": true, "state": "idle", "tag": null, "input_level": 0.0, "output_mode": "stream", "display": {}, "tentative": ""})
    );
}

#[test]
fn input_level_rises_and_resets_on_stop() {
    let h = make();
    h.start();
    assert_eq!(h.daemon.status()["input_level"], json!(0.0));
    h.capture.emit_audio(0.1, 1280);
    let loud = h.daemon.status()["input_level"].as_f64().unwrap();
    assert!(loud > 0.3 && loud < 0.4, "loud={loud}");
    assert_eq!(h.daemon.session_toggle()["ok"], json!(true));
    assert_eq!(h.daemon.status()["input_level"], json!(0.0));
}

#[test]
fn session_start_opens_stream_and_capture() {
    let h = make();
    h.start();
    assert_eq!(h.daemon.status()["state"], json!("recording"));
    assert_eq!(
        h.stt.calls()[0],
        SttCall::Begin(0, json!({"mode": "cache_aware", "att_right": 6}))
    );
    assert_eq!(h.capture.start_count(), 1);
    let events = h.events();
    let names: Vec<&str> = events.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, vec!["session_start", "session_toggle"]);
    assert_eq!(events[0].data, {
        let mut m = Map::new();
        m.insert("tag".to_string(), Value::Null);
        m
    });
    assert_eq!(events[1].data, {
        let mut m = Map::new();
        m.insert("action".to_string(), json!("start"));
        m
    });
}

#[test]
fn buffered_mode_geometry() {
    let h = make_with(OutputMode::Stream, Vec::new(), |config| {
        config.stt_stream_mode = SttStreamMode::Buffered;
    });
    h.start();
    assert_eq!(
        h.stt.calls()[0],
        SttCall::Begin(
            0,
            json!({"mode": "buffered", "left_ms": 5600, "chunk_ms": 1040, "right_ms": 1040})
        )
    );
}

#[test]
fn audio_batched_to_feed_size() {
    let h = make_with(OutputMode::Stream, Vec::new(), |config| {
        config.stt_feed_ms = 160;
    });
    h.start();
    h.capture.emit(1280);
    assert_eq!(h.stt.samples()[&0], 0);
    h.capture.emit(1280);
    assert_eq!(h.stt.samples()[&0], 2560);
    h.capture.emit(1280);
    h.daemon.session_toggle();
    assert_eq!(h.stt.samples()[&0], 3840);
}

#[test]
fn committed_typed_once_final_adds_suffix() {
    let h = make();
    h.start();
    h.capture.emit(16000);
    // SegmentOutput holds trailing whitespace, so committed "hello "
    // types "hello"; the final suffix supplies the held internal space
    // and the stop boundary appends the paragraph separator.
    h.stt.update("hello ");
    assert_eq!(h.rendered(), "hello");
    h.daemon.session_toggle();
    h.stt.final_text("hello world");
    assert_eq!(h.rendered(), "hello world\n\n");
    assert_eq!(h.daemon.status()["state"], json!("idle"));
    assert_eq!(h.daemon.status()["tag"], Value::Null);
    assert_eq!(
        h.ops(),
        vec![
            OutputOp::Append {
                segment: Some(0),
                text: "hello".to_string()
            },
            OutputOp::Append {
                segment: Some(0),
                text: " world\n\n".to_string()
            },
        ]
    );
}

#[test]
fn stream_output_off_types_at_final() {
    let h = make_with(OutputMode::Segment, Vec::new(), |_| {});
    h.start();
    h.capture.emit(8000);
    h.stt.update("Hello");
    assert_eq!(h.rendered(), "");
    h.daemon.session_toggle();
    h.stt.final_text("Hello.");
    assert_eq!(h.rendered(), "Hello.\n\n");
}

#[test]
fn tag_switch_types_old_and_new_wrappers() {
    let h = make();
    h.start();
    h.capture.emit(8000);
    h.stt.update("Hello");
    h.daemon.tag("comment");
    h.capture.emit(1280);
    h.stt.update("Hello note");
    assert_eq!(h.rendered(), "Hello <!-- note");
    h.daemon.session_toggle();
    h.stt.final_text("Hello note.");
    assert_eq!(h.rendered(), "Hello <!-- note. -->\n\n");
    assert_eq!(h.daemon.status()["state"], json!("idle"));
    assert_eq!(h.daemon.status()["tag"], json!("comment"));
    let stops: Vec<_> = h
        .events()
        .into_iter()
        .filter(|e| e.name == "session_stop")
        .collect();
    assert_eq!(stops.len(), 1);
    assert_eq!(stops[0].at_sample, 9280);
    assert_eq!(stops[0].state, "idle");
    assert_eq!(stops[0].tag, Some(crate::formatting::Tag::new("comment")));
    assert_eq!(stops[0].data["tag"], json!("comment"));
}

#[test]
fn no_default_tag_is_plain_and_persists_after_stop() {
    let h = make();
    assert_eq!(h.daemon.status()["tag"], Value::Null);
    h.start();
    let start = h
        .events()
        .into_iter()
        .find(|e| e.name == "session_start")
        .unwrap();
    assert_eq!(start.data["tag"], Value::Null);
    h.capture.emit(8000);
    h.stt.update("hello");
    assert_eq!(h.rendered(), "hello");
    h.daemon.tag("thought");
    h.capture.emit(1280);
    h.stt.update("hello aside");
    assert_eq!(h.rendered(), "hello *aside");
    h.daemon.session_toggle();
    h.stt.final_text("hello aside");
    assert_eq!(h.rendered(), "hello *aside*\n\n");
    assert_eq!(h.daemon.status()["state"], json!("idle"));
    assert_eq!(h.daemon.status()["tag"], json!("thought"));
}

#[test]
fn plugin_free_plain_dictation() {
    let h = make();
    h.start();
    h.capture.emit(8000);
    h.stt.update("plain text");
    h.daemon.session_toggle();
    h.stt.final_text("plain text.");
    assert_eq!(h.rendered(), "plain text.\n\n");
    assert_eq!(h.daemon.status()["tag"], Value::Null);
    let payload = h.timeline_payload();
    assert_eq!(payload["tokens"][0]["tag"], Value::Null);
    let start = payload["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["name"] == "session_start")
        .unwrap();
    assert_eq!(start["data"]["tag"], Value::Null);
}

#[test]
fn commands_ignored_while_stopping() {
    let h = make();
    h.start();
    h.daemon.session_toggle();
    assert_eq!(h.daemon.tag("comment")["ok"], json!(true));
    h.stt.final_text("bye");
    assert_eq!(h.rendered(), "bye\n\n");
    assert_eq!(
        h.daemon.status(),
        json!({"ok": true, "state": "idle", "tag": null, "input_level": 0.0, "output_mode": "stream", "display": {}, "tentative": ""})
    );
    assert_eq!(h.stt.calls().last(), Some(&SttCall::End(0)));
}

#[test]
fn final_revision_closes_wrapper_without_repair() {
    let h = make();
    h.start();
    h.daemon.tag("comment");
    h.stt.final_text("");
    h.capture.emit(8000);
    h.stt.update("helo");
    h.daemon.session_toggle();
    h.stt.final_text("Hello.");
    assert_eq!(h.rendered(), "<!-- helo -->\n\n");
    let errors: Vec<_> = h
        .events()
        .into_iter()
        .filter(|e| e.name == "error")
        .collect();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].data["source"], json!("stt-final"));
    assert!(h.log_contains("final text revised the typed prefix"));
    assert_eq!(h.daemon.status()["state"], json!("idle"));
}

#[test]
fn final_may_drop_committed_trailing_space() {
    let h = make();
    h.start();
    h.capture.emit(8000);
    h.stt.update("Hello ");
    assert_eq!(h.rendered(), "Hello");
    h.daemon.session_toggle();
    h.stt.final_text("Hello.");
    assert_eq!(h.rendered(), "Hello.\n\n");
    assert!(!h.events().iter().any(|e| e.name == "error"));
}

#[test]
fn final_suffix_supplies_internal_space() {
    let h = make();
    h.start();
    h.capture.emit(8000);
    h.stt.update("Hello ");
    h.daemon.session_toggle();
    h.stt.final_text("Hello world");
    assert_eq!(h.rendered(), "Hello world\n\n");
}

#[test]
fn stale_final_ignored() {
    let h = make();
    h.start();
    h.capture.emit(8000);
    h.stt.final_for_text(99, "old");
    assert_eq!(h.rendered(), "");
    assert_eq!(h.daemon.status()["state"], json!("recording"));
}

#[test]
fn worker_error_fails_session_and_keeps_typed_text() {
    let h = make();
    h.start();
    h.capture.emit(8000);
    h.stt.update("Hi");
    h.stt.error("worker died");
    assert_eq!(h.rendered(), "Hi");
    assert_eq!(h.daemon.status()["state"], json!("idle"));
    assert!(!h.capture.is_running());
    let errors: Vec<_> = h
        .events()
        .into_iter()
        .filter(|e| e.name == "error")
        .collect();
    assert_eq!(errors.last().unwrap().data["source"], json!("stt"));
    assert_eq!(errors.last().unwrap().data["message"], json!("worker died"));
}

#[test]
fn capture_error_fails_session() {
    let h = make();
    h.start();
    h.capture.error("no mic");
    assert_eq!(h.daemon.status()["state"], json!("idle"));
    let errors: Vec<_> = h
        .events()
        .into_iter()
        .filter(|e| e.name == "error")
        .collect();
    assert_eq!(errors.last().unwrap().data["source"], json!("capture"));
    assert_eq!(errors.last().unwrap().data["message"], json!("no mic"));
}

#[test]
fn status_error_holds_after_failure_and_clears_on_next_recording() {
    let h = make();
    h.start();
    h.capture.error("no mic");
    let status = h.daemon.status();
    assert_eq!(status["state"], json!("idle"));
    assert_eq!(status["error"], json!("no mic"));
    // The error remains visible across idle status polls.
    assert_eq!(h.daemon.status()["error"], json!("no mic"));
    assert_eq!(h.daemon.plugin_status()["error"], json!("no mic"));
    // Starting the next recording clears the held error.
    h.start();
    let recording = h.daemon.status();
    assert_eq!(recording["state"], json!("recording"));
    assert!(recording.get("error").is_none());
    assert!(h.daemon.plugin_status().get("error").is_none());
}

#[test]
fn status_error_holds_after_failed_start() {
    let h = make();
    h.capture.set_fail_start("no mic");
    let reply = h.daemon.session_toggle();
    assert_eq!(reply["ok"], json!(false));
    assert_eq!(reply["error"], json!("no mic"));
    assert_eq!(h.daemon.status()["state"], json!("idle"));
    assert_eq!(h.daemon.status()["error"], json!("no mic"));
    assert_eq!(h.daemon.plugin_status()["error"], json!("no mic"));
}

#[test]
fn typing_failure_reports_error() {
    let h = make();
    h.start();
    h.capture.emit(8000);
    h.stt.update("Hi");
    h.daemon.fatal_plugin_failure("wtype failed".to_string());
    assert_eq!(h.daemon.status()["state"], json!("idle"));
    assert_eq!(h.daemon.status()["tag"], Value::Null);
    assert!(!h.capture.is_running());
    let errors: Vec<_> = h
        .events()
        .into_iter()
        .filter(|e| e.name == "error")
        .collect();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].data["source"], json!("plugin"));
    assert_eq!(errors[0].data["message"], json!("wtype failed"));
    assert!(h.log_contains("error: wtype failed"));
}

#[test]
fn dead_worker_restarted_on_next_session() {
    let h = make();
    h.daemon.prepare();
    h.stt.error("worker exited");
    assert_eq!(h.daemon.status()["state"], json!("idle"));
    assert_eq!(h.daemon.status()["error"], json!("worker exited"));
    assert_eq!(h.daemon.session_toggle()["ok"], json!(true));
    assert!(h.daemon.status().get("error").is_none());
    let factory_stts = h.factory_stts.lock().unwrap().clone();
    assert_eq!(factory_stts.len(), 1);
    let fresh = &factory_stts[0];
    assert_eq!(
        fresh.calls()[0],
        SttCall::Begin(0, json!({"mode": "cache_aware", "att_right": 6}))
    );
    assert!(h.capture.is_running());
    assert!(h.log_contains("restarting stt worker after: worker exited"));
}

#[test]
fn worker_start_failure_blocks_session() {
    let h = make();
    h.stt.set_fail_start("no worker");
    let reply = h.daemon.session_toggle();
    assert_eq!(reply["ok"], json!(false));
    assert_eq!(reply["error"], json!("no worker"));
    assert_eq!(h.daemon.status()["state"], json!("idle"));
    assert!(!h.capture.is_running());
    assert!(h.log_contains("error: no worker"));
    let errors: Vec<_> = h
        .events()
        .into_iter()
        .filter(|e| e.name == "error")
        .collect();
    assert_eq!(errors.last().unwrap().data["source"], json!("stt"));
    assert_eq!(errors.last().unwrap().data["message"], json!("no worker"));
    // Server still answers status.
    assert_eq!(h.daemon.status()["ok"], json!(true));
    let reply2 = h.daemon.session_toggle();
    assert_eq!(reply2["ok"], json!(true));
    assert!(h.log_contains("restarting stt worker after: no worker"));
    assert_eq!(h.factory_stts.lock().unwrap().len(), 1);
    assert!(h.capture.is_running());
}

#[test]
fn empty_tag_while_recording_is_rejected_without_aborting_session() {
    let h = make();
    h.start();
    h.capture.emit(8000);
    h.stt.update("hello");
    let reply = h.daemon.tag("");
    assert_eq!(reply["ok"], json!(false));
    assert_eq!(reply["error"], json!("tag must not be empty"));
    assert_eq!(reply["state"], json!("recording"));
    assert_eq!(h.daemon.status()["state"], json!("recording"));
    assert!(h.capture.is_running());
    assert!(!h.events().iter().any(|event| event.name == "error"));
    h.daemon.session_toggle();
    h.stt.final_text("hello");
    assert_eq!(h.daemon.status()["state"], json!("idle"));
    assert_eq!(h.rendered(), "hello\n\n");
}

#[test]
fn prepare_after_close_does_not_respawn_worker() {
    let h = make();
    h.daemon.close();
    h.daemon.prepare();
    assert_eq!(h.factory_stts.lock().unwrap().len(), 0);
    assert!(h.log_contains("stt worker failed to start: engine is closed"));
}

#[test]
fn display_items_are_served_and_cleared_on_session_transition() {
    let h = make();
    h.display
        .publish(
            "cues",
            "active",
            Some(&json!({"type": "badge", "text": "prose"})),
        )
        .unwrap();
    assert_eq!(
        h.daemon.status()["display"]["cues.active"],
        json!({"type": "badge", "text": "prose"})
    );
    assert_eq!(
        h.daemon.display(),
        json!({"ok": true, "items": {"cues.active": {"type": "badge", "text": "prose"}}})
    );
    h.start();
    // Session start clears pre-session items before the session_start event.
    assert_eq!(h.daemon.display()["items"], json!({}));
    h.display
        .publish(
            "cues",
            "active",
            Some(&json!({"type": "text", "text": "live"})),
        )
        .unwrap();
    assert_eq!(
        h.daemon.status()["display"]["cues.active"],
        json!({"type": "text", "text": "live"})
    );
    h.capture.emit(16000);
    h.stt.update("hello ");
    h.daemon.session_toggle();
    h.stt.final_text("hello world");
    assert_eq!(h.daemon.status()["state"], json!("idle"));
    assert_eq!(h.daemon.display()["items"], json!({}));
    assert_eq!(h.daemon.status()["display"], json!({}));
}

#[test]
fn stale_session_silence_actions_are_dropped_after_stop() {
    let h = make();
    h.start();
    h.capture.emit(1280);
    let session = h
        .events()
        .into_iter()
        .find(|event| event.name == "session_start")
        .unwrap()
        .session;
    h.daemon.session_toggle();
    h.stt.final_text("bye");
    assert_eq!(h.daemon.status()["state"], json!("idle"));

    h.daemon.apply_actions_for_session(
        session,
        vec![
            Action::Event {
                name: "silence_start".to_string(),
                data: Map::new(),
                at_sample: Some(0),
            },
            Action::Event {
                name: "silence_tick".to_string(),
                data: value_map(vec![("silent_ms", json!(250.0))]),
                at_sample: Some(4000),
            },
            Action::Event {
                name: "silence_end".to_string(),
                data: value_map(vec![
                    ("silent_ms", json!(250.0)),
                    ("reason", json!("session_stop")),
                ]),
                at_sample: Some(4000),
            },
        ],
    );
    let payload = h.timeline_payload();
    let events = payload["events"].as_array().unwrap();
    assert!(!events
        .iter()
        .any(|event| event["name"].as_str().unwrap_or("").starts_with("silence")));
    assert_eq!(h.daemon.status()["state"], json!("idle"));
    assert_eq!(h.daemon.status()["tag"], Value::Null);

    // Even in a new session, stale actions from the previous generation
    // are rejected.
    h.start();
    h.daemon.apply_actions_for_session(
        session,
        vec![Action::Event {
            name: "silence_tick".to_string(),
            data: Map::new(),
            at_sample: Some(0),
        }],
    );
    let payload = h.timeline_payload();
    assert!(!payload["events"]
        .as_array()
        .unwrap()
        .iter()
        .any(|event| event["name"] == "silence_tick"));
}

#[test]
fn stopping_session_accepts_current_session_silence_end_before_stop_event() {
    let h = make();
    h.start();
    h.capture.emit(1280);
    let session = h
        .events()
        .into_iter()
        .find(|event| event.name == "session_start")
        .unwrap()
        .session;
    h.daemon.session_toggle();
    h.daemon.apply_actions_for_session(
        session,
        vec![Action::Event {
            name: "silence_end".to_string(),
            data: value_map(vec![
                ("silent_ms", json!(80.0)),
                ("reason", json!("session_stop")),
            ]),
            at_sample: Some(1280),
        }],
    );
    h.stt.final_text("bye");
    let payload = h.timeline_payload();
    let events = payload["events"].as_array().unwrap();
    let silence_index = events
        .iter()
        .position(|event| event["name"] == "silence_end")
        .expect("silence_end recorded while stopping");
    let stop_index = events
        .iter()
        .position(|event| event["name"] == "session_stop")
        .expect("session_stop recorded");
    assert!(silence_index < stop_index, "{events:?}");
    assert_eq!(events[silence_index]["at_sample"], json!(1280));
}

#[test]
fn explicit_plugin_event_with_older_sample_is_dropped() {
    let h = make();
    h.start();
    h.capture.emit(8000);
    h.daemon.tag("comment");
    let session = h
        .events()
        .into_iter()
        .find(|event| event.name == "session_start")
        .unwrap()
        .session;
    h.daemon.apply_actions_for_session(
        session,
        vec![Action::Event {
            name: "silence_tick".to_string(),
            data: value_map(vec![("silent_ms", json!(250.0))]),
            at_sample: Some(4000),
        }],
    );
    let payload = h.timeline_payload();
    assert!(!payload["events"]
        .as_array()
        .unwrap()
        .iter()
        .any(|event| event["name"] == "silence_tick"));
    assert!(h.log_contains("plugin event \"silence_tick\" ignored: stale sample 4000"));
}

#[test]
fn capture_start_failure_logs_capture_source() {
    let h = make();
    h.capture.set_fail_start("no mic");
    let reply = h.daemon.session_toggle();
    assert_eq!(reply["ok"], json!(false));
    assert_eq!(reply["error"], json!("no mic"));
    assert_eq!(h.daemon.status()["state"], json!("idle"));
    assert!(!h.capture.is_running());
    assert!(h.log_contains("capture error: no mic"));
    assert!(!h.log_contains("stt worker error: no mic"));
    let errors: Vec<_> = h
        .events()
        .into_iter()
        .filter(|event| event.name == "error")
        .collect();
    assert_eq!(errors.last().unwrap().data["source"], json!("capture"));
    assert_eq!(errors.last().unwrap().data["message"], json!("no mic"));
}

#[test]
fn stream_output_off_emits_at_segment_end() {
    let h = make_with(OutputMode::Segment, Vec::new(), |_| {});
    h.start();
    h.capture.emit(8000);
    h.stt.update("Hello");
    assert_eq!(h.rendered(), "");
    h.daemon.tag("comment");
    h.capture.emit(1280);
    h.stt.update("Hello note");
    assert_eq!(h.rendered(), "Hello ");
    h.daemon.session_toggle();
    h.stt.final_text("Hello note.");
    assert_eq!(h.rendered(), "Hello <!-- note. -->\n\n");
}

#[test]
fn stream_output_off_revision_types_final_text_once_without_error() {
    let h = make_with(OutputMode::Segment, Vec::new(), |_| {});
    h.start();
    h.capture.emit(16000);
    h.stt.update("helo");
    assert_eq!(h.rendered(), "");
    assert!(h.ops().is_empty());
    h.daemon.session_toggle();
    h.stt.final_text("Hello.");
    assert_eq!(h.rendered(), "Hello.\n\n");
    assert_eq!(
        h.ops(),
        vec![OutputOp::Append {
            segment: Some(0),
            text: "Hello.\n\n".to_string(),
        }]
    );
    assert!(!h.events().iter().any(|event| event.name == "error"));
    assert!(!h.log_contains("revised"));
}

#[test]
fn stream_output_off_revision_does_not_duplicate_straddling_token() {
    let h = make_with(OutputMode::Segment, Vec::new(), |_| {});
    h.start();
    h.capture.emit(8000);
    h.daemon.tag("prose");
    h.stt.update_tokens(
        "one two three",
        vec![
            SttToken {
                text: "one".to_string(),
                t0_ms: Some(0),
                t1_ms: Some(600),
            },
            SttToken {
                text: "two".to_string(),
                t0_ms: Some(500),
                t1_ms: Some(700),
            },
            SttToken {
                text: "three".to_string(),
                t0_ms: Some(700),
                t1_ms: Some(900),
            },
        ],
    );
    let stream = h.stt.current();
    h.daemon.session_toggle();
    h.stt.final_for(
        stream,
        "One two three.",
        vec![
            SttToken {
                text: "One".to_string(),
                t0_ms: Some(0),
                t1_ms: Some(600),
            },
            SttToken {
                text: "two".to_string(),
                t0_ms: Some(500),
                t1_ms: Some(700),
            },
            SttToken {
                text: "three.".to_string(),
                t0_ms: Some(700),
                t1_ms: Some(900),
            },
        ],
    );
    // "One" starts before the boundary (t0 = 0) and straddles it
    // (t1 = 9600 > 8000). Normal segment assignment keeps it in the
    // first segment, so the off-mode revision filter must not reintroduce
    // it into the second segment.
    assert_eq!(h.rendered(), "one two three.\n\n");
    assert!(!h.rendered().contains("One"));
    let payload = h.timeline_payload();
    let second: Vec<_> = payload["tokens"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|token| token["segment"] == json!(1))
        .map(|token| token["text"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(second, vec!["two ".to_string(), "three.".to_string()]);
}
