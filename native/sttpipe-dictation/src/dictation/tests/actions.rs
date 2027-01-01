use serde_json::{json, Map};

use crate::stream::{Action, OutputOp};

use super::*;

#[test]
fn text_plugin_rewrites_live() {
    let h = make_with(OutputMode::Stream, vec![Box::new(Upper)], |_| {});
    h.start();
    h.capture.emit(16000);
    h.stt.update("Hello world");
    assert_eq!(h.rendered(), "HELLO WORLD");
    h.daemon.session_toggle();
    h.stt.final_text("Hello world.");
    assert_eq!(h.rendered(), "HELLO WORLD.\n\n");
}

#[test]
fn stream_output_off_runs_plugins_on_final() {
    let h = make_with(OutputMode::Segment, vec![Box::new(Upper)], |_| {});
    h.start();
    h.capture.emit(16000);
    h.stt.update("hello");
    assert_eq!(h.rendered(), "");
    h.daemon.session_toggle();
    h.stt.final_text("hello.");
    assert_eq!(h.rendered(), "HELLO.\n\n");
    assert!(!h.events().iter().any(|e| e.name == "error"));
}

#[test]
fn failing_plugin_bypassed() {
    let (broken, _calls) = Broken::new();
    let h = make_with(OutputMode::Stream, vec![broken], |_| {});
    h.start();
    h.capture.emit(16000);
    h.stt.update("Hello");
    assert_eq!(h.rendered(), "Hello");
    assert!(h.log_contains("text plugin Broken disabled: boom"));
}

#[test]
fn append_action_types_after_token() {
    let h = make_with(
        OutputMode::Stream,
        vec![Box::new(EchoThen {
            action: Action::Append {
                text: "!".to_string(),
            },
        })],
        |_| {},
    );
    h.start();
    h.capture.emit(16000);
    h.stt.update("Hi");
    assert_eq!(h.rendered(), "Hi!");
}

#[test]
fn remove_action_backspaces() {
    let h = make_with(
        OutputMode::Stream,
        vec![Box::new(EchoThen {
            action: Action::Remove { count: 2 },
        })],
        |_| {},
    );
    h.start();
    h.capture.emit(16000);
    h.stt.update("Hi");
    assert_eq!(
        h.ops().last(),
        Some(&OutputOp::Replace {
            segment: 0,
            count: 2,
            text: String::new()
        })
    );
    assert_eq!(h.rendered(), "");
}

#[test]
fn replace_action_deletes_then_inserts() {
    let h = make_with(
        OutputMode::Stream,
        vec![Box::new(EchoThen {
            action: Action::Replace {
                count: 2,
                text: "yo".to_string(),
            },
        })],
        |_| {},
    );
    h.start();
    h.capture.emit(16000);
    h.stt.update("Hi");
    assert_eq!(
        h.ops().last(),
        Some(&OutputOp::Replace {
            segment: 0,
            count: 2,
            text: "yo".to_string()
        })
    );
    assert_eq!(h.rendered(), "yo");
}

#[test]
fn remove_beyond_open_segment_ignored() {
    let h = make_with(
        OutputMode::Stream,
        vec![Box::new(EchoThen {
            action: Action::Remove { count: 99 },
        })],
        |_| {},
    );
    h.start();
    h.capture.emit(16000);
    h.stt.update("Hi");
    assert_eq!(h.daemon.status()["state"], json!("recording"));
    assert!(!h.events().iter().any(|e| e.name == "error"));
    assert!(h
        .ops()
        .iter()
        .all(|op| !matches!(op, OutputOp::Replace { .. })));
    assert!(h.log_contains("plugin remove action ignored"));
}

#[test]
fn trigger_action_runs_command() {
    let h = make_with(OutputMode::Stream, vec![Box::new(ParserPlugin)], |_| {});
    h.start();
    h.capture.emit(8000);
    h.stt.update("marker ");
    assert_eq!(h.daemon.status()["state"], json!("recording"));
    h.capture.emit(1280);
    h.stt.update("marker next");
    assert_eq!(h.daemon.status()["state"], json!("recording"));
    let ops = h.ops();
    assert!(ops.iter().any(|op| matches!(
        op,
        OutputOp::Command { name, args }
            if name == "type_marker" && *args == json!({"number": 1})
    )));
}

#[test]
fn command_action_dispatches_op() {
    let h = make_with(
        OutputMode::Stream,
        vec![Box::new(EchoThen {
            action: Action::Command {
                name: "jumplist".to_string(),
                args: Map::new(),
            },
        })],
        |_| {},
    );
    h.start();
    h.capture.emit(16000);
    h.stt.update("Hi");
    assert_eq!(
        h.ops().last(),
        Some(&OutputOp::Command {
            name: "jumplist".to_string(),
            args: json!({})
        })
    );
    assert!(h
        .events()
        .iter()
        .any(|event| event.name == "command" && event.data["name"] == json!("jumplist")));
}

#[test]
fn append_action_while_idle() {
    let h = make();
    h.daemon.apply_actions(vec![Action::Append {
        text: "hello".to_string(),
    }]);
    assert_eq!(h.rendered(), "hello");
    assert_eq!(
        h.ops().last(),
        Some(&OutputOp::Append {
            segment: None,
            text: "hello".to_string()
        })
    );
}

#[test]
fn final_append_before_finish_separator() {
    let h = make_with(
        OutputMode::Segment,
        vec![Box::new(EchoThen {
            action: Action::Append {
                text: "!".to_string(),
            },
        })],
        |_| {},
    );
    h.start();
    h.capture.emit(16000);
    h.stt.update("Hi");
    h.daemon.session_toggle();
    h.stt.final_text("Hi");
    assert_eq!(h.rendered(), "Hi!\n\n");
    assert_eq!(
        h.ops().last(),
        Some(&OutputOp::Append {
            segment: Some(0),
            text: "\n\n".to_string()
        })
    );
}

#[test]
fn final_result_tokens_before_actions() {
    let h = make_with(
        OutputMode::Segment,
        vec![Box::new(WordActionPlugin)],
        |_| {},
    );
    h.start();
    h.capture.emit(16000);
    h.stt.update("one two");
    h.daemon.session_toggle();
    h.stt.final_text("one two");
    assert_eq!(h.rendered(), "one1two2\n\n");
}

#[test]
fn unknown_action_trigger_logged() {
    let h = make();
    h.daemon.apply_actions(vec![Action::Trigger {
        command: "nope".to_string(),
        args: Map::new(),
    }]);
    let mut args = Map::new();
    args.insert("name".to_string(), json!("typo"));
    h.daemon.apply_actions(vec![Action::Trigger {
        command: "tag".to_string(),
        args,
    }]);
    assert_eq!(h.daemon.status()["state"], json!("idle"));
    assert_eq!(h.daemon.status()["tag"], json!("typo"));
    assert!(h.ops().is_empty());
    assert!(h.log_contains("unknown plugin trigger command: \"nope\""));
    let mut empty = Map::new();
    empty.insert("name".to_string(), json!(""));
    h.daemon.apply_actions(vec![Action::Trigger {
        command: "tag".to_string(),
        args: empty,
    }]);
    assert!(h.log_contains("plugin trigger tag ignored: empty tag"));
}

#[test]
fn actions_on_idle_or_closed_logged() {
    let h = make();
    h.daemon.apply_actions(vec![Action::Remove { count: 1 }]);
    h.daemon.apply_actions(vec![Action::Replace {
        count: 1,
        text: "x".to_string(),
    }]);
    assert_eq!(h.daemon.status()["state"], json!("idle"));
    assert!(h.ops().is_empty());
    h.start();
    h.finish_open_segment_output();
    h.daemon.apply_actions(vec![Action::Append {
        text: "x".to_string(),
    }]);
    h.daemon.apply_actions(vec![Action::Remove { count: 1 }]);
    assert!(h.ops().is_empty());
    assert_eq!(h.daemon.status()["state"], json!("recording"));
    let ignored = h
        .logs()
        .iter()
        .filter(|line| line.contains("ignored"))
        .count();
    assert_eq!(ignored, 4);
}

#[test]
fn fatal_plugin_failure_stops_session_and_emits_error() {
    let h = make();
    h.daemon.tag("thought");
    h.start();
    h.capture.emit(8000);
    h.stt.update("hello");
    assert_eq!(h.rendered(), "*hello");
    h.daemon.fatal_plugin_failure("wtype failed".to_string());
    assert!(!h.capture.is_running());
    assert_eq!(h.daemon.status()["state"], json!("idle"));
    assert_eq!(h.daemon.status()["tag"], json!("thought"));
    assert_eq!(h.rendered(), "*hello*");
    assert_eq!(
        h.ops().last(),
        Some(&OutputOp::Append {
            segment: Some(0),
            text: "*".to_string()
        })
    );
    let errors: Vec<_> = h
        .events()
        .into_iter()
        .filter(|e| e.name == "error")
        .collect();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].data["message"], json!("wtype failed"));
    assert_eq!(errors[0].data["source"], json!("plugin"));
    assert_eq!(h.daemon.status()["ok"], json!(true));
    assert_eq!(h.daemon.session_toggle()["ok"], json!(true));
    assert_eq!(h.daemon.status()["state"], json!("recording"));
    assert!(h.capture.is_running());
}

#[test]
fn final_remove_and_replace_apply() {
    for live in [true, false] {
        for (action, expected) in [
            (Action::Remove { count: 1 }, "Hello las\n\n"),
            (
                Action::Replace {
                    count: 1,
                    text: "X".to_string(),
                },
                "Hello lasX\n\n",
            ),
        ] {
            let h = make_with(
                if live {
                    OutputMode::Stream
                } else {
                    OutputMode::Segment
                },
                vec![Box::new(ConditionalAction {
                    needle: "last",
                    action,
                })],
                |_| {},
            );
            h.start();
            h.capture.emit(16000);
            if live {
                h.stt.update("Hello");
            } else {
                h.stt.update("Hello last");
            }
            h.daemon.session_toggle();
            h.stt.final_text("Hello last");
            assert_eq!(h.rendered(), expected);
        }
    }
}

#[test]
fn failed_text_plugin_stays_disabled_next_session() {
    let (broken, calls) = Broken::new();
    let h = make_with(OutputMode::Stream, vec![broken], |_| {});
    h.start();
    h.capture.emit(16000);
    h.stt.update("Hello");
    assert_eq!(h.rendered(), "Hello");
    assert_eq!(*calls.lock().unwrap(), 1);
    h.daemon.session_toggle();
    h.stt.final_text("Hello");
    assert_eq!(h.daemon.status()["state"], json!("idle"));
    h.start();
    h.capture.emit(16000);
    h.stt.update("Bye");
    assert_eq!(h.rendered(), "Hello\n\nBye");
    assert_eq!(*calls.lock().unwrap(), 1);
}

#[test]
fn plugin_state_persists_across_sessions() {
    let (plugin, count) = CounterPlugin::new();
    let h = make_with(OutputMode::Stream, vec![plugin], |_| {});
    h.start();
    h.capture.emit(16000);
    h.stt.update("a");
    h.daemon.session_toggle();
    h.stt.final_text("a");
    assert_eq!(h.daemon.status()["state"], json!("idle"));
    h.start();
    h.capture.emit(16000);
    h.stt.update("b");
    assert_eq!(h.rendered(), "a1\n\nb2");
    assert_eq!(*count.lock().unwrap(), 2);
}
