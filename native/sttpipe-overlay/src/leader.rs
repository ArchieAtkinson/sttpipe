use crate::layout::{OVERLAY_TOP_MARGIN, ROW_HEIGHT};
use crate::metrics::{LABEL_FONT_PX, SIDE_PADDING};

pub(crate) const PALETTE_PADDING: f32 = SIDE_PADDING;
pub(crate) const KEY_LABEL_GAP: f32 = 14.0;
pub(crate) const PALETTE_RADIUS: f32 = 12.0;
pub(crate) const SUBMENU_MARKER: &str = " ▸";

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
pub struct LeaderLayout {
    pub surface_size: (u32, u32),
    pub surface_pos: (i32, i32),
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
        .map(|row| estimated_text_width(&row.key, LABEL_FONT_PX))
        .fold(0.0_f32, f32::max)
}

pub(crate) fn row_label_text(row: &LeaderRow) -> String {
    if row.submenu {
        format!("{}{}", row.label, SUBMENU_MARKER)
    } else {
        row.label.clone()
    }
}

pub fn layout_leader(sections: &[LeaderSection], output_size: (i32, i32)) -> LeaderLayout {
    let key_width = key_column_width(sections);
    let mut content_width: f32 = 0.0;
    let mut content_height: f32 = 0.0;
    for section in sections {
        content_height += ROW_HEIGHT as f32;
        content_width = content_width.max(estimated_text_width(&section.title, LABEL_FONT_PX));
        for row in &section.rows {
            content_height += ROW_HEIGHT as f32;
            let row_width = if key_width > 0.0 {
                key_width
                    + KEY_LABEL_GAP
                    + estimated_text_width(&row_label_text(row), LABEL_FONT_PX)
            } else {
                estimated_text_width(&row_label_text(row), LABEL_FONT_PX)
            };
            content_width = content_width.max(row_width);
        }
    }
    let desired_width = (content_width + PALETTE_PADDING * 2.0).ceil() as i32;
    let desired_height = (content_height + PALETTE_PADDING * 2.0).ceil() as i32;
    let min_height = ROW_HEIGHT as i32;
    let output_width = output_size.0.max(1);
    let output_height = output_size.1.max(1);
    let surface_width = desired_width.max(1).min(output_width);
    let surface_height = desired_height.max(min_height).min(output_height);
    let surface_x = ((output_width - surface_width) / 2).max(0);
    let surface_y = (OVERLAY_TOP_MARGIN as i32).clamp(0, (output_height - surface_height).max(0));
    LeaderLayout {
        surface_size: (surface_width as u32, surface_height as u32),
        surface_pos: (surface_x, surface_y),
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
            let estimated = estimated_text_width(text, LABEL_FONT_PX);
            let real = crate::metrics::text_width(&fonts.ui, text, LABEL_FONT_PX);
            assert!(
                estimated >= real,
                "estimate {estimated} narrower than real {real} for {text:?}"
            );
        }
        let wide_key = "W";
        let estimated_key = estimated_text_width(wide_key, LABEL_FONT_PX);
        let real_key = crate::metrics::text_width(&fonts.ui, wide_key, LABEL_FONT_PX);
        assert!(
            estimated_key >= real_key,
            "wide key estimate {estimated_key} narrower than real {real_key}"
        );
    }
}
