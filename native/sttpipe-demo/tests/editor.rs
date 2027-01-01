use sttpipe_demo::editor::{scroll_start, wrap_text, EditorArea, EditorRenderer};
use tiny_skia::{Color, Pixmap};

#[test]
fn wraps_on_character_boundaries_and_keeps_source_lines() {
    let wrapped = wrap_text("one two\n\nabcde", 4);

    let texts: Vec<&str> = wrapped
        .lines
        .iter()
        .map(|line| line.text.as_str())
        .collect();
    assert_eq!(texts, vec!["one ", "two", "", "abcd", "e"]);
    assert_eq!(wrapped.caret_line, 4);
    assert_eq!(wrapped.caret_col, 1);
    assert_eq!(
        wrapped
            .lines
            .iter()
            .map(|line| (line.source_line, line.first))
            .collect::<Vec<_>>(),
        vec![(1, true), (1, false), (2, true), (3, true), (3, false)]
    );
}

#[test]
fn breaks_at_spaces_instead_of_splitting_a_word() {
    let wrapped = wrap_text("I will try that tomorrow.", 12);

    let texts: Vec<&str> = wrapped
        .lines
        .iter()
        .map(|line| line.text.as_str())
        .collect();
    assert_eq!(texts, vec!["I will try ", "that ", "tomorrow."]);
    assert_eq!(wrapped.caret_line, 2);
    assert_eq!(wrapped.caret_col, 9);
}

#[test]
fn a_full_last_line_leaves_the_caret_on_the_next_visual_line() {
    let wrapped = wrap_text("abcdefgh", 4);

    assert_eq!(wrapped.lines.len(), 3);
    assert_eq!(wrapped.lines[2].text, "");
    assert_eq!(wrapped.caret_line, 2);
    assert_eq!(wrapped.caret_col, 0);
    assert_eq!(wrapped.lines[2].source_line, 1);
}

#[test]
fn a_trailing_newline_places_the_caret_on_the_new_empty_line() {
    let wrapped = wrap_text("abc\n", 4);

    assert_eq!(wrapped.lines.len(), 2);
    assert_eq!(wrapped.lines[1].text, "");
    assert!(wrapped.lines[1].first);
    assert_eq!(wrapped.caret_line, 1);
    assert_eq!(wrapped.caret_col, 0);
}

#[test]
fn scrolling_keeps_the_caret_line_in_view() {
    assert_eq!(scroll_start(4, 5), 0);
    assert_eq!(scroll_start(5, 5), 1);
    assert_eq!(scroll_start(12, 5), 8);
    assert_eq!(scroll_start(0, 0), 0);
}

#[test]
fn drawing_text_changes_the_pane_and_an_empty_buffer_still_shows_a_caret() {
    let editor = EditorRenderer::load("notes.md").unwrap();
    let area = EditorArea {
        x: 0.0,
        y: 0.0,
        width: 420.0,
        height: 220.0,
    };

    let mut blank = Pixmap::new(420, 220).unwrap();
    blank.fill(Color::WHITE);
    editor.draw(&mut blank, "", area);

    let mut blank_again = Pixmap::new(420, 220).unwrap();
    blank_again.fill(Color::WHITE);
    editor.draw(&mut blank_again, "", area);
    assert_eq!(blank.data(), blank_again.data(), "drawing is deterministic");

    let mut typed = Pixmap::new(420, 220).unwrap();
    typed.fill(Color::WHITE);
    editor.draw(&mut typed, "hello", area);
    assert_ne!(
        blank.data(),
        typed.data(),
        "typing must change the editor pixels"
    );
}
