use fontdue::{Font, FontSettings};
use tiny_skia::Pixmap;

use crate::editor::{draw_char, fill_rect, EditorArea, MONO_FONT_BYTES};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Keybind {
    pub chord: &'static str,
    pub label: &'static str,
}

/// The standard sttpipe keybinds shown in the demo GIFs.
pub const KEYBINDS: [Keybind; 6] = [
    Keybind {
        chord: "Mod+1",
        label: "prose",
    },
    Keybind {
        chord: "Mod+2",
        label: "comment",
    },
    Keybind {
        chord: "Mod+3",
        label: "thought",
    },
    Keybind {
        chord: "Mod+A",
        label: "start/stop",
    },
    Keybind {
        chord: "Mod+Return",
        label: "paragraph",
    },
    Keybind {
        chord: "Mod+M",
        label: "marker",
    },
];

pub fn is_standard_keybind(chord: &str) -> bool {
    KEYBINDS.iter().any(|keybind| keybind.chord == chord)
}

const STRIP_BACKGROUND: [u8; 3] = [17, 19, 25];
const STRIP_BORDER: [u8; 3] = [43, 48, 59];
const KEY_BACKGROUND: [u8; 3] = [43, 48, 59];
const KEY_BORDER: [u8; 3] = [74, 82, 98];
const KEY_TEXT: [u8; 3] = [225, 230, 238];
const LABEL_TEXT: [u8; 3] = [174, 182, 196];
const ACTIVE_KEY: [u8; 3] = [126, 211, 160];
const ACTIVE_BORDER: [u8; 3] = [190, 245, 216];
const ACTIVE_TEXT: [u8; 3] = [18, 26, 22];

const FONT_PX: f32 = 13.0;

pub struct KeybindStrip {
    font: Font,
    cell_width: f32,
}

impl KeybindStrip {
    pub fn load() -> Result<Self, String> {
        let font = Font::from_bytes(MONO_FONT_BYTES, FontSettings::default())
            .map_err(|error| format!("failed to load embedded demo font: {error}"))?;
        let cell_width = font.metrics('M', FONT_PX).advance_width.ceil().max(1.0);
        Ok(Self { font, cell_width })
    }

    pub fn draw(&self, pixmap: &mut Pixmap, area: EditorArea, active: Option<&str>) {
        fill_rect(
            pixmap,
            area.x,
            area.y,
            area.width,
            area.height,
            STRIP_BACKGROUND,
        );
        fill_rect(pixmap, area.x, area.y, area.width, 1.0, STRIP_BORDER);

        let key_height = FONT_PX + 10.0;
        let key_padding = 6.0;
        let label_gap = 6.0;
        let item_gap = 10.0;
        let widths: Vec<(f32, f32)> = KEYBINDS
            .iter()
            .map(|keybind| {
                let chord_width =
                    keybind.chord.chars().count() as f32 * self.cell_width + key_padding * 2.0;
                let label_width = keybind.label.chars().count() as f32 * self.cell_width;
                (chord_width, label_width)
            })
            .collect();
        let total: f32 = widths
            .iter()
            .map(|(chord, label)| chord + label_gap + label)
            .sum::<f32>()
            + item_gap * (KEYBINDS.len().saturating_sub(1) as f32);
        let mut x = area.x + ((area.width - total) / 2.0).max(8.0);
        let key_top = area.y + (area.height - key_height) / 2.0;
        let baseline = key_top + 5.0 + FONT_PX;

        for (index, keybind) in KEYBINDS.iter().enumerate() {
            let (chord_width, label_width) = widths[index];
            let highlighted = active == Some(keybind.chord);
            let (background, border, text) = if highlighted {
                (ACTIVE_KEY, ACTIVE_BORDER, ACTIVE_TEXT)
            } else {
                (KEY_BACKGROUND, KEY_BORDER, KEY_TEXT)
            };

            fill_rect(pixmap, x, key_top, chord_width, key_height, border);
            fill_rect(
                pixmap,
                x + 1.0,
                key_top + 1.0,
                chord_width - 2.0,
                key_height - 2.0,
                background,
            );
            self.draw_text(pixmap, keybind.chord, x + key_padding, baseline, text);
            self.draw_text(
                pixmap,
                keybind.label,
                x + chord_width + label_gap,
                baseline,
                if highlighted { ACTIVE_KEY } else { LABEL_TEXT },
            );
            x += chord_width + label_gap + label_width + item_gap;
        }
    }

    fn draw_text(&self, pixmap: &mut Pixmap, text: &str, x: f32, baseline: f32, color: [u8; 3]) {
        for (index, character) in text.chars().enumerate() {
            draw_char(
                pixmap,
                &self.font,
                character,
                x + index as f32 * self.cell_width,
                baseline,
                color,
            );
        }
    }
}
