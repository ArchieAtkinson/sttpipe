use super::*;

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
        flow.stt.update(chunk);
        flow.capture.emit(8000);
        assert!(flow.dispatcher.drain(Duration::from_secs(2)));
    }
    let status = flow.daemon.status();
    let draft = status["draft"]["text"].as_str().unwrap_or("");
    let preview = status["draft"]["preview"].as_str().unwrap_or("");
    assert_eq!(draft, "paragraph\n\n", "status={status}");
    assert_eq!(preview, "<!-- test", "status={status}");
    flow.daemon.session_toggle();
    flow.stt.final_text("paragraph vex paragraph vex comment test");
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
    flow.stt.update("alpha");
    flow.capture.emit(8000);
    flow.stt.update("alpha vex mark");
    flow.capture.emit(8000);
    assert!(flow.dispatcher.drain(Duration::from_secs(2)));
    flow.capture.emit(8000);
    flow.stt.update("alpha vex mark beta");
    flow.capture.emit(8000);
    assert!(flow.dispatcher.drain(Duration::from_secs(2)));
    let status = flow.daemon.status();
    let draft = status["draft"]["text"].as_str().unwrap_or("");
    let preview = status["draft"]["preview"].as_str().unwrap_or("");
    eprintln!("marker draft status: {status}");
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
        flow.stt.update(chunk);
        flow.capture.emit(8000);
        assert!(flow.dispatcher.drain(Duration::from_secs(2)));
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
        flow.stt.update(chunk);
        flow.capture.emit(8000);
        assert!(flow.dispatcher.drain(Duration::from_secs(2)));
    }
    assert_eq!(preview(&flow), "", "after delete last two words");
    for chunk in [
        "alpha beta gamma vex delete last word vex delete last two words vex",
        "alpha beta gamma vex delete last word vex delete last two words vex undo",
        "alpha beta gamma vex delete last word vex delete last two words vex undo last",
    ] {
        flow.stt.update(chunk);
        flow.capture.emit(8000);
        assert!(flow.dispatcher.drain(Duration::from_secs(2)));
    }
    assert_eq!(preview(&flow), "alpha beta", "after undo last");
    flow.daemon.session_toggle();
    flow.stt.final_text("alpha beta");
    assert!(flow.dispatcher.drain(Duration::from_secs(2)));
}
