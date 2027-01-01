use sttpipe_demo::editor::EditorArea;
use sttpipe_demo::keybinds::{KeybindStrip, KEYBINDS};
use tiny_skia::{Color, Pixmap};

#[test]
fn the_strip_uses_the_standard_keybinds() {
    let chords: Vec<&str> = KEYBINDS.iter().map(|keybind| keybind.chord).collect();
    assert_eq!(
        chords,
        vec!["Mod+1", "Mod+2", "Mod+3", "Mod+A", "Mod+Return", "Mod+M"]
    );
}

#[test]
fn the_active_chord_is_highlighted_and_unknown_chords_are_ignored() {
    let strip = KeybindStrip::load().unwrap();
    let area = EditorArea {
        x: 0.0,
        y: 0.0,
        width: 960.0,
        height: 54.0,
    };

    let render = |active: Option<&str>| {
        let mut pixmap = Pixmap::new(960, 54).unwrap();
        pixmap.fill(Color::WHITE);
        strip.draw(&mut pixmap, area, active);
        pixmap
    };

    let idle = render(None);
    for keybind in KEYBINDS {
        let active = render(Some(keybind.chord));
        assert_ne!(
            idle.data(),
            active.data(),
            "{} should visibly highlight",
            keybind.chord
        );
    }
    assert_eq!(
        idle.data(),
        render(Some("Mod+Z")).data(),
        "a chord outside the standard set must not highlight anything"
    );
}
