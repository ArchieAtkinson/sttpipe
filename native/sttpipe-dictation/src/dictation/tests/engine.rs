use serde_json::{json, Value};

use crate::stream::{Action, Event, OutputOp};
use crate::tokens::SttToken;

use super::*;

#[test]
fn audio_after_barrier_waits() {
    let h = make();
    h.start();
    h.capture.emit(8000);
    h.stt.update("Hi");
    assert_eq!(h.rendered(), "Hi");
    h.daemon.apply_actions(vec![Action::Boundary {
        paragraph_end: false,
        next_tag: None,
        after: vec![Action::Command {
            name: "type_marker".to_string(),
            args: value_map(vec![("number", json!(1))]),
        }],
    }]);
    assert!(!h
        .ops()
        .iter()
        .any(|op| matches!(op, OutputOp::Command { .. })));
    h.capture.emit(1280);
    h.stt.update("Hi there");
    assert_eq!(h.rendered(), "Hi there");
    let ops = h.ops();
    let command_index = ops
        .iter()
        .position(|op| matches!(op, OutputOp::Command { name, .. } if name == "type_marker"))
        .expect("after command");
    assert!(ops[command_index + 1..]
        .iter()
        .any(|op| matches!(op, OutputOp::Append { text, .. } if text.contains("there"))));
    assert_eq!(h.stt.samples().len(), 1);
    assert_eq!(h.stt.samples()[&0], 9280);
    assert_eq!(h.daemon.status()["state"], json!("recording"));
}

#[test]
fn boundary_after_action_runs_after_text_then_continues() {
    let h = make();
    h.start();
    h.capture.emit(8000);
    h.stt.update("Hello");
    h.daemon.apply_actions(vec![Action::Boundary {
        paragraph_end: false,
        next_tag: None,
        after: vec![Action::Command {
            name: "type_marker".to_string(),
            args: value_map(vec![("number", json!(1))]),
        }],
    }]);
    h.capture.emit(1280);
    h.stt.update("Hello Next");
    assert_eq!(h.daemon.status()["state"], json!("recording"));
    let ops = h.ops();
    let command_index = ops
        .iter()
        .position(|op| matches!(op, OutputOp::Command { name, .. } if name == "type_marker"))
        .expect("after command");
    assert!(ops[command_index + 1..]
        .iter()
        .any(|op| matches!(op, OutputOp::Append { text, .. } if text.contains("Next"))));
    assert_eq!(h.rendered(), "Hello Next");
}

#[test]
fn end_paragraph_boundary_breaks_and_resumes_prose_at_sample() {
    let h = make();
    h.daemon.tag("thought");
    h.start();
    h.capture.emit(8000);
    h.stt.update("one");
    assert_eq!(h.rendered(), "*one");
    // This is the action the bundled dictation plugin returns for the
    // `end-paragraph` command.
    h.daemon.apply_actions(vec![Action::Boundary {
        paragraph_end: true,
        next_tag: Some("prose".to_string()),
        after: Vec::new(),
    }]);
    h.capture.emit(1280);
    h.stt.update("one two");
    h.daemon.session_toggle();
    h.stt.final_text("one two");
    assert_eq!(h.rendered(), "*one*\n\ntwo\n\n");
    let finals: Vec<_> = h
        .events()
        .into_iter()
        .filter(|event| event.name == "segment_final")
        .collect();
    assert_eq!(finals[0].at_sample, 8000);
    assert_eq!(finals[0].data["paragraph_end"], json!(true));
    assert_eq!(finals[0].data["next_tag"], json!("prose"));
    assert_eq!(finals[0].data["tag"], json!("thought"));
    assert!(h.log_contains("segment 0 committed under tag=thought; next tag=prose"));
}

#[test]
fn boundary_after_append_applies_to_next_segment() {
    let h = make();
    h.start();
    h.capture.emit(8000);
    h.stt.update("Hello");
    h.daemon.apply_actions(vec![Action::Boundary {
        paragraph_end: false,
        next_tag: Some("prose".to_string()),
        after: vec![Action::Append {
            text: "[after]".to_string(),
        }],
    }]);
    h.capture.emit(1280);
    h.stt.update("Hello world");
    assert_eq!(h.rendered(), "Hello [after] world");
    assert!(!h.log_contains("append action ignored"));
}

#[test]
fn boundary_then_tag_queues_both_boundaries() {
    let h = make();
    h.start();
    h.capture.emit(8000);
    h.stt.update("one");
    h.daemon.apply_actions(vec![Action::Boundary {
        paragraph_end: false,
        next_tag: None,
        after: Vec::new(),
    }]);
    h.daemon.tag("comment");
    h.capture.emit(1280);
    h.stt.update("one two");
    assert_eq!(h.daemon.status()["tag"], json!("comment"));
    h.daemon.session_toggle();
    h.stt.final_text("one two");
    assert_eq!(h.rendered(), "one <!-- two -->\n\n");
}

#[test]
fn timeline_records_tokens_and_events() {
    let h = make();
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
    h.daemon.tag("thought");
    let payload = h.timeline_payload();
    let events = payload["events"].as_array().unwrap();
    assert!(events
        .iter()
        .any(|e| e["name"] == "session_start" && e["at_sample"] == 0));
    let tag_event = events.iter().find(|e| e["name"] == "tag").unwrap();
    assert_eq!(tag_event["at_sample"], json!(8000));
    assert_eq!(tag_event["data"], json!({"name": "thought"}));
    let token = payload["tokens"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["text"].as_str().unwrap().trim() == "hello")
        .unwrap();
    assert_eq!(token["t0_sample"], json!(0));
    assert_eq!(token["t1_sample"], json!(8000));
}

#[test]
fn segment_final_at_boundary_no_stop_on_tag_switch() {
    let h = make();
    h.start();
    h.capture.emit(8000);
    h.stt.update("one");
    h.daemon.tag("comment");
    h.capture.emit(1280);
    h.stt.update("one two");
    let payload = h.timeline_payload();
    let events = payload["events"].as_array().unwrap();
    let finals: Vec<_> = events
        .iter()
        .filter(|e| e["name"] == "segment_final")
        .collect();
    assert_eq!(
        finals,
        vec![&json!({
            "name": "segment_final",
            "at_sample": 8000,
            "at_ms": 500.0,
            "data": {
                "segment": 0,
                "tag": null,
                "text": "one",
                "paragraph_end": false,
                "next_tag": "comment",
            }
        })]
    );
    assert!(!events.iter().any(|e| e["name"] == "session_stop"));
}

#[test]
fn timeline_records_original_tokens_before_plugins() {
    let h = make_with(OutputMode::Stream, vec![Box::new(Upper)], |_| {});
    h.start();
    h.capture.emit(8000);
    h.stt.update("Hello world");
    assert_eq!(h.rendered(), "HELLO WORLD");
    let payload = h.timeline_payload();
    let texts: Vec<String> = payload["tokens"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["text"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(texts, vec!["Hello ", "world"]);
}

#[test]
fn plugin_emitted_event_uses_explicit_sample_when_given() {
    let h = make();
    h.start();
    h.capture.emit(8000);
    h.daemon.apply_actions(vec![Action::Event {
        name: "custom_event".to_string(),
        data: value_map(vec![("duration_ms", json!(420))]),
        at_sample: Some(4000),
    }]);
    let events: Vec<Event> = h
        .events()
        .into_iter()
        .filter(|event| event.name == "custom_event")
        .collect();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].at_sample, 4000);
    assert_eq!(events[0].data["duration_ms"], json!(420));
}

#[test]
fn label_at_sample_records_tag_event_and_boundary() {
    let h = make();
    h.start();
    h.capture.emit(8000);
    h.stt.update("one");
    h.daemon.tag("thought");
    assert_eq!(h.daemon.status()["tag"], json!("thought"));
    let tag_event = h
        .events()
        .into_iter()
        .find(|event| event.name == "tag")
        .expect("tag event");
    assert_eq!(tag_event.at_sample, 8000);
    assert_eq!(tag_event.data["name"], json!("thought"));
    h.capture.emit(1280);
    h.stt.update("one two");
    assert_eq!(h.rendered(), "one *two");
    let payload = h.timeline_payload();
    let final_segment = payload["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["name"] == "segment_final")
        .unwrap();
    assert_eq!(final_segment["at_sample"], json!(8000));
    assert_eq!(final_segment["data"]["tag"], Value::Null);
    assert_eq!(final_segment["data"]["next_tag"], json!("thought"));
}

#[test]
fn label_change_and_no_change_control_boundaries() {
    let h = make();
    h.start();
    h.capture.emit(8000);
    h.stt.update("one");
    h.daemon.tag("thought");
    h.daemon.tag("thought");
    let tag_events = h
        .events()
        .into_iter()
        .filter(|event| event.name == "tag")
        .count();
    assert_eq!(tag_events, 1);
    h.capture.emit(1280);
    h.stt.update("one two");
    assert_eq!(h.rendered(), "one *two");
    let payload = h.timeline_payload();
    let finals = payload["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["name"] == "segment_final")
        .count();
    assert_eq!(finals, 1);

    h.daemon.tag("comment");
    h.capture.emit(1280);
    h.stt.update("one two three");
    assert_eq!(h.rendered(), "one *two* <!-- three");
    let payload = h.timeline_payload();
    let tag_names: Vec<_> = payload["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["name"] == "tag")
        .map(|event| event["data"]["name"].clone())
        .collect();
    assert_eq!(tag_names, vec![json!("thought"), json!("comment")]);
}

#[test]
fn generic_boundary_paragraph_end_is_metadata_not_a_tag_reset() {
    let h = make();
    h.daemon.tag("thought");
    h.start();
    h.capture.emit(8000);
    h.stt.update("one");
    h.daemon.apply_actions(vec![Action::Boundary {
        paragraph_end: true,
        next_tag: None,
        after: Vec::new(),
    }]);
    h.capture.emit(1280);
    h.stt.update("one two");
    assert_eq!(h.rendered(), "*one*\n\n*two");
    assert_eq!(h.daemon.status()["tag"], json!("thought"));
    let payload = h.timeline_payload();
    let final_segment = payload["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["name"] == "segment_final")
        .unwrap();
    assert_eq!(final_segment["data"]["paragraph_end"], json!(true));
    assert_eq!(final_segment["data"]["next_tag"], json!("thought"));
    h.daemon.session_toggle();
    h.stt.final_text("one two");
    assert_eq!(h.rendered(), "*one*\n\n*two*\n\n");
    assert_eq!(h.daemon.status()["tag"], json!("thought"));
}

#[test]
fn generic_named_event_action_records_at_sample() {
    let h = make();
    h.start();
    h.capture.emit(8000);
    h.daemon.apply_actions(vec![Action::Event {
        name: "custom_event".to_string(),
        data: value_map(vec![("value", json!(7))]),
        at_sample: None,
    }]);
    let payload = h.timeline_payload();
    let event = payload["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["name"] == "custom_event")
        .expect("custom event in timeline");
    assert_eq!(event["at_sample"], json!(8000));
    assert_eq!(event["data"], json!({"value": 7}));
    let sink_event = h
        .events()
        .into_iter()
        .find(|event| event.name == "custom_event")
        .expect("custom event forwarded");
    assert_eq!(sink_event.at_sample, 8000);
    assert_eq!(sink_event.data["value"], json!(7));
}

#[test]
fn tick_is_forwarded_on_audio_frames() {
    let h = make();
    h.start();
    h.capture.emit(1280);
    assert_eq!(h.ticks(), vec![1280]);
    h.capture.emit(640);
    assert_eq!(h.ticks(), vec![1280, 1920]);
}

fn one_stt_token(text: &str) -> SttToken {
    SttToken {
        text: text.to_string(),
        t0_ms: Some(0),
        t1_ms: Some(500),
    }
}

#[test]
fn token_is_delivered_in_stream_mode() {
    let h = make();
    h.start();
    h.capture.emit(8000);
    h.stt.update_tokens("hello", vec![one_stt_token("Hello")]);
    let tokens = h.tokens();
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens[0].0.text.trim(), "hello");
    assert_eq!(tokens[0].0.t0_sample, Some(0));
    assert_eq!(tokens[0].0.t1_sample, Some(8000));
    assert_eq!(tokens[0].1, 8000);
}

#[test]
fn token_is_delivered_before_segment_buffering() {
    let h = make_with(OutputMode::Segment, Vec::new(), |_| {});
    h.start();
    h.capture.emit(8000);
    h.stt.update_tokens("hello", vec![one_stt_token("Hello")]);
    let tokens = h.tokens();
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens[0].0.text.trim(), "hello");
    assert_eq!(tokens[0].1, 8000);
    assert_eq!(h.rendered(), "");
    h.daemon.session_toggle();
    h.stt.final_text("Hello");
    assert_eq!(h.tokens().len(), 1);
}

#[test]
fn token_is_delivered_in_draft_mode() {
    let h = make_with(OutputMode::Draft, Vec::new(), |_| {});
    h.start();
    h.capture.emit(8000);
    h.stt.update_tokens("hello", vec![one_stt_token("Hello")]);
    let tokens = h.tokens();
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens[0].0.text.trim(), "hello");
    assert_eq!(tokens[0].1, 8000);
    assert_eq!(h.rendered(), "");
}

#[test]
fn tentative_is_delivered_while_recording() {
    let h = make();
    h.start();
    h.capture.emit(8000);
    h.stt.update_tentative("hello", " wor");
    assert_eq!(h.tentatives(), vec![(" wor".to_string(), 8000)]);
    h.stt.update_tentative("hello world", " again");
    assert_eq!(
        h.tentatives(),
        vec![(" wor".to_string(), 8000), (" again".to_string(), 8000)]
    );
}

#[test]
fn tentative_is_not_delivered_after_stop() {
    let h = make();
    h.start();
    h.capture.emit(8000);
    h.daemon.session_toggle();
    h.stt.update_tentative("hello", " wor");
    assert!(h.tentatives().is_empty());
}

#[test]
fn status_reports_tentative_while_recording() {
    let h = make();
    h.start();
    h.capture.emit(8000);
    h.stt.update_tentative("hello", " wor");
    assert_eq!(h.daemon.status()["tentative"], json!(" wor"));
    assert_eq!(h.daemon.plugin_status()["tentative"], json!(" wor"));
}

#[test]
fn edit_barrier_stays_within_the_open_segment() {
    let h = make();
    h.start();
    h.capture.emit(8000);
    h.stt.update("one");
    h.daemon.apply_actions(vec![Action::Boundary {
        paragraph_end: false,
        next_tag: None,
        after: Vec::new(),
    }]);
    h.capture.emit(1280);
    h.stt.update("one two");
    assert_eq!(h.rendered(), "one two");
    h.daemon.apply_actions(vec![Action::Remove { count: 3 }]);
    assert_eq!(h.rendered(), "one ");
    h.daemon.apply_actions(vec![Action::Remove { count: 4 }]);
    assert_eq!(h.rendered(), "one ");
    assert!(h.log_contains("remove action ignored"));
}
