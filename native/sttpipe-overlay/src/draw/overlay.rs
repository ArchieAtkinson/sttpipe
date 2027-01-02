use crate::draft::{
    DraftRender, CURSOR_HEIGHT, CURSOR_RADIUS, CURSOR_WIDTH, DRAFT_FONT_PX, DRAFT_LINE_HEIGHT,
    DRAFT_PADDING_TOP,
};
use crate::draw::items::{animated_row_offset, draw_dot, draw_inline_row, palette};
use crate::draw::shapes::{draw_panel_frame, draw_shadow, draw_top_fade, fill_rounded};
use crate::draw::text::{draw_text_clipped, OverlayFonts};
use crate::layout::{DraftPlacement, OverlayLayout, DRAFT_MAX_WIDTH, ROW_HEIGHT};
use crate::metrics::{
    inline_row_width, inline_state_slot_center, text_baseline, text_width, DOT_DIAMETER,
    SIDE_PADDING, TEXT_COLOR,
};
use crate::model::PanelModel;
use tiny_skia::{Color, Pixmap};

const PILL_RADIUS: f32 = ROW_HEIGHT as f32 / 2.0;
const CARD_RADIUS: f32 = 16.0;

#[allow(clippy::too_many_arguments)]
pub fn render_overlay(
    pixmap: &mut Pixmap,
    fonts: &OverlayFonts,
    panel: &PanelModel,
    draft: Option<&DraftRender<'_>>,
    layout: &OverlayLayout,
    scale: f32,
    expansion: f32,
    closing: bool,
) {
    let row_width = inline_row_width(&fonts.ui, &panel.items);
    let expansion = expansion.clamp(0.0, 1.0);
    let pill_rect = layout.handle_rect;
    let pill_x = pill_rect.x as f32;
    let pill_y = pill_rect.y as f32;
    let pill_width = pill_rect.width as f32;
    let pill_height = pill_rect.height as f32;
    let pill_radius = (pill_height / 2.0).min(PILL_RADIUS);

    if let (Some(draft), Some(card_rect)) = (draft, layout.card_rect) {
        let open = draft.open.clamp(0.0, 1.0);
        let max_card_width = card_rect.width as f32;
        let max_card_height = card_rect.height as f32;
        let target_width = (DRAFT_MAX_WIDTH as f32).max(row_width).min(max_card_width);
        let start_width = row_width.min(target_width);
        let card_width = start_width + (target_width - start_width) * open;
        let card_height = draft.height.max(0.0).min(max_card_height);
        if open > 0.0 && card_height > 0.0 {
            let card_center_x = card_rect.x as f32 + max_card_width / 2.0;
            let card_x = card_center_x - card_width / 2.0;
            let card_y = match layout.placement {
                DraftPlacement::Above => card_rect.y as f32 + max_card_height - card_height,
                DraftPlacement::Below => card_rect.y as f32,
            };
            let radius = PILL_RADIUS + (CARD_RADIUS - PILL_RADIUS) * open;
            draw_shadow(
                pixmap,
                card_x,
                card_y,
                card_width,
                card_height,
                radius,
                open,
                scale,
            );
            draw_panel_frame(
                pixmap,
                card_x,
                card_y,
                card_width,
                card_height,
                radius,
                scale,
            );
            let clip = (
                card_x + 1.0,
                card_y + 1.0,
                (card_width - 2.0).max(0.0),
                (card_height - 2.0).max(0.0),
            );
            let mut cursor_x = card_x + SIDE_PADDING;
            let mut cursor_line = 0_usize;
            for (index, line) in draft.layout.lines.iter().enumerate() {
                let center_y =
                    card_y + DRAFT_PADDING_TOP + (index as f32 + 0.5) * DRAFT_LINE_HEIGHT;
                let baseline = text_baseline(&fonts.draft, DRAFT_FONT_PX, center_y);
                let mut x = card_x + SIDE_PADDING;
                for span in &line.spans {
                    draw_text_clipped(
                        pixmap,
                        &fonts.draft,
                        &span.text,
                        x,
                        baseline,
                        DRAFT_FONT_PX,
                        span.color,
                        draft.text_alpha,
                        scale,
                        Some(clip),
                    );
                    x += text_width(&fonts.draft, &span.text, DRAFT_FONT_PX);
                }
                cursor_x = x;
                cursor_line = index;
            }
            if draft.cursor_visible && draft.text_alpha > 0.0 {
                let center_y =
                    card_y + DRAFT_PADDING_TOP + (cursor_line as f32 + 0.5) * DRAFT_LINE_HEIGHT;
                let alpha = (255.0 * draft.text_alpha).round() as u8;
                fill_rounded(
                    pixmap,
                    cursor_x,
                    center_y - CURSOR_HEIGHT / 2.0,
                    CURSOR_WIDTH,
                    CURSOR_HEIGHT,
                    CURSOR_RADIUS,
                    Color::from_rgba8(TEXT_COLOR.0, TEXT_COLOR.1, TEXT_COLOR.2, alpha),
                    scale,
                );
            }
            if draft.layout.clipped && card_height > 4.0 {
                draw_top_fade(
                    pixmap,
                    card_x,
                    card_y,
                    card_width,
                    card_height,
                    radius,
                    scale,
                );
            }
        }
    }

    draw_shadow(
        pixmap,
        pill_x,
        pill_y,
        pill_width,
        pill_height,
        pill_radius,
        1.0,
        scale,
    );
    draw_panel_frame(
        pixmap,
        pill_x,
        pill_y,
        pill_width,
        pill_height,
        pill_radius,
        scale,
    );
    let handle_center_x = pill_x + pill_width / 2.0;
    let handle_center_y = pill_y + pill_height / 2.0;
    let state_slot = inline_state_slot_center(&fonts.ui, &panel.items, pill_x);
    let dot_center_x = match state_slot {
        Some(slot) => slot + animated_row_offset(expansion, handle_center_x, Some(slot)),
        None => handle_center_x,
    };
    draw_inline_row(
        pixmap,
        &fonts.ui,
        &panel.items,
        handle_center_y,
        pill_x,
        scale,
        expansion,
        closing,
        dot_center_x,
        state_slot,
    );
    if state_slot.is_none() && expansion <= 0.0 {
        let dot = palette(&panel.style).dot;
        draw_dot(
            pixmap,
            handle_center_x,
            handle_center_y,
            DOT_DIAMETER,
            (dot.0, dot.1, dot.2, 255),
            scale,
        );
    }
}

#[cfg(test)]
#[path = "overlay_tests.rs"]
mod tests;
