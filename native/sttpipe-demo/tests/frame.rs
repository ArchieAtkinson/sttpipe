use sttpipe_demo::frame::FrameRenderer;
use sttpipe_demo::scenario::Timeline;
use tiny_skia::Pixmap;

const WIDTH: usize = 640;
const HEIGHT: usize = 360;

fn renderer(events: &str) -> FrameRenderer {
    let json = format!(
        r##"{{
            "width": {WIDTH},
            "height": {HEIGHT},
            "fps": 10,
            "duration_ms": 1200,
            "editor": {{"filename": "notes.md", "text": "# Notes\n\n"}},
            "events": {events}
        }}"##
    );
    let timeline = Timeline::from_json(&json).unwrap();
    FrameRenderer::new(timeline).unwrap()
}

fn pixel(pixmap: &Pixmap, x: usize, y: usize) -> [u8; 4] {
    let index = (y * WIDTH + x) * 4;
    let data = pixmap.data();
    [
        data[index],
        data[index + 1],
        data[index + 2],
        data[index + 3],
    ]
}

fn changed_pixels(a: &Pixmap, b: &Pixmap, top: usize, bottom: usize) -> usize {
    let mut changed = 0;
    for y in top..bottom {
        for x in 0..WIDTH {
            if pixel(a, x, y) != pixel(b, x, y) {
                changed += 1;
            }
        }
    }
    changed
}

#[test]
fn recording_expands_the_real_overlay_and_stopping_collapses_it() {
    let renderer = renderer(
        r##"[
            {"at_ms": 0, "kind": "tag", "tag": "prose"},
            {"at_ms": 150, "kind": "state", "state": "recording"},
            {"at_ms": 700, "kind": "state", "state": "idle"}
        ]"##,
    );

    let idle = renderer.render(0).unwrap();
    let recording = renderer.render(400).unwrap();
    let stopped = renderer.render(1100).unwrap();

    assert!(
        changed_pixels(&idle, &recording, 0, 70) > 500,
        "the recording pill should occupy visibly more pixels than the idle dot"
    );
    assert!(changed_pixels(&recording, &stopped, 0, 70) > 500);
    assert_eq!(
        idle.data(),
        stopped.data(),
        "the overlay returns to its idle appearance after collapsing"
    );
}

#[test]
fn the_overlay_expands_gradually_after_recording_starts() {
    let renderer = renderer(
        r##"[
            {"at_ms": 0, "kind": "tag", "tag": "prose"},
            {"at_ms": 150, "kind": "state", "state": "recording"}
        ]"##,
    );

    let idle = renderer.render(100).unwrap();
    let early = renderer.render(155).unwrap();
    let settled = renderer.render(450).unwrap();

    let early_change = changed_pixels(&idle, &early, 0, 70);
    let settled_change = changed_pixels(&idle, &settled, 0, 70);
    assert!(early_change > 0, "the overlay should begin expanding");
    assert_ne!(
        early.data(),
        settled.data(),
        "the overlay must not snap open on the first frame"
    );
    assert!(
        early_change * 2 < settled_change,
        "5 ms into the expansion the pill should still be much smaller than settled"
    );
}

#[test]
fn the_speaking_light_changes_during_speech() {
    let renderer = renderer(
        r##"[
            {"at_ms": 0, "kind": "tag", "tag": "prose"},
            {"at_ms": 0, "kind": "state", "state": "recording"},
            {"at_ms": 300, "kind": "speaking", "on": true}
        ]"##,
    );

    let silent = renderer.render(280).unwrap();
    let speaking = renderer.render(320).unwrap();

    assert!(
        changed_pixels(&silent, &speaking, 0, 70) > 20,
        "the speaking light should change color when speech starts"
    );
}

#[test]
fn draft_text_is_visible_in_the_overlay_before_it_is_accepted() {
    let plain = renderer(
        r##"[
            {"at_ms": 0, "kind": "tag", "tag": "prose"},
            {"at_ms": 0, "kind": "state", "state": "recording"}
        ]"##,
    );
    let drafting = renderer(
        r##"[
            {"at_ms": 0, "kind": "tag", "tag": "prose"},
            {"at_ms": 0, "kind": "state", "state": "recording"},
            {"at_ms": 100, "kind": "draft_type", "over_ms": 400, "zone": "preview", "text": "hello"}
        ]"##,
    );

    let without_draft = plain.render(450).unwrap();
    let with_draft = drafting.render(450).unwrap();
    assert!(
        changed_pixels(&without_draft, &with_draft, 0, 250) > 500,
        "the draft card and its text should be drawn in the overlay"
    );
    assert_eq!(
        changed_pixels(&without_draft, &with_draft, 250, HEIGHT),
        0,
        "draft text must not be typed into the editor"
    );
}

#[test]
fn a_growing_draft_card_animates_to_fit_multiple_lines() {
    let long =
        "The draft card keeps growing as more words arrive so every line stays visible. ".repeat(4);
    let events = format!(
        r##"[
            {{"at_ms": 0, "kind": "state", "state": "recording"}},
            {{"at_ms": 50, "kind": "draft_type", "over_ms": 500, "zone": "preview", "text": "{long}"}}
        ]"##
    );
    let renderer = renderer(&events);

    let early = renderer.render(100).unwrap();
    let grown = renderer.render(900).unwrap();

    assert!(
        changed_pixels(&early, &grown, 110, 280) > 300,
        "the card should extend below the one-line height once the draft wraps"
    );
}

#[test]
fn frames_are_deterministic_and_a_tag_change_repaints_the_panel() {
    let renderer = renderer(
        r##"[
            {"at_ms": 0, "kind": "state", "state": "recording"},
            {"at_ms": 0, "kind": "tag", "tag": "prose"},
            {"at_ms": 500, "kind": "tag", "tag": "thought"}
        ]"##,
    );

    let first = renderer.render(300).unwrap();
    let again = renderer.render(300).unwrap();
    let thought = renderer.render(700).unwrap();

    assert_eq!(first.data(), again.data());
    assert!(
        changed_pixels(&first, &thought, 0, 70) > 50,
        "the active tag should be visible in the panel"
    );
}

#[test]
fn typing_repaints_the_editor_without_touching_the_overlay() {
    let renderer = renderer(
        r##"[
            {"at_ms": 0, "kind": "state", "state": "recording"},
            {"at_ms": 0, "kind": "tag", "tag": "prose"},
            {"at_ms": 400, "kind": "type", "over_ms": 400, "text": "hello"}
        ]"##,
    );

    let before = renderer.render(300).unwrap();
    let after = renderer.render(900).unwrap();

    assert_eq!(
        changed_pixels(&before, &after, 0, 70),
        0,
        "typing must not change the overlay"
    );
    assert!(
        changed_pixels(&before, &after, 72, HEIGHT) > 50,
        "the editor should show the typed text"
    );
}
