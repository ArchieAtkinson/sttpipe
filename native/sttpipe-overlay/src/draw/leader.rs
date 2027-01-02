use crate::draw::shapes::draw_panel_frame;
use crate::draw::text::{draw_text_clipped, OverlayFonts};
use crate::layout::ROW_HEIGHT;
use crate::leader::{
    key_column_width, LeaderLayout, LeaderSection, KEY_LABEL_GAP, PALETTE_PADDING, PALETTE_RADIUS,
    SUBMENU_MARKER,
};
use crate::metrics::{text_baseline, LABEL_FONT_PX, MUTED_TEXT_COLOR, TEXT_COLOR};
use tiny_skia::Pixmap;

pub fn render_leader(
    pixmap: &mut Pixmap,
    fonts: &OverlayFonts,
    sections: &[LeaderSection],
    layout: &LeaderLayout,
    scale: f32,
) {
    let width = layout.surface_size.0 as f32;
    let height = layout.surface_size.1 as f32;
    draw_panel_frame(pixmap, 0.0, 0.0, width, height, PALETTE_RADIUS, scale);
    let clip = (1.0, 1.0, (width - 2.0).max(0.0), (height - 2.0).max(0.0));
    let key_width = key_column_width(sections);
    let label_x = if key_width > 0.0 {
        PALETTE_PADDING + key_width + KEY_LABEL_GAP
    } else {
        PALETTE_PADDING
    };
    let mut y = PALETTE_PADDING;
    for section in sections {
        let center_y = y + ROW_HEIGHT as f32 / 2.0;
        let baseline = text_baseline(&fonts.ui, LABEL_FONT_PX, center_y);
        draw_text_clipped(
            pixmap,
            &fonts.ui,
            &section.title,
            PALETTE_PADDING,
            baseline,
            LABEL_FONT_PX,
            MUTED_TEXT_COLOR,
            1.0,
            scale,
            Some(clip),
        );
        y += ROW_HEIGHT as f32;
        for row in &section.rows {
            let center_y = y + ROW_HEIGHT as f32 / 2.0;
            let baseline = text_baseline(&fonts.ui, LABEL_FONT_PX, center_y);
            let color = if row.submenu {
                MUTED_TEXT_COLOR
            } else {
                TEXT_COLOR
            };
            draw_text_clipped(
                pixmap,
                &fonts.ui,
                &row.key,
                PALETTE_PADDING,
                baseline,
                LABEL_FONT_PX,
                color,
                1.0,
                scale,
                Some(clip),
            );
            let label = if row.submenu {
                format!("{}{}", row.label, SUBMENU_MARKER)
            } else {
                row.label.clone()
            };
            draw_text_clipped(
                pixmap,
                &fonts.ui,
                &label,
                label_x,
                baseline,
                LABEL_FONT_PX,
                color,
                1.0,
                scale,
                Some(clip),
            );
            y += ROW_HEIGHT as f32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::leader::{layout_leader, LeaderRow, LeaderSection};
    use crate::metrics::SIDE_PADDING;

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
        render_leader(&mut pixmap, &fonts, &sections, &layout, 1.0);

        let background = pixel(&pixmap, width / 2, height - 5);
        assert!(
            background[3] > 200 && background[0] < 60,
            "panel background should be opaque and dark: {background:?}"
        );

        let row_center_y = SIDE_PADDING
            + crate::layout::ROW_HEIGHT as f32
            + crate::layout::ROW_HEIGHT as f32 / 2.0;
        let band_y0 = (row_center_y - crate::layout::ROW_HEIGHT as f32 / 2.0 + 2.0) as u32;
        let band_y1 = (row_center_y + crate::layout::ROW_HEIGHT as f32 / 2.0 - 2.0) as u32;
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
