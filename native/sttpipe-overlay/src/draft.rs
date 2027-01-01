use crate::metrics::{text_width, MUTED_TEXT_COLOR, TEXT_COLOR};
use crate::model::DraftView;
use fontdue::Font;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub const CURSOR_BLINK_PERIOD_MS: u64 = 530;
pub const CURSOR_WIDTH: f32 = 2.0;
pub const CURSOR_HEIGHT: f32 = DRAFT_FONT_PX;
pub const CURSOR_RADIUS: f32 = CURSOR_WIDTH / 2.0;

fn cursor_epoch() -> Instant {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

fn cursor_elapsed_ms(now: Instant) -> u64 {
    now.saturating_duration_since(cursor_epoch())
        .as_millis()
        .min(u64::MAX as u128) as u64
}

pub fn cursor_on_phase(ms: u64) -> bool {
    (ms / CURSOR_BLINK_PERIOD_MS).is_multiple_of(2)
}

pub fn cursor_visible(now: Instant) -> bool {
    cursor_on_phase(cursor_elapsed_ms(now))
}

pub fn next_cursor_flip(now: Instant) -> Instant {
    let elapsed = cursor_elapsed_ms(now);
    let remainder = elapsed % CURSOR_BLINK_PERIOD_MS;
    let delta = CURSOR_BLINK_PERIOD_MS - remainder;
    now + Duration::from_millis(delta)
}

pub(crate) const DRAFT_FONT_PX: f32 = 15.0;
pub(crate) const DRAFT_LINE_HEIGHT: f32 = 22.0;
pub(crate) const DRAFT_PADDING_TOP: f32 = 9.0;
pub(crate) const DRAFT_PADDING_BOTTOM: f32 = 10.0;
pub(crate) const DRAFT_MAX_LINES: usize = 5;
pub(crate) const DRAFT_PREVIEW_COLOR: (u8, u8, u8) = (196, 202, 214);
pub(crate) const DRAFT_TENTATIVE_COLOR: (u8, u8, u8) = MUTED_TEXT_COLOR;

#[derive(Debug, Clone, PartialEq)]
pub struct DraftSpan {
    pub text: String,
    pub color: (u8, u8, u8),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct DraftLine {
    pub spans: Vec<DraftSpan>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DraftLayout {
    pub lines: Vec<DraftLine>,
    pub clipped: bool,
}

pub struct DraftRender<'a> {
    pub layout: &'a DraftLayout,
    pub open: f32,
    pub height: f32,
    pub text_alpha: f32,
    pub cursor_visible: bool,
}

#[derive(Default)]
pub struct DraftGate {
    cleared_while_recording: bool,
    had_content: bool,
}

impl DraftGate {
    pub fn update(&mut self, recording: bool, has_content: bool) -> bool {
        if !recording {
            self.cleared_while_recording = false;
            self.had_content = has_content;
            return has_content;
        }
        if has_content {
            self.cleared_while_recording = false;
            self.had_content = true;
            return true;
        }
        if self.had_content {
            self.cleared_while_recording = true;
        }
        self.had_content = false;
        !self.cleared_while_recording
    }
}

enum DraftAtom {
    Space,
    Newline,
    Word { text: String, color: (u8, u8, u8) },
}

pub(crate) fn draft_runs(draft: &DraftView) -> Vec<(String, (u8, u8, u8))> {
    let parts = [
        (draft.text.as_str(), TEXT_COLOR),
        (draft.preview.as_str(), DRAFT_PREVIEW_COLOR),
        (draft.tentative.as_str(), DRAFT_TENTATIVE_COLOR),
    ];
    let mut runs: Vec<(String, (u8, u8, u8))> = Vec::new();
    let mut last_char: Option<char> = None;
    for (text, color) in parts {
        if text.is_empty() {
            continue;
        }
        if let (Some(previous), Some(next)) = (last_char, text.chars().next()) {
            if !previous.is_whitespace() && !next.is_whitespace() {
                runs.push((" ".to_string(), color));
            }
        }
        runs.push((text.to_string(), color));
        last_char = text.chars().last();
    }
    runs
}

fn draft_atoms(runs: &[(String, (u8, u8, u8))]) -> Vec<DraftAtom> {
    let mut atoms = Vec::new();
    let mut pending_space = false;
    for (text, color) in runs {
        let mut word = String::new();
        for ch in text.chars() {
            if ch == '\n' {
                if !word.is_empty() {
                    atoms.push(DraftAtom::Word {
                        text: std::mem::take(&mut word),
                        color: *color,
                    });
                }
                atoms.push(DraftAtom::Newline);
                pending_space = false;
            } else if ch.is_whitespace() {
                if !word.is_empty() {
                    atoms.push(DraftAtom::Word {
                        text: std::mem::take(&mut word),
                        color: *color,
                    });
                }
                if !matches!(atoms.last(), None | Some(DraftAtom::Newline)) {
                    pending_space = true;
                }
            } else {
                if pending_space {
                    atoms.push(DraftAtom::Space);
                    pending_space = false;
                }
                word.push(ch);
            }
        }
        if !word.is_empty() {
            atoms.push(DraftAtom::Word {
                text: word,
                color: *color,
            });
        }
    }
    while matches!(
        atoms.first(),
        Some(DraftAtom::Space) | Some(DraftAtom::Newline)
    ) {
        atoms.remove(0);
    }
    while matches!(
        atoms.last(),
        Some(DraftAtom::Space) | Some(DraftAtom::Newline)
    ) {
        atoms.pop();
    }
    atoms
}

pub(crate) fn push_span(line: &mut DraftLine, text: &str, color: (u8, u8, u8)) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = line.spans.last_mut() {
        if last.color == color {
            last.text.push_str(text);
            return;
        }
    }
    line.spans.push(DraftSpan {
        text: text.to_string(),
        color,
    });
}

pub fn draft_layout(font: &Font, draft: &DraftView, max_width: f32) -> DraftLayout {
    let runs = draft_runs(draft);
    let atoms = draft_atoms(&runs);
    let space_width = text_width(font, " ", DRAFT_FONT_PX);
    let mut lines: Vec<DraftLine> = Vec::new();
    let mut line = DraftLine { spans: Vec::new() };
    let mut line_width = 0.0_f32;
    let mut pending_space = false;

    for atom in atoms {
        match atom {
            DraftAtom::Newline => {
                lines.push(std::mem::take(&mut line));
                line_width = 0.0;
                pending_space = false;
            }
            DraftAtom::Space => {
                if !line.spans.is_empty() {
                    pending_space = true;
                }
            }
            DraftAtom::Word { text, color } => {
                let word_width = text_width(font, &text, DRAFT_FONT_PX);
                let gap = if pending_space && !line.spans.is_empty() {
                    space_width
                } else {
                    0.0
                };
                if word_width <= max_width {
                    if !line.spans.is_empty() && line_width + gap + word_width > max_width {
                        lines.push(std::mem::take(&mut line));
                        line_width = 0.0;
                        pending_space = false;
                    }
                    if pending_space && !line.spans.is_empty() {
                        push_span(&mut line, " ", color);
                        line_width += space_width;
                    }
                    push_span(&mut line, &text, color);
                    line_width += word_width;
                    pending_space = false;
                } else {
                    if pending_space && !line.spans.is_empty() {
                        if line_width + space_width <= max_width {
                            push_span(&mut line, " ", color);
                            line_width += space_width;
                        } else {
                            lines.push(std::mem::take(&mut line));
                            line_width = 0.0;
                        }
                    }
                    for ch in text.chars() {
                        let mut glyph = [0_u8; 4];
                        let glyph = ch.encode_utf8(&mut glyph);
                        let advance = text_width(font, glyph, DRAFT_FONT_PX);
                        if !line.spans.is_empty() && line_width + advance > max_width {
                            lines.push(std::mem::take(&mut line));
                            line_width = 0.0;
                        }
                        push_span(&mut line, glyph, color);
                        line_width += advance;
                    }
                    pending_space = false;
                }
            }
        }
    }
    if !line.spans.is_empty() {
        lines.push(line);
    }

    let clipped = lines.len() > DRAFT_MAX_LINES;
    if clipped {
        lines = lines.split_off(lines.len() - DRAFT_MAX_LINES);
    }
    DraftLayout { lines, clipped }
}

pub fn draft_box_height(line_count: usize) -> f32 {
    DRAFT_PADDING_TOP + line_count as f32 * DRAFT_LINE_HEIGHT + DRAFT_PADDING_BOTTOM
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draw::text::FONT_REGULAR_BYTES;
    use crate::layout::DRAFT_MAX_WIDTH;
    use crate::metrics::SIDE_PADDING;
    use fontdue::FontSettings;
    use std::time::{Duration, Instant};

    fn draft_view(text: &str, preview: &str, tentative: &str) -> DraftView {
        DraftView {
            text: text.to_string(),
            preview: preview.to_string(),
            tentative: tentative.to_string(),
        }
    }

    fn line_text(line: &DraftLine) -> String {
        line.spans.iter().map(|span| span.text.as_str()).collect()
    }

    #[test]
    fn draft_gate_opens_on_recording_and_closes_only_after_content_is_cleared() {
        let mut gate = DraftGate::default();
        assert!(gate.update(true, false), "REC opens the empty card");
        assert!(gate.update(true, false), "empty recording keeps it open");
        assert!(gate.update(true, true), "content keeps it open");
        assert!(!gate.update(true, false), "clearing closes it");
        assert!(
            !gate.update(true, false),
            "it stays closed while recording empty"
        );
        assert!(gate.update(true, true), "new content reopens it");
        assert!(gate.update(false, true), "an idle draft stays visible");
        assert!(!gate.update(false, false), "idle empty clears the latch");
        assert!(gate.update(true, false), "a new REC opens it again");
    }

    #[test]
    fn draft_layout_flows_preview_and_tentative_inline() {
        let font = Font::from_bytes(FONT_REGULAR_BYTES, FontSettings::default()).unwrap();
        let layout = draft_layout(
            &font,
            &draft_view("Hello ", "world", " again"),
            DRAFT_MAX_WIDTH as f32 - SIDE_PADDING * 2.0,
        );
        assert_eq!(layout.lines.len(), 1);
        let line = &layout.lines[0];
        assert_eq!(line_text(line), "Hello world again");
        let colors: Vec<_> = line.spans.iter().map(|span| span.color).collect();
        assert!(colors.contains(&TEXT_COLOR));
        assert!(colors.contains(&DRAFT_PREVIEW_COLOR));
        assert!(colors.contains(&DRAFT_TENTATIVE_COLOR));
        assert_eq!(
            colors,
            vec![TEXT_COLOR, DRAFT_PREVIEW_COLOR, DRAFT_TENTATIVE_COLOR]
        );
    }

    #[test]
    fn draft_layout_inserts_one_boundary_space_only_when_missing() {
        let font = Font::from_bytes(FONT_REGULAR_BYTES, FontSettings::default()).unwrap();
        let joined = draft_layout(&font, &draft_view("hello", "world", ""), 2000.0);
        assert_eq!(line_text(&joined.lines[0]), "hello world");
        let spaced = draft_layout(&font, &draft_view("hello ", " world", ""), 2000.0);
        assert_eq!(line_text(&spaced.lines[0]), "hello world");
    }

    #[test]
    fn draft_layout_preserves_interior_blank_lines_and_trims_ends() {
        let font = Font::from_bytes(FONT_REGULAR_BYTES, FontSettings::default()).unwrap();
        let layout = draft_layout(&font, &draft_view("One\n\nTwo\n", "", ""), 2000.0);
        let lines: Vec<_> = layout.lines.iter().map(line_text).collect();
        assert_eq!(lines, vec!["One", "", "Two"]);
    }

    #[test]
    fn draft_layout_keeps_last_five_lines_and_marks_clipping() {
        let font = Font::from_bytes(FONT_REGULAR_BYTES, FontSettings::default()).unwrap();
        let layout = draft_layout(
            &font,
            &draft_view("one\ntwo\nthree\nfour\nfive\nsix\nseven\neight", "", ""),
            2000.0,
        );
        let lines: Vec<_> = layout.lines.iter().map(line_text).collect();
        assert_eq!(lines, vec!["four", "five", "six", "seven", "eight"]);
        assert!(layout.clipped);
        let unclipped = draft_layout(&font, &draft_view("one\ntwo", "", ""), 2000.0);
        assert!(!unclipped.clipped);
    }

    #[test]
    fn draft_layout_keeps_space_before_a_split_long_word() {
        let font = Font::from_bytes(FONT_REGULAR_BYTES, FontSettings::default()).unwrap();
        let layout = draft_layout(&font, &draft_view("hi ", "supercalifragilistic", ""), 80.0);
        assert!(layout.lines.len() > 1);
        let combined: String = layout.lines.iter().map(line_text).collect();
        assert_eq!(combined, "hi supercalifragilistic");
    }

    #[test]
    fn cursor_blinks_hard_on_and_off_each_period() {
        assert!(cursor_on_phase(0));
        assert!(cursor_on_phase(CURSOR_BLINK_PERIOD_MS - 1));
        assert!(!cursor_on_phase(CURSOR_BLINK_PERIOD_MS));
        assert!(!cursor_on_phase(CURSOR_BLINK_PERIOD_MS * 2 - 1));
        assert!(cursor_on_phase(CURSOR_BLINK_PERIOD_MS * 2));
    }

    #[test]
    fn next_cursor_flip_lands_on_the_next_boundary_and_skips_the_current_one() {
        // Anchor the cursor clock before capturing `now` so `now` is on its origin.
        let _ = cursor_visible(Instant::now());
        let now = Instant::now();
        let first = next_cursor_flip(now);
        assert!(first > now, "flip must be strictly after now");
        assert!(
            first.saturating_duration_since(now) <= Duration::from_millis(CURSOR_BLINK_PERIOD_MS),
            "flip must be at most one period away"
        );
        assert_ne!(cursor_visible(first), cursor_visible(now));
        assert_eq!(
            cursor_visible(first + Duration::from_millis(CURSOR_BLINK_PERIOD_MS - 1)),
            cursor_visible(first)
        );
        let second = next_cursor_flip(first);
        assert_eq!(
            second,
            first + Duration::from_millis(CURSOR_BLINK_PERIOD_MS)
        );
    }

    #[test]
    fn draft_layout_splits_long_words_without_losing_color() {
        let font = Font::from_bytes(FONT_REGULAR_BYTES, FontSettings::default()).unwrap();
        let layout = draft_layout(&font, &draft_view("", "", "supercalifragilistic"), 40.0);
        assert!(layout.lines.len() > 1);
        let combined: String = layout.lines.iter().map(line_text).collect();
        assert_eq!(combined, "supercalifragilistic");
        for line in &layout.lines {
            for span in &line.spans {
                assert_eq!(span.color, DRAFT_TENTATIVE_COLOR);
            }
        }
    }
}
