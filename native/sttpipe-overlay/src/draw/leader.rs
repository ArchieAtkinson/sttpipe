use crate::draw::shapes::draw_panel_frame;
use crate::draw::text::{draw_text_clipped, OverlayFonts};
use crate::layout::Rect;
use crate::leader::{
    ease_out, lerp_rect, measured_content_width, row_label_text, LeaderLayout, LeaderSection,
    KEY_LABEL_GAP, PALETTE_FONT_PX, PALETTE_HEADER_HEIGHT, PALETTE_PADDING, PALETTE_RADIUS,
    PALETTE_ROW_HEIGHT, SECTION_GAP,
};
use crate::metrics::{text_baseline, text_width, MUTED_TEXT_COLOR, TEXT_COLOR};
use tiny_skia::Pixmap;

/// Fraction of the opening at which row text starts to appear, so the panel is
/// already visibly growing when the labels fade in.
const TEXT_REVEAL_START: f32 = 0.35;

pub fn render_leader(
    pixmap: &mut Pixmap,
    fonts: &OverlayFonts,
    sections: &[LeaderSection],
    layout: &LeaderLayout,
    scale: f32,
    open: f32,
) {
    let (surface_width, surface_height) = layout.surface_size;
    let full = Rect {
        x: 0,
        y: 0,
        width: surface_width as i32,
        height: surface_height as i32,
    };
    // Grow the panel from the overlay pill (or the panel's own first row when
    // no pill is known) out to the whole surface. The text below stays at its
    // final position and is clipped to the panel, so only the panel moves.
    let panel = lerp_rect(layout.collapsed, full, open);
    draw_panel_frame(
        pixmap,
        panel.x as f32,
        panel.y as f32,
        panel.width as f32,
        panel.height as f32,
        PALETTE_RADIUS,
        scale,
    );
    let clip = (
        (panel.x + 1) as f32,
        (panel.y + 1) as f32,
        (panel.width - 2).max(0) as f32,
        (panel.height - 2).max(0) as f32,
    );
    let reveal = ((ease_out(open) - TEXT_REVEAL_START) / (1.0 - TEXT_REVEAL_START)).clamp(0.0, 1.0);
    // Measure the content with real glyph metrics — the same measurement the
    // layout sizes the panel with — and centre it inside, never closer than
    // `PALETTE_PADDING` to an edge.
    let measure = |text: &str| text_width(&fonts.ui, text, PALETTE_FONT_PX);
    let key_width = sections
        .iter()
        .flat_map(|section| section.rows.iter())
        .map(|row| measure(&row.key))
        .fold(0.0_f32, f32::max);
    let block_width = measured_content_width(&fonts.ui, sections);
    let inset = ((surface_width as f32 - block_width) / 2.0).max(PALETTE_PADDING);
    let label_x = if key_width > 0.0 {
        inset + key_width + KEY_LABEL_GAP
    } else {
        inset
    };
    let row_height = PALETTE_ROW_HEIGHT as f32;
    let header_height = PALETTE_HEADER_HEIGHT as f32;
    let mut y = PALETTE_PADDING;
    for section in sections {
        let center_y = y + header_height / 2.0;
        let baseline = text_baseline(&fonts.ui, PALETTE_FONT_PX, center_y);
        draw_text_clipped(
            pixmap,
            &fonts.ui,
            &section.title,
            inset,
            baseline,
            PALETTE_FONT_PX,
            MUTED_TEXT_COLOR,
            reveal,
            scale,
            Some(clip),
        );
        y += header_height + SECTION_GAP;
        for row in &section.rows {
            let center_y = y + row_height / 2.0;
            let baseline = text_baseline(&fonts.ui, PALETTE_FONT_PX, center_y);
            let color = if row.submenu {
                MUTED_TEXT_COLOR
            } else {
                TEXT_COLOR
            };
            draw_text_clipped(
                pixmap,
                &fonts.ui,
                &row.key,
                inset,
                baseline,
                PALETTE_FONT_PX,
                color,
                reveal,
                scale,
                Some(clip),
            );
            let label = row_label_text(row);
            draw_text_clipped(
                pixmap,
                &fonts.ui,
                &label,
                label_x,
                baseline,
                PALETTE_FONT_PX,
                color,
                reveal,
                scale,
                Some(clip),
            );
            y += row_height;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::leader::{
        layout_leader, LeaderRow, LeaderSection, PALETTE_HEADER_HEIGHT, PALETTE_PADDING,
        PALETTE_ROW_HEIGHT, SECTION_GAP,
    };

    fn pixel(pixmap: &Pixmap, x: u32, y: u32) -> [u8; 4] {
        let index = ((y * pixmap.width() + x) * 4) as usize;
        let data = pixmap.data();
        [
            data[index],
            data[index + 1],
            data[index + 2],
            data[index + 3],
        ]
    }

    #[test]
    fn render_leader_draws_the_panel_and_row_text() {
        let fonts = OverlayFonts::load().unwrap();
        let sections = vec![LeaderSection {
            title: "Nav".to_string(),
            rows: vec![LeaderRow {
                key: "f".to_string(),
                label: "file".to_string(),
                submenu: false,
            }],
        }];
        let layout = layout_leader(&sections, (1280, 800));
        let (width, height) = layout.surface_size;
        let mut pixmap = Pixmap::new(width, height).unwrap();
        render_leader(&mut pixmap, &fonts, &sections, &layout, 1.0, 1.0);

        let background = pixel(&pixmap, width / 2, height - 5);
        assert!(
            background[3] > 200 && background[0] < 60,
            "panel background should be opaque and dark: {background:?}"
        );

        let row_height = PALETTE_ROW_HEIGHT as f32;
        let row_center_y =
            PALETTE_PADDING + PALETTE_HEADER_HEIGHT as f32 + SECTION_GAP + row_height / 2.0;
        let band_y0 = (row_center_y - row_height / 2.0 + 2.0) as u32;
        let band_y1 = (row_center_y + row_height / 2.0 - 2.0) as u32;
        let bg_sum: u32 = background[..3].iter().map(|c| *c as u32).sum();
        let mut found_text = false;
        for y in band_y0..band_y1.min(height) {
            for x in 0..width {
                let p = pixel(&pixmap, x, y);
                let sum: u32 = p[..3].iter().map(|c| *c as u32).sum();
                if sum > bg_sum + 100 {
                    found_text = true;
                    break;
                }
            }
            if found_text {
                break;
            }
        }
        assert!(found_text, "row text should be drawn inside the row band");
    }
}
