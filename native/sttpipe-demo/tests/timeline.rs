use sttpipe_demo::scenario::Timeline;

fn timeline(events: &str) -> Timeline {
    let json = format!(
        r##"{{
            "width": 640,
            "height": 360,
            "fps": 10,
            "duration_ms": 1000,
            "editor": {{"filename": "notes.md", "text": "# Notes\n\n"}},
            "events": {events}
        }}"##
    );
    Timeline::from_json(&json).expect("scenario should be valid")
}

#[test]
fn typing_advances_one_character_at_a_time_and_completes_at_the_end() {
    let timeline = timeline(
        r##"[
            {"at_ms": 0, "kind": "state", "state": "recording"},
            {"at_ms": 100, "kind": "type", "over_ms": 400, "text": "abcd"}
        ]"##,
    );

    assert_eq!(timeline.state_at(0).text, "# Notes\n\n");
    assert_eq!(timeline.state_at(100).text, "# Notes\n\n");
    assert_eq!(timeline.state_at(200).text, "# Notes\n\na");
    assert_eq!(timeline.state_at(300).text, "# Notes\n\nab");
    assert_eq!(timeline.state_at(499).text, "# Notes\n\nabc");
    assert_eq!(timeline.state_at(500).text, "# Notes\n\nabcd");
    assert_eq!(timeline.state_at(900).text, "# Notes\n\nabcd");
}

#[test]
fn typing_uses_characters_not_byte_offsets_for_unicode() {
    let timeline = timeline(
        r##"[{"at_ms": 0, "kind": "type", "over_ms": 300, "text": "é—x"}]"##,
    );

    assert_eq!(timeline.state_at(100).text, "# Notes\n\né");
    assert_eq!(timeline.state_at(200).text, "# Notes\n\né—");
    assert_eq!(timeline.state_at(300).text, "# Notes\n\né—x");
}

#[test]
fn state_tag_and_level_follow_the_timeline() {
    let timeline = timeline(
        r##"[
            {"at_ms": 0, "kind": "level", "level": 0.0},
            {"at_ms": 100, "kind": "state", "state": "recording"},
            {"at_ms": 100, "kind": "level", "level": 1.0},
            {"at_ms": 200, "kind": "tag", "tag": "thought"},
            {"at_ms": 400, "kind": "state", "state": "idle"},
            {"at_ms": 400, "kind": "level", "level": 0.4}
        ]"##,
    );

    let before = timeline.state_at(50);
    assert!(!before.recording);
    assert_eq!(before.tag, None);
    assert_eq!(before.level, 0.5);

    let recording = timeline.state_at(150);
    assert!(recording.recording);
    assert_eq!(recording.tag, None);
    assert!((recording.level - 0.9).abs() < 1e-6);

    let thought = timeline.state_at(300);
    assert!(thought.recording);
    assert_eq!(thought.tag.as_deref(), Some("thought"));

    let stopped = timeline.state_at(450);
    assert!(!stopped.recording);
    assert_eq!(stopped.tag.as_deref(), Some("thought"));
    assert!((stopped.level - 0.4).abs() < 1e-6);
}

#[test]
fn frames_cover_the_scenario_duration() {
    let timeline = timeline("[]");
    assert_eq!(timeline.frame_count(), 10);
    assert_eq!(timeline.frame_time_ms(0), 0);
    assert_eq!(timeline.frame_time_ms(9), 900);

    let odd = Timeline::from_json(
        r##"{"width": 640, "height": 360, "fps": 10, "duration_ms": 1010,
            "editor": {"filename": "notes.md", "text": ""}, "events": []}"##,
    )
    .unwrap();
    assert_eq!(odd.frame_count(), 11);
    assert_eq!(odd.frame_time_ms(10), 1000);
}

#[test]
fn canvas_dimensions_can_be_overridden_before_rendering() {
    let resized = timeline("[]")
        .with_dimensions(Some(800), Some(450))
        .unwrap();
    assert_eq!(resized.scenario().width, 800);
    assert_eq!(resized.scenario().height, 450);

    let error = timeline("[]")
        .with_dimensions(Some(0), None)
        .unwrap_err();
    assert!(error.contains("positive"), "{error}");
}

#[test]
fn rejects_events_that_would_make_the_animation_ambiguous() {
    let overlapping = r##"[
        {"at_ms": 100, "kind": "type", "over_ms": 300, "text": "one"},
        {"at_ms": 300, "kind": "type", "over_ms": 300, "text": "two"}
    ]"##;
    let error = Timeline::from_json(&format!(
        r##"{{"width": 640, "height": 360, "fps": 10, "duration_ms": 1000,
            "editor": {{"filename": "notes.md", "text": ""}}, "events": {overlapping}}}"##
    ))
    .unwrap_err();
    assert!(error.contains("overlap"), "{error}");

    let unsorted = r##"[
        {"at_ms": 300, "kind": "tag", "tag": "prose"},
        {"at_ms": 200, "kind": "tag", "tag": "thought"}
    ]"##;
    let error = Timeline::from_json(&format!(
        r##"{{"width": 640, "height": 360, "fps": 10, "duration_ms": 1000,
            "editor": {{"filename": "notes.md", "text": ""}}, "events": {unsorted}}}"##
    ))
    .unwrap_err();
    assert!(error.contains("order"), "{error}");

    let bad_level = r##"[{"at_ms": 0, "kind": "level", "level": 1.5}]"##;
    let error = Timeline::from_json(&format!(
        r##"{{"width": 640, "height": 360, "fps": 10, "duration_ms": 1000,
            "editor": {{"filename": "notes.md", "text": ""}}, "events": {bad_level}}}"##
    ))
    .unwrap_err();
    assert!(error.contains("level"), "{error}");
}

#[test]
fn rejects_fields_the_generator_does_not_understand() {
    let unknown_kind = r#"[{"at_ms": 0, "kind": "pause"}]"#;
    let error = Timeline::from_json(&format!(
        r##"{{"width": 640, "height": 360, "fps": 10, "duration_ms": 1000,
            "editor": {{"filename": "notes.md", "text": ""}}, "events": {unknown_kind}}}"##
    ))
    .unwrap_err();
    assert!(error.contains("pause") || error.contains("unknown"), "{error}");

    let error = Timeline::from_json(
        r##"{"width": 640, "height": 360, "fps": 10, "duration_ms": 1000,
            "editor": {"filename": "notes.md", "text": ""}, "events": [], "extra": true}"##,
    )
    .unwrap_err();
    assert!(error.contains("extra"), "{error}");
}
