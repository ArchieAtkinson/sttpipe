use super::super::*;
use super::*;

#[test]
fn token_timing_is_reported_in_samples() {
    let h = harness();
    h.engine.start_session().unwrap();
    h.capture.emit_samples(0.0, 500);
    h.stt.update(
        "Hello world",
        "there",
        vec![stt_token("Hello", 0, 10), stt_token("world", 10, 20)],
    );
    let events = h.sink.events();
    let tokens = events
        .iter()
        .find_map(|event| match event {
            EngineEvent::Tokens {
                committed,
                tentative,
                timings,
                final_text,
                final_timings,
            } => Some((committed, tentative, timings, final_text, final_timings)),
            _ => None,
        })
        .expect("tokens event");
    assert_eq!(tokens.0, "Hello world");
    assert_eq!(tokens.1, "there");
    assert_eq!(
        tokens.2.as_slice(),
        &[
            ("Hello ".to_string(), 0, 160),
            ("world".to_string(), 160, 320),
        ]
    );
    assert_eq!(tokens.3, &None);
    assert!(tokens.4.is_empty());
}

#[test]
fn runtime_capture_failure_emits_error_and_idle() {
    let h = harness();
    h.engine.start_session().unwrap();
    h.capture.emit_samples(0.0, 1280);
    h.capture.error("no mic");
    assert_eq!(h.engine.session_state(), SessionState::Idle);
    assert!(!h.capture.is_running());
    let events = h.sink.events();
    assert!(events.contains(&EngineEvent::Error {
        message: "no mic".to_string(),
        source: ErrorSource::Capture,
    }));
    assert!(matches!(
        events.last(),
        Some(EngineEvent::SessionState {
            state: SessionState::Idle,
            ..
        })
    ));
}

#[test]
fn runtime_worker_failure_emits_error_and_idle() {
    let h = harness();
    h.engine.start_session().unwrap();
    h.capture.emit_samples(0.0, 1280);
    h.stt.error("worker died");
    assert_eq!(h.engine.session_state(), SessionState::Idle);
    assert!(!h.capture.is_running());
    let events = h.sink.events();
    assert!(events.contains(&EngineEvent::Error {
        message: "worker died".to_string(),
        source: ErrorSource::Stt,
    }));
    assert!(matches!(
        events.last(),
        Some(EngineEvent::SessionState {
            state: SessionState::Idle,
            ..
        })
    ));
}

#[test]
fn stale_stream_updates_and_finals_from_previous_stream_are_ignored() {
    let h = harness_with(|_, stt| stt.final_on_end("first"));
    h.engine.start_session().unwrap();
    h.capture.emit_samples(0.0, 1280);
    h.stt.update("first ", "", vec![]);
    h.engine.stop_session();
    assert_eq!(h.engine.session_state(), SessionState::Idle);

    h.engine.start_session().unwrap();
    assert!(h
        .stt
        .calls()
        .iter()
        .any(|call| call.starts_with("begin:1:")));
    h.capture.emit_samples(0.0, 1280);
    let before = h.sink.events().len();
    h.stt.update_stream(0, "stale ", "", vec![]);
    h.stt.final_stream(0, "stale", vec![]);
    assert_eq!(h.sink.events().len(), before);
    assert_eq!(h.engine.session_state(), SessionState::Recording);

    h.stt.update_stream(1, "fresh", "", vec![]);
    let events = h.sink.events();
    assert!(events.iter().skip(before).any(|event| matches!(
        event,
        EngineEvent::Tokens { committed, .. } if committed == "fresh"
    )));
    h.engine.stop_session();
    h.stt.final_stream(1, "fresh.", vec![]);
    assert_eq!(h.engine.session_state(), SessionState::Idle);
}

#[test]
fn worker_error_restart_recreates_worker_and_clears_stt_error() {
    let capture = FakeCapture::new();
    let first = FakeStt::new();
    let created: Arc<Mutex<Vec<FakeStt>>> = Arc::new(Mutex::new(Vec::new()));
    let created_factory = created.clone();
    let factory: Box<dyn Fn() -> Box<dyn SttBackend> + Send> = Box::new(move || {
        let fresh = FakeStt::new();
        created_factory.lock().unwrap().push(fresh.clone());
        Box::new(fresh)
    });
    let sink = RecordingSink::new();
    let log: LogFn = Arc::new(|_| {});
    let engine = CoreEngine::new(
        EngineConfig {
            stream: serde_json::json!({}),
            feed_ms: 0,
        },
        Box::new(capture.clone()),
        Box::new(first.clone()),
        factory,
        sink,
        log,
    );
    engine.start_session().unwrap();
    capture.emit_samples(0.0, 1280);
    first.error("worker died");
    assert_eq!(engine.session_state(), SessionState::Idle);
    assert!(created.lock().unwrap().is_empty());

    engine.start_session().unwrap();
    let created_fakes = created.lock().unwrap().clone();
    assert_eq!(created_fakes.len(), 1);
    assert!(first.calls().iter().any(|call| call == "close"));
    assert!(created_fakes[0]
        .calls()
        .iter()
        .any(|call| call.starts_with("begin:1:")));

    engine.ensure_stt().unwrap();
    assert_eq!(created.lock().unwrap().len(), 1);
    engine.close();
}

#[test]
fn stale_final_while_ending_is_ignored() {
    let h = harness();
    h.engine.start_session().unwrap();
    h.capture.emit_samples(0.0, 1280);
    h.engine.stop_session();
    h.stt.final_stream(99, "stale", vec![]);
    assert_eq!(h.engine.session_state(), SessionState::Recording);
    assert!(!h.sink.events().iter().any(|event| matches!(
        event,
        EngineEvent::Tokens { committed, .. } if committed == "stale"
    )));
    h.stt.final_stream(0, "real", vec![]);
    assert_eq!(h.engine.session_state(), SessionState::Idle);
    assert!(h.sink.events().iter().any(|event| matches!(
        event,
        EngineEvent::Tokens { committed, .. } if committed == "real"
    )));
}

#[test]
fn final_and_timeout_race_only_settles_once() {
    let h = harness();
    h.engine.start_session().unwrap();
    h.capture.emit_samples(0.0, 1280);
    h.engine.stop_session();
    h.stt.final_stream(0, "done", vec![]);
    assert_eq!(h.engine.session_state(), SessionState::Idle);
    let after_final = h.sink.events().len();
    h.engine.handle_stop_timeout(0);
    assert_eq!(h.sink.events().len(), after_final);
    assert_eq!(h.engine.session_state(), SessionState::Idle);

    let timed_out = harness();
    timed_out.engine.start_session().unwrap();
    timed_out.capture.emit_samples(0.0, 1280);
    timed_out.engine.stop_session();
    timed_out.engine.handle_stop_timeout(0);
    assert_eq!(timed_out.engine.session_state(), SessionState::Recording);
    timed_out.stt.finalizing(0);
    timed_out.engine.handle_stop_timeout(0);
    assert_eq!(timed_out.engine.session_state(), SessionState::Idle);
    assert!(timed_out.sink.events().iter().any(|event| matches!(
        event,
        EngineEvent::Error { message, source: ErrorSource::Stt }
            if message.contains("timed out")
    )));
    let after_timeout = timed_out.sink.events().len();
    timed_out.stt.final_stream(0, "late", vec![]);
    assert_eq!(timed_out.sink.events().len(), after_timeout);
    assert!(!timed_out.sink.events().iter().any(|event| matches!(
        event,
        EngineEvent::Tokens { committed, .. } if committed == "late"
    )));
    assert_eq!(timed_out.engine.session_state(), SessionState::Idle);
}
