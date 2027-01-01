use super::super::*;
use super::*;
use crate::capture::AudioFrame;

#[test]
fn session_start_stop_lifecycle_finalizes_stt_and_emits_final_tokens() {
    let h = harness_with(|_, stt| stt.final_on_end("hello world"));
    assert_eq!(h.engine.session_state(), SessionState::Idle);
    h.engine.start_session().unwrap();
    assert_eq!(h.engine.session_state(), SessionState::Recording);
    assert!(h.capture.is_running());
    assert_eq!(h.capture.starts(), 1);
    assert!(h.stt.calls()[0].starts_with("begin:0:"));
    h.capture.emit_samples(0.0, 8000);
    h.stt.update("hello ", "", vec![]);
    h.engine.stop_session();
    assert_eq!(h.engine.session_state(), SessionState::Idle);
    assert!(!h.capture.is_running());
    assert!(h.stt.calls().iter().any(|call| call == "end:0"));
    let events = h.sink.events();
    assert!(events.contains(&EngineEvent::SessionState {
        state: SessionState::Recording,
        reason: None,
    }));
    assert!(matches!(
        events.last(),
        Some(EngineEvent::SessionState {
            state: SessionState::Idle,
            ..
        })
    ));
    assert!(events.iter().any(|event| matches!(
        event,
        EngineEvent::Tokens { committed, .. } if committed == "hello world"
    )));
}

#[test]
fn level_frames_are_reported_while_recording_and_zero_while_idle() {
    let h = harness_with(|_, stt| stt.final_on_end("x"));
    h.engine.start_session().unwrap();
    h.capture.emit_samples(0.1, 1280);
    h.capture.emit_samples(0.0, 1280);
    h.engine.stop_session();
    assert_eq!(h.engine.session_state(), SessionState::Idle);
    let events = h.sink.events();
    let levels: Vec<(f32, i64)> = events
        .iter()
        .filter_map(|event| match event {
            EngineEvent::Level { level, at_sample } => Some((*level, *at_sample)),
            _ => None,
        })
        .collect();
    assert!(levels[0].0 > 0.3, "loud level was {}", levels[0].0);
    assert_eq!(levels[0].1, 1280);
    assert_eq!(levels[1].0, 0.0);
    let last = levels.last().unwrap();
    assert_eq!(last.0, 0.0);
    assert_eq!(last.1, 2560);
}

#[test]
fn sample_clock_is_monotonic() {
    let h = harness();
    h.engine.start_session().unwrap();
    let mut previous = h.engine.sample();
    for _ in 0..4 {
        h.capture.emit_samples(0.0, 1280);
        let current = h.engine.sample();
        assert!(current >= previous);
        previous = current;
    }
    assert_eq!(previous, 4 * 1280);
    // An overlapping or out-of-order frame never moves the clock backward.
    h.capture.emit_frame(AudioFrame::new(500, vec![0u8; 400]));
    assert_eq!(h.engine.sample(), 4 * 1280);
}

#[test]
fn capture_start_failure_emits_error_and_idle() {
    let h = harness_with(|capture, _| capture.fail_start("no mic"));
    let error = h.engine.start_session().unwrap_err();
    assert_eq!(error.source, ErrorSource::Capture);
    assert_eq!(error.message, "no mic");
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
fn worker_start_failure_emits_error_and_idle() {
    let h = harness_with(|_, stt| stt.fail_start("no worker"));
    let error = h.engine.start_session().unwrap_err();
    assert_eq!(error.source, ErrorSource::Stt);
    assert_eq!(error.message, "no worker");
    assert_eq!(h.engine.session_state(), SessionState::Idle);
    assert!(!h.capture.is_running());
    let events = h.sink.events();
    assert!(events.contains(&EngineEvent::Error {
        message: "no worker".to_string(),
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
fn closed_engine_rejects_ensure_stt_and_start_session_without_respawning() {
    let capture = FakeCapture::new();
    let stt = FakeStt::new();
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
        Box::new(capture),
        Box::new(stt.clone()),
        factory,
        sink,
        log,
    );
    engine.ensure_stt().unwrap();
    stt.error("worker died");
    engine.close();
    let calls_after_close = stt.calls().len();

    let error = engine.ensure_stt().unwrap_err();
    assert_eq!(error, CLOSED_ERROR);
    let error = engine.start_session().unwrap_err();
    assert_eq!(error.message, CLOSED_ERROR);
    assert_eq!(error.source, ErrorSource::Stt);
    assert!(created.lock().unwrap().is_empty());
    assert_eq!(stt.calls().len(), calls_after_close);
}

#[test]
fn stop_session_times_out_and_returns_to_idle_when_final_never_arrives() {
    let h = harness();
    h.engine.start_session().unwrap();
    h.capture.emit_samples(0.0, 1280);
    h.stt.update("partial ", "", vec![]);
    let before_stop = h.sink.events().len();
    h.engine.stop_session();
    assert_eq!(h.engine.session_state(), SessionState::Recording);
    h.engine.handle_stop_timeout(0);
    assert_eq!(h.engine.session_state(), SessionState::Recording);
    h.stt.finalizing(0);
    h.engine.handle_stop_timeout(0);
    assert_eq!(h.engine.session_state(), SessionState::Idle);
    let events = h.sink.events();
    let terminal = &events[before_stop..];
    assert!(terminal.iter().any(|event| matches!(
        event,
        EngineEvent::Error { message, source: ErrorSource::Stt }
            if message.contains("timed out")
    )));
    assert!(terminal.iter().any(|event| matches!(
        event,
        EngineEvent::Tokens { committed, .. } if committed == "partial "
    )));
    assert!(matches!(
        terminal.last(),
        Some(EngineEvent::SessionState {
            state: SessionState::Idle,
            ..
        })
    ));

    h.engine.start_session().unwrap();
    assert_eq!(h.engine.session_state(), SessionState::Recording);
    h.engine.close();
}

#[test]
fn stop_before_first_token_ignores_start_until_final_arrives() {
    let h = harness();
    h.engine.start_session().unwrap();
    h.engine.stop_session();
    assert_eq!(h.engine.session_state(), SessionState::Recording);
    let calls = h.stt.calls().len();
    h.engine.start_session().unwrap();
    assert_eq!(h.engine.session_state(), SessionState::Recording);
    assert_eq!(h.stt.calls().len(), calls);
    assert_eq!(h.capture.starts(), 1);
    h.engine.handle_stop_timeout(0);
    assert_eq!(h.engine.session_state(), SessionState::Recording);
    h.stt.finalizing(0);
    h.stt.final_stream(0, "early", vec![]);
    assert_eq!(h.engine.session_state(), SessionState::Idle);
    assert!(h.sink.events().iter().any(|event| matches!(
        event,
        EngineEvent::Tokens { committed, .. } if committed == "early"
    )));
}

#[test]
fn stale_timeout_after_new_session_is_ignored() {
    let h = harness();
    h.engine.start_session().unwrap();
    h.engine.stop_session();
    h.stt.finalizing(0);
    h.engine.handle_stop_timeout(0);
    assert_eq!(h.engine.session_state(), SessionState::Idle);
    h.engine.start_session().unwrap();
    assert_eq!(h.engine.session_state(), SessionState::Recording);
    let before = h.sink.events().len();
    h.engine.handle_stop_timeout(0);
    assert_eq!(h.engine.session_state(), SessionState::Recording);
    assert_eq!(h.sink.events().len(), before);
}

#[test]
fn stop_session_flushes_buffered_audio_when_feed_ms_is_positive() {
    let h = harness_with_feed(160, |_, stt| stt.final_on_end("x"));
    h.engine.start_session().unwrap();
    h.capture.emit_samples(0.0, 1280);
    assert_eq!(h.stt.samples(0), 0);
    h.engine.stop_session();
    assert_eq!(h.stt.samples(0), 1280);
    assert!(h.stt.calls().iter().any(|call| call == "feed:0"));
    assert!(h.stt.calls().iter().any(|call| call == "end:0"));
    assert_eq!(h.engine.session_state(), SessionState::Idle);
}

#[test]
fn cancel_session_stops_immediately_and_allows_restart() {
    let h = harness();
    h.engine.start_session().unwrap();
    h.capture.emit_samples(0.0, 1280);
    h.engine.cancel_session();
    assert_eq!(h.engine.session_state(), SessionState::Idle);
    assert!(!h.capture.is_running());
    assert!(h.stt.calls().iter().any(|call| call == "cancel:0"));
    let before = h.sink.events().len();
    h.stt.final_stream(0, "late", vec![]);
    assert_eq!(h.sink.events().len(), before);
    h.engine.start_session().unwrap();
    assert_eq!(h.engine.session_state(), SessionState::Recording);
    assert!(h.capture.is_running());
    assert!(h
        .stt
        .calls()
        .iter()
        .any(|call| call.starts_with("begin:1:")));
}

#[test]
fn concurrent_start_session_starts_capture_once() {
    let h = harness();
    let first = {
        let engine = h.engine.clone();
        std::thread::spawn(move || engine.start_session())
    };
    let second = {
        let engine = h.engine.clone();
        std::thread::spawn(move || engine.start_session())
    };
    first.join().unwrap().unwrap();
    second.join().unwrap().unwrap();
    assert_eq!(h.engine.session_state(), SessionState::Recording);
    assert_eq!(h.capture.starts(), 1);
    let recording_events = h
        .sink
        .events()
        .iter()
        .filter(|event| {
            matches!(
                event,
                EngineEvent::SessionState {
                    state: SessionState::Recording,
                    ..
                }
            )
        })
        .count();
    assert_eq!(recording_events, 1);
    let begin_calls = h
        .stt
        .calls()
        .iter()
        .filter(|call| call.starts_with("begin:"))
        .count();
    assert_eq!(begin_calls, 1);
}
