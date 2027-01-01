use sttpipe_demo::scenario::Timeline;

fn timeline(events: &str) -> Timeline {
    timeline_for(events, 1000)
}

fn timeline_for(events: &str, duration_ms: u64) -> Timeline {
    let json = format!(
        r##"{{
            "width": 640,
            "height": 360,
            "fps": 10,
            "duration_ms": {duration_ms},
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
    let timeline = timeline(r##"[{"at_ms": 0, "kind": "type", "over_ms": 300, "text": "é—x"}]"##);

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
fn standard_keys_are_reported_while_they_are_highlighted() {
    let timeline = timeline(
        r##"[
            {"at_ms": 100, "kind": "tag", "tag": "prose", "key": "Mod+1"},
            {"at_ms": 200, "kind": "state", "state": "recording", "key": "Mod+A"}
        ]"##,
    );

    assert_eq!(timeline.state_at(99).pressed_key, None);
    assert_eq!(timeline.state_at(100).pressed_key.as_deref(), Some("Mod+1"));
    assert_eq!(timeline.state_at(199).pressed_key.as_deref(), Some("Mod+1"));
    assert_eq!(timeline.state_at(200).pressed_key.as_deref(), Some("Mod+A"));
    assert_eq!(timeline.state_at(649).pressed_key.as_deref(), Some("Mod+A"));
    assert_eq!(timeline.state_at(650).pressed_key, None);
}

#[test]
fn draft_text_stays_in_the_overlay_until_it_is_accepted() {
    let timeline = timeline_for(
        r##"[
            {"at_ms": 0, "kind": "tag", "tag": "prose"},
            {"at_ms": 100, "kind": "state", "state": "recording", "key": "Mod+A"},
            {"at_ms": 200, "kind": "draft_type", "over_ms": 400, "zone": "preview", "text": "hello"},
            {"at_ms": 700, "kind": "draft_commit", "suffix": "\n\n", "key": "Mod+Return"},
            {"at_ms": 800, "kind": "draft_type", "over_ms": 200, "zone": "tentative", "text": "world"},
            {"at_ms": 1100, "kind": "draft_accept", "key": "Mod+A"},
            {"at_ms": 1100, "kind": "state", "state": "idle", "key": "Mod+A"}
        ]"##,
        1300,
    );

    assert!(timeline.uses_draft());

    let recording = timeline.state_at(100);
    assert!(recording.recording);
    assert!(recording.draft.is_empty());
    assert_eq!(recording.text, "# Notes\n\n");

    let preview = timeline.state_at(400);
    assert_eq!(preview.draft.preview, "he");
    assert_eq!(preview.text, "# Notes\n\n");

    let committed = timeline.state_at(750);
    assert_eq!(committed.draft.text, "hello\n\n");
    assert!(committed.draft.preview.is_empty());

    let tentative = timeline.state_at(900);
    assert_eq!(tentative.draft.text, "hello\n\n");
    assert_eq!(tentative.draft.tentative, "wo");
    assert!(tentative.recording);
    assert_eq!(tentative.text, "# Notes\n\n");

    let accepted = timeline.state_at(1100);
    assert!(!accepted.recording);
    assert!(accepted.draft.is_empty());
    assert_eq!(accepted.text, "# Notes\n\nhello\n\nworld");
}

#[test]
fn speaking_events_mark_speech_and_pauses() {
    let timeline = timeline(
        r##"[
            {"at_ms": 0, "kind": "state", "state": "recording"},
            {"at_ms": 100, "kind": "speaking", "on": true},
            {"at_ms": 500, "kind": "speaking", "on": false},
            {"at_ms": 700, "kind": "speaking", "on": true}
        ]"##,
    );

    assert!(!timeline.state_at(0).speaking);
    assert!(timeline.state_at(100).speaking);
    assert!(timeline.state_at(499).speaking);
    assert!(!timeline.state_at(500).speaking);
    assert!(!timeline.state_at(699).speaking);
    assert!(timeline.state_at(700).speaking);
}

#[test]
fn draft_runs_get_a_boundary_space_when_written_out() {
    let timeline = timeline_for(
        r##"[
            {"at_ms": 0, "kind": "state", "state": "recording"},
            {"at_ms": 0, "kind": "draft_type", "over_ms": 100, "zone": "preview", "text": "hello"},
            {"at_ms": 100, "kind": "draft_type", "over_ms": 100, "zone": "tentative", "text": "world"},
            {"at_ms": 200, "kind": "draft_commit", "suffix": "", "key": "Mod+Return"},
            {"at_ms": 300, "kind": "draft_accept", "key": "Mod+A"},
            {"at_ms": 300, "kind": "state", "state": "idle", "key": "Mod+A"}
        ]"##,
        1000,
    );

    assert_eq!(timeline.state_at(200).draft.text, "hello world");
    assert_eq!(timeline.state_at(300).text, "# Notes\n\nhello world");
}

#[test]
fn rejects_unknown_keybinds_and_draft_edits_during_typing() {
    let error = Timeline::from_json(
        r##"{"width": 640, "height": 360, "fps": 10, "duration_ms": 1000,
            "editor": {"filename": "notes.md", "text": ""},
            "events": [{"at_ms": 0, "kind": "tag", "tag": "prose", "key": "Mod+Z"}]}"##,
    )
    .unwrap_err();
    assert!(error.contains("Mod+Z"), "{error}");

    let error = Timeline::from_json(
        r##"{"width": 640, "height": 360, "fps": 10, "duration_ms": 1000,
            "editor": {"filename": "notes.md", "text": ""},
            "events": [
                {"at_ms": 0, "kind": "draft_type", "over_ms": 500, "zone": "preview", "text": "x"},
                {"at_ms": 100, "kind": "draft_commit", "suffix": ""}
            ]}"##,
    )
    .unwrap_err();
    assert!(error.contains("overlap"), "{error}");
}

#[test]
fn canvas_dimensions_can_be_overridden_before_rendering() {
    let resized = timeline("[]")
        .with_dimensions(Some(800), Some(450))
        .unwrap();
    assert_eq!(resized.scenario().width, 800);
    assert_eq!(resized.scenario().height, 450);

    let error = timeline("[]").with_dimensions(Some(0), None).unwrap_err();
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
    assert!(
        error.contains("pause") || error.contains("unknown"),
        "{error}"
    );

    let error = Timeline::from_json(
        r##"{"width": 640, "height": 360, "fps": 10, "duration_ms": 1000,
            "editor": {"filename": "notes.md", "text": ""}, "events": [], "extra": true}"##,
    )
    .unwrap_err();
    assert!(error.contains("extra"), "{error}");
}
