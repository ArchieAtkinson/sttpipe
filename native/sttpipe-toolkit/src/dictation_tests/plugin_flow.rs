use super::*;

#[test]
fn plugin_triggered_session_start_does_not_deadlock_worker() {
    let flow = make_plugin_flow(
        &[(
            "toggle",
            r#"
            local vb = require("sttpipe")
            return {
              on_event = function(event)
                if event.event == "command" and event.data.name == "go" then
                  -- Duplicate triggers in one callback must still start once.
                  return {
                    { op = "trigger", command = "session-toggle", args = {} },
                    { op = "trigger", command = "session-toggle", args = {} },
                  }
                end
                if event.event == "session_start" and event.tag ~= "prose" then
                  return { { op = "trigger", command = "tag", args = { name = "prose" } } }
                end
              end,
            }
            "#,
        )],
        |_| {},
    );
    assert_eq!(flow.daemon.command("go", Map::new())["ok"], json!(true));
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if flow.daemon.status()["state"] == json!("recording") {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(flow.daemon.status()["state"], json!("recording"));
    assert_eq!(flow.daemon.status()["tag"], json!("prose"));
    flow.capture.emit(8000);
    flow.stt.update("hello");
    assert!(flow.dispatcher.drain(Duration::from_secs(2)));
    // Duplicate triggers must not stop the freshly started session.
    assert_eq!(flow.daemon.status()["state"], json!("recording"));
    let payload = flow.daemon.timeline();
    let token = payload["tokens"]
        .as_array()
        .unwrap()
        .iter()
        .find(|token| token["text"].as_str().unwrap_or("").trim() == "hello")
        .expect("token after plugin-triggered start");
    assert_eq!(token["tag"], json!("prose"));
    assert!(!flow
        .logs
        .lock()
        .unwrap()
        .iter()
        .any(|line| line.contains("session-start actions timed out")));
}

#[test]
fn queued_background_start_racing_user_start_is_a_noop() {
    let flow = make_plugin_flow(&[("noop", "return {}")], |_| {});
    let idle_generation = flow.daemon.plugin_session_generation();
    assert_eq!(flow.daemon.session_toggle()["ok"], json!(true));
    assert_eq!(flow.daemon.status()["state"], json!("recording"));
    // Captured Start action from an idle trigger executes after the user
    // already started a session; it must be a no-op, not a toggle.
    flow.daemon
        .dispatch_control_action(ControlAction::Start(idle_generation));
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        let ignored = flow
            .logs
            .lock()
            .unwrap()
            .iter()
            .filter(|line| line.contains("session-toggle start ignored"))
            .count();
        if ignored >= 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        flow.logs
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.contains("session-toggle start ignored")),
        "control queue did not process the queued start"
    );
    assert_eq!(flow.daemon.status()["state"], json!("recording"));

    let recording_generation = flow.daemon.plugin_session_generation();
    flow.daemon
        .dispatch_control_action(ControlAction::Stop(recording_generation));
    assert_eq!(flow.daemon.status()["state"], json!("recording"));
    flow.stt.final_text("bye");
    assert_eq!(flow.daemon.status()["state"], json!("idle"));
    // A duplicate captured Stop after idle is also a no-op.
    flow.daemon
        .dispatch_control_action(ControlAction::Stop(recording_generation));
    assert_eq!(flow.daemon.status()["state"], json!("idle"));

    // A full user start/stop cycle also invalidates a Start queued while
    // idle earlier: it must not start a new session afterwards.
    let idle_generation = flow.daemon.plugin_session_generation();
    assert_eq!(flow.daemon.session_toggle()["ok"], json!(true));
    assert_eq!(flow.daemon.session_toggle()["ok"], json!(true));
    flow.stt.final_text("bye");
    assert_eq!(flow.daemon.status()["state"], json!("idle"));
    flow.daemon
        .dispatch_control_action(ControlAction::Start(idle_generation));
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        let ignored = flow
            .logs
            .lock()
            .unwrap()
            .iter()
            .filter(|line| line.contains("session-toggle start ignored"))
            .count();
        if ignored >= 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        flow.logs
            .lock()
            .unwrap()
            .iter()
            .filter(|line| line.contains("session-toggle start ignored"))
            .count(),
        2
    );
    assert_eq!(flow.daemon.status()["state"], json!("idle"));
}

#[test]
fn close_while_background_start_in_flight_cancels_finish() {
    let flow = make_plugin_flow(
        &[(
            "slow",
            r#"
            local vb = require("sttpipe")
            return {
              on_event = function(event)
                if event.event == "command" and event.data.name == "go" then
                  return { { op = "trigger", command = "session-toggle", args = {} } }
                end
                if event.event == "session_start" then
                  vb.sleep(0.15)
                end
              end,
            }
            "#,
        )],
        |_| {},
    );
    assert_eq!(flow.daemon.command("go", Map::new())["ok"], json!(true));
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if flow.daemon.status()["state"] == json!("recording") {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    flow.capture.emit(8000);
    flow.stt.update("hello");
    let started = Instant::now();
    flow.daemon.close();
    assert!(started.elapsed() < Duration::from_secs(2));
    // Deferred startup events must not be applied after close.
    let payload = flow.daemon.timeline();
    assert!(!payload["events"]
        .as_array()
        .unwrap()
        .iter()
        .any(|event| event["name"] == "segment_final"));
    let reply = flow.daemon.session_toggle();
    assert_eq!(reply["ok"], json!(false));
    assert!(reply["error"].as_str().unwrap_or("").contains("closed"));
}

#[test]
fn stopping_while_startup_pending_processes_final_tokens_before_idle() {
    let flow = make_plugin_flow(
        &[(
            "slow",
            r#"
            local vb = require("sttpipe")
            return {
              on_event = function(event)
                if event.event == "session_start" then
                  vb.sleep(0.15)
                  if event.tag ~= "prose" then
                    return { { op = "trigger", command = "tag", args = { name = "prose" } } }
                  end
                end
              end,
            }
            "#,
        )],
        |_| {},
    );
    let starter = flow.daemon.clone();
    let start_thread = std::thread::spawn(move || starter.session_toggle());
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if flow.daemon.status()["state"] == json!("recording") {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    flow.capture.emit(8000);
    flow.stt.update("hello");
    assert_eq!(flow.daemon.session_toggle()["ok"], json!(true));
    flow.stt.final_text("hello");
    let start_reply = start_thread.join().unwrap();
    assert_eq!(start_reply["ok"], json!(true));
    assert!(flow.dispatcher.drain(Duration::from_secs(5)));
    assert_eq!(flow.daemon.status()["state"], json!("idle"));
    assert_eq!(flow.daemon.status()["tag"], json!("prose"));
    let payload = flow.daemon.timeline();
    let finals: Vec<_> = payload["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["name"] == "segment_final")
        .collect();
    assert_eq!(finals.len(), 1, "{finals:?}");
    assert_eq!(finals[0]["data"]["text"], json!("hello"));
    assert_eq!(finals[0]["data"]["tag"], json!("prose"));
}
