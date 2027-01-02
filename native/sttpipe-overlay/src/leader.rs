use crate::layout::{DraftPlacement, Rect, DRAFT_GAP, OVERLAY_TOP_MARGIN};
use fontdue::Font;

/// Row font size: a step up from the overlay's label size so the palette reads
/// as the primary surface.
pub(crate) const PALETTE_FONT_PX: f32 = 15.0;
/// Padding inside the panel: the same on all four sides, so the content sits
/// evenly within the frame.
pub(crate) const PALETTE_PADDING: f32 = 5.0;
/// Gap between the key column and its label.
pub(crate) const KEY_LABEL_GAP: f32 = 8.0;
/// Row height, sized for [`PALETTE_FONT_PX`].
pub(crate) const PALETTE_ROW_HEIGHT: u32 = 22;
/// Section headers are shorter than rows: they label a group without taking a
/// full row of the panel.
pub(crate) const PALETTE_HEADER_HEIGHT: u32 = 17;
/// Space between a section header and its first row.
pub(crate) const SECTION_GAP: f32 = 2.0;
pub(crate) const PALETTE_RADIUS: f32 = 12.0;
pub(crate) const SUBMENU_MARKER: &str = " ▸";

/// Cubic ease-out, matching the overlay's reveal animation.
pub(crate) fn ease_out(open: f32) -> f32 {
    1.0 - (1.0 - open.clamp(0.0, 1.0)).powi(3)
}

/// Interpolates between two rects. Used to grow the panel out of the overlay
/// pill: `from` is the pill's rect, `to` is the full palette.
pub(crate) fn lerp_rect(from: Rect, to: Rect, open: f32) -> Rect {
    let t = ease_out(open);
    let lerp = |a: i32, b: i32| (a as f32 + (b - a) as f32 * t).round() as i32;
    Rect {
        x: lerp(from.x, to.x),
        y: lerp(from.y, to.y),
        width: lerp(from.width, to.width).max(1),
        height: lerp(from.height, to.height).max(1),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaderRow {
    pub key: String,
    pub label: String,
    pub submenu: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaderSection {
    pub title: String,
    pub rows: Vec<LeaderRow>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeaderOrigin {
    /// The overlay pill itself: the rect the panel grows out of.
    pub pill: Rect,
    /// Everything the overlay is occupying next to the pill, including its
    /// draft card when one is showing. The palette opens clear of this.
    pub occupied: Rect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeaderLayout {
    pub surface_size: (u32, u32),
    pub surface_pos: (i32, i32),
    /// Which side of the pill the palette opened on, chosen like the draft
    /// card's placement.
    pub placement: DraftPlacement,
    /// Rect the panel grows out of, in surface-local coordinates: a pill-sized
    /// strip at the surface edge facing the pill, so it grows away from it.
    pub collapsed: Rect,
}

/// Conservative text advance estimate used for layout sizing, since the
/// layout is computed without font access. Wider than the real Inter advance
/// for every character class so glyphs are not clipped at the panel edge.
fn char_advance_em(ch: char) -> f32 {
    match ch {
        ' ' => 0.35,
        'm' | 'w' | 'M' | 'W' => 1.1,
        ch if ch.is_ascii_lowercase() => 0.8,
        ch if ch.is_ascii_uppercase() || ch.is_ascii_digit() => 0.9,
        _ => 1.0,
    }
}

pub(crate) fn estimated_text_width(text: &str, px: f32) -> f32 {
    text.chars().map(char_advance_em).sum::<f32>() * px
}

pub(crate) fn key_column_width(sections: &[LeaderSection]) -> f32 {
    sections
        .iter()
        .flat_map(|section| section.rows.iter())
        .map(|row| estimated_text_width(&row.key, PALETTE_FONT_PX))
        .fold(0.0_f32, f32::max)
}

pub(crate) fn row_label_text(row: &LeaderRow) -> String {
    if row.submenu {
        format!("{}{}", row.label, SUBMENU_MARKER)
    } else {
        row.label.clone()
    }
}

/// Widest row as the font-free layout estimates it. Deliberately generous, so
/// the panel never clips real glyphs; [`measured_content_width`] is the exact
/// version for callers that have the font.
fn estimated_content_width(sections: &[LeaderSection]) -> f32 {
    let key_width = key_column_width(sections);
    let mut width: f32 = 0.0;
    for section in sections {
        width = width.max(estimated_text_width(&section.title, PALETTE_FONT_PX));
        for row in &section.rows {
            let row_width = if key_width > 0.0 {
                key_width
                    + KEY_LABEL_GAP
                    + estimated_text_width(&row_label_text(row), PALETTE_FONT_PX)
            } else {
                estimated_text_width(&row_label_text(row), PALETTE_FONT_PX)
            };
            width = width.max(row_width);
        }
    }
    width
}

/// Widest row measured in real glyph metrics: what the panel actually needs.
pub(crate) fn measured_content_width(font: &Font, sections: &[LeaderSection]) -> f32 {
    let measure = |text: &str| crate::metrics::text_width(font, text, PALETTE_FONT_PX);
    let key_width = sections
        .iter()
        .flat_map(|section| section.rows.iter())
        .map(|row| measure(&row.key))
        .fold(0.0_f32, f32::max);
    let mut width: f32 = 0.0;
    for section in sections {
        width = width.max(measure(&section.title));
        for row in &section.rows {
            let row_width = if key_width > 0.0 {
                key_width + KEY_LABEL_GAP + measure(&row_label_text(row))
            } else {
                measure(&row_label_text(row))
            };
            width = width.max(row_width);
        }
    }
    width
}

/// Places the palette top-centre, with no pill to grow out of.
pub fn layout_leader(sections: &[LeaderSection], output_size: (i32, i32)) -> LeaderLayout {
    layout_leader_impl(sections, output_size, None, None)
}

/// Like [`layout_leader`], but sizes the panel from real glyph metrics so it
/// hugs the content instead of the conservative estimate the pure layout works
/// from.
pub fn layout_leader_for(
    font: &Font,
    sections: &[LeaderSection],
    output_size: (i32, i32),
    origin: Option<LeaderOrigin>,
) -> LeaderLayout {
    layout_leader_impl(
        sections,
        output_size,
        origin,
        Some(measured_content_width(font, sections)),
    )
}

/// Places the palette and records the rect the panel grows out of.
///
/// Given an origin, the palette opens on whichever side of the overlay has room
/// for it — the same choice the draft card makes — sitting one gap clear of
/// everything the overlay occupies (the pill and its draft card), centred on the
/// pill. `collapsed` is then a pill-sized strip at the surface edge facing the
/// pill, so the panel grows away from it. Without an origin the palette sits
/// top-centre and opens downwards.
fn layout_leader_impl(
    sections: &[LeaderSection],
    output_size: (i32, i32),
    origin: Option<LeaderOrigin>,
    content_width: Option<f32>,
) -> LeaderLayout {
    let row_height = PALETTE_ROW_HEIGHT as f32;
    let header_height = PALETTE_HEADER_HEIGHT as f32;
    let mut content_height: f32 = 0.0;
    for section in sections {
        content_height += header_height + SECTION_GAP + section.rows.len() as f32 * row_height;
    }
    let content_width = content_width.unwrap_or_else(|| estimated_content_width(sections));
    let desired_width = (content_width + PALETTE_PADDING * 2.0).ceil() as i32;
    let desired_height = (content_height + PALETTE_PADDING * 2.0).ceil() as i32;
    let min_height = PALETTE_HEADER_HEIGHT as i32;
    let output_width = output_size.0.max(1);
    let output_height = output_size.1.max(1);
    let surface_width = desired_width.max(1).min(output_width);
    let surface_height = desired_height.max(min_height).min(output_height);
    let max_x = (output_width - surface_width).max(0);
    let max_y = (output_height - surface_height).max(0);
    let gap = DRAFT_GAP.ceil() as i32;

    let Some(origin) = origin else {
        return LeaderLayout {
            surface_size: (surface_width as u32, surface_height as u32),
            surface_pos: (
                ((output_width - surface_width) / 2).max(0),
                (OVERLAY_TOP_MARGIN as i32).clamp(0, max_y),
            ),
            placement: DraftPlacement::Below,
            collapsed: Rect {
                x: 0,
                y: 0,
                width: surface_width,
                height: PALETTE_HEADER_HEIGHT as i32,
            },
        };
    };

    // Open on the side with room for the whole palette, mirroring how the draft
    // card picks its side.
    let below_space = output_height - (origin.occupied.y + origin.occupied.height);
    let above_space = origin.occupied.y;
    let placement = if below_space >= surface_height + gap {
        DraftPlacement::Below
    } else if above_space >= surface_height + gap || above_space > below_space {
        DraftPlacement::Above
    } else {
        DraftPlacement::Below
    };
    let desired_y = match placement {
        DraftPlacement::Below => origin.occupied.y + origin.occupied.height + gap,
        DraftPlacement::Above => origin.occupied.y - gap - surface_height,
    };
    let surface_x = (origin.pill.x + origin.pill.width / 2 - surface_width / 2).clamp(0, max_x);
    let surface_y = desired_y.clamp(0, max_y);
    let collapsed_x =
        (origin.pill.x - surface_x).clamp(0, (surface_width - origin.pill.width).max(0));
    let collapsed_y = match placement {
        DraftPlacement::Below => 0,
        DraftPlacement::Above => (surface_height - origin.pill.height).max(0),
    };
    LeaderLayout {
        surface_size: (surface_width as u32, surface_height as u32),
        surface_pos: (surface_x, surface_y),
        placement,
        collapsed: Rect {
            x: collapsed_x,
            y: collapsed_y,
            width: origin.pill.width.max(1),
            height: origin.pill.height.max(1),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(key: &str, label: &str, submenu: bool) -> LeaderRow {
        LeaderRow {
            key: key.to_string(),
            label: label.to_string(),
            submenu,
        }
    }

    fn section(title: &str, rows: Vec<LeaderRow>) -> LeaderSection {
        LeaderSection {
            title: title.to_string(),
            rows,
        }
    }

    fn assert_within_output(layout: &LeaderLayout, output: (i32, i32)) {
        assert!(layout.surface_size.0 > 0 && layout.surface_size.1 > 0);
        assert!(layout.surface_size.0 <= output.0 as u32);
        assert!(layout.surface_size.1 <= output.1 as u32);
        assert!(layout.surface_pos.0 >= 0 && layout.surface_pos.1 >= 0);
        assert!(layout.surface_pos.0 + layout.surface_size.0 as i32 <= output.0);
        assert!(layout.surface_pos.1 + layout.surface_size.1 as i32 <= output.1);
    }

    #[test]
    fn layout_leader_sizes_to_content_and_is_top_centred() {
        let output = (1280, 800);
        let one = layout_leader(&[section("Nav", vec![row("f", "file", false)])], output);
        let two = layout_leader(
            &[section(
                "Nav",
                vec![row("f", "file", false), row("g", "git", true)],
            )],
            output,
        );
        assert!(
            two.surface_size.1 > one.surface_size.1,
            "height should grow with rows: {one:?} {two:?}"
        );
        assert_within_output(&one, output);
        assert_within_output(&two, output);
        assert_eq!(
            one.surface_pos.1, OVERLAY_TOP_MARGIN as i32,
            "palette should sit at the top margin"
        );
        assert_eq!(
            one.surface_pos.0,
            (output.0 - one.surface_size.0 as i32) / 2,
            "palette should be horizontally centred"
        );
        assert_eq!(
            two.surface_pos.0,
            (output.0 - two.surface_size.0 as i32) / 2,
            "palette should stay centred as content changes"
        );

        let short = layout_leader(&[section("A", vec![row("a", "x", false)])], output);
        let long = layout_leader(
            &[section("A", vec![row("a", "a much longer label", false)])],
            output,
        );
        assert!(
            long.surface_size.0 > short.surface_size.0,
            "width should grow with label length: {short:?} {long:?}"
        );
        assert_eq!(
            long.surface_pos.0,
            (output.0 - long.surface_size.0 as i32) / 2,
            "wider palette should still be centred"
        );
    }

    #[test]
    fn layout_leader_clamps_a_tall_palette_to_the_output() {
        let rows: Vec<LeaderRow> = (0..200)
            .map(|index| LeaderRow {
                key: format!("k{index}"),
                label: format!("label {index}"),
                submenu: false,
            })
            .collect();
        let output = (400, 300);
        let layout = layout_leader(&[section("Many", rows)], output);
        assert_within_output(&layout, output);
        assert_eq!(layout.surface_size.1, output.1 as u32);

        let wide = layout_leader(
            &[section("Wide", vec![row("w", &"wide ".repeat(200), false)])],
            output,
        );
        assert_within_output(&wide, output);
        assert_eq!(wide.surface_size.0, output.0 as u32);
    }

    #[test]
    fn layout_leader_handles_no_sections() {
        let output = (1280, 800);
        let layout = layout_leader(&[], output);
        assert_within_output(&layout, output);
        assert_eq!(layout.surface_pos.1, OVERLAY_TOP_MARGIN as i32);
        assert_eq!(
            layout.surface_pos.0,
            (output.0 - layout.surface_size.0 as i32) / 2
        );
    }

    #[test]
    fn width_estimate_is_never_narrower_than_real_font_width() {
        let fonts = crate::draw::OverlayFonts::load().unwrap();
        let samples = [
            "file",
            "git",
            "a much longer label",
            "WWWWWWWWWW",
            "THE QUICK BROWN FOX",
            "Leader Keys 123",
            "key: value",
            "▸",
            "file ▸",
            "mwmwmw",
            "iIl1.,:;",
            "UPPER lower 09",
        ];
        for text in samples {
            let estimated = estimated_text_width(text, PALETTE_FONT_PX);
            let real = crate::metrics::text_width(&fonts.ui, text, PALETTE_FONT_PX);
            assert!(
                estimated >= real,
                "estimate {estimated} narrower than real {real} for {text:?}"
            );
        }
        let wide_key = "W";
        let estimated_key = estimated_text_width(wide_key, PALETTE_FONT_PX);
        let real_key = crate::metrics::text_width(&fonts.ui, wide_key, PALETTE_FONT_PX);
        assert!(
            estimated_key >= real_key,
            "wide key estimate {estimated_key} narrower than real {real_key}"
        );
    }
}
