use super::*;

fn commit(flow: &PluginFlow, text: &str) {
    flow.stt.update(text);
    assert!(flow.dispatcher.drain(Duration::from_secs(2)));
    flow.capture.emit(8000);
}

#[test]
fn draft_live_commands_use_bundled_plugins() {
    let flow = make_plugin_flow(&[], |config| {
        config.output_mode = OutputMode::Draft;
        config.plugins = vec![
            "dictation".to_string(),
            "markdown".to_string(),
            "commands".to_string(),
        ];
    });
    flow.daemon.session_toggle();
    flow.capture.emit(8000);
    for chunk in [
        "paragraph",
        "paragraph vex",
        "paragraph vex paragraph",
        "paragraph vex paragraph vex",
        "paragraph vex paragraph vex comment",
        "paragraph vex paragraph vex comment test",
    ] {
        commit(&flow, chunk);
    }
    let status = flow.daemon.status();
    let draft = status["draft"]["text"].as_str().unwrap_or("");
    let preview = status["draft"]["preview"].as_str().unwrap_or("");
    assert_eq!(draft, "paragraph\n\n", "status={status}");
    assert_eq!(preview, "<!-- test", "status={status}");
    flow.daemon.session_toggle();
    flow.stt
        .final_text("paragraph vex paragraph vex comment test");
    assert!(flow.dispatcher.drain(Duration::from_secs(2)));
    assert_eq!(flow.daemon.status()["state"], json!("idle"));
}

#[test]
fn draft_marker_goes_into_draft_not_helix() {
    let flow = make_plugin_flow(&[], |config| {
        config.output_mode = OutputMode::Draft;
        config.plugins = vec![
            "dictation".to_string(),
            "markdown".to_string(),
            "commands".to_string(),
        ];
    });
    flow.daemon.session_toggle();
    flow.capture.emit(8000);
    commit(&flow, "alpha");
    commit(&flow, "alpha vex mark");
    flow.capture.emit(8000);
    commit(&flow, "alpha vex mark beta");
    let status = flow.daemon.status();
    let draft = status["draft"]["text"].as_str().unwrap_or("");
    let preview = status["draft"]["preview"].as_str().unwrap_or("");
    assert!(draft.contains("[M1] "), "status={status}");
    assert!(preview.contains("beta"), "status={status}");
    flow.daemon.session_toggle();
    flow.stt.final_text("alpha vex mark beta");
    assert!(flow.dispatcher.drain(Duration::from_secs(2)));
}

#[test]
fn draft_voice_delete_and_undo_edit_active_segment() {
    let flow = make_plugin_flow(&[], |config| {
        config.output_mode = OutputMode::Draft;
        config.plugins = vec![
            "dictation".to_string(),
            "markdown".to_string(),
            "commands".to_string(),
        ];
    });
    flow.daemon.session_toggle();
    flow.capture.emit(8000);
    for chunk in [
        "alpha",
        "alpha beta",
        "alpha beta gamma",
        "alpha beta gamma vex",
        "alpha beta gamma vex delete",
        "alpha beta gamma vex delete last",
        "alpha beta gamma vex delete last word",
    ] {
        commit(&flow, chunk);
    }
    let preview = |flow: &PluginFlow| {
        flow.daemon.status()["draft"]["preview"]
            .as_str()
            .unwrap_or("")
            .to_string()
    };
    assert_eq!(preview(&flow), "alpha beta", "after delete last word");
    for chunk in [
        "alpha beta gamma vex delete last word vex",
        "alpha beta gamma vex delete last word vex delete",
        "alpha beta gamma vex delete last word vex delete last",
        "alpha beta gamma vex delete last word vex delete last two",
        "alpha beta gamma vex delete last word vex delete last two words",
    ] {
        commit(&flow, chunk);
    }
    assert_eq!(preview(&flow), "", "after delete last two words");
    for chunk in [
        "alpha beta gamma vex delete last word vex delete last two words vex",
        "alpha beta gamma vex delete last word vex delete last two words vex undo",
        "alpha beta gamma vex delete last word vex delete last two words vex undo last",
    ] {
        commit(&flow, chunk);
    }
    assert_eq!(preview(&flow), "alpha beta", "after undo last");
    flow.daemon.session_toggle();
    flow.stt.final_text("alpha beta");
    assert!(flow.dispatcher.drain(Duration::from_secs(2)));
}
