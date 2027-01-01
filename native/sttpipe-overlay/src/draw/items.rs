use crate::anim::{
    form_content_offset, form_dot_center_x, item_reveal_progress, light_merge_alpha,
    light_merge_progress,
};
use crate::draw::shapes::{draw_divider, fill_rounded};
use crate::draw::text::draw_text;
use crate::metrics::{
    inline_item_reveal_roles, inline_item_width, text_baseline, text_width, value_text,
    CAPTION_FONT_PX, CELL_PADDING, DOT_DIAMETER, DOT_TEXT_GAP, HEADLINE_FONT_PX, INLINE_BAR_HEIGHT,
    INLINE_GAP, INLINE_METER_WIDTH, LABEL_FONT_PX, METER_COLOR, MUTED_TEXT_COLOR, SIDE_PADDING,
    TEXT_COLOR,
};
use crate::model::InlineItem;
use fontdue::Font;
use sttpipe_protocol::display::DisplayPrimitive;
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Transform};

pub(crate) struct Palette {
    pub dot: (u8, u8, u8),
}

pub(crate) fn palette(style: &str) -> Palette {
    match style {
        "recording" => Palette {
            dot: (248, 113, 113),
        },
        "idle" => Palette {
            dot: (107, 114, 128),
        },
        // Offline and error states share the amber fallback colour.
        _ => Palette {
            dot: (251, 191, 36),
        },
    }
}

pub(crate) fn draw_dot(
    pixmap: &mut Pixmap,
    center_x: f32,
    center_y: f32,
    diameter: f32,
    color: (u8, u8, u8, u8),
    scale: f32,
) {
    let Some(circle) = PathBuilder::from_circle(center_x, center_y, diameter / 2.0) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(color.0, color.1, color.2, color.3));
    pixmap.fill_path(
        &circle,
        &paint,
        FillRule::Winding,
        Transform::from_scale(scale, scale),
        None,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_meter(
    pixmap: &mut Pixmap,
    font: &Font,
    x: f32,
    center_y: f32,
    label: &str,
    value: f32,
    alpha: f32,
    scale: f32,
) {
    let alpha = alpha.clamp(0.0, 1.0);
    draw_text(
        pixmap,
        font,
        label,
        x,
        text_baseline(font, CAPTION_FONT_PX, center_y),
        CAPTION_FONT_PX,
        MUTED_TEXT_COLOR,
        alpha,
        scale,
    );
    let bar_x = x + text_width(font, label, CAPTION_FONT_PX) + 8.0;
    let bar_y = center_y - 3.5;
    fill_rounded(
        pixmap,
        bar_x,
        bar_y,
        INLINE_METER_WIDTH,
        INLINE_BAR_HEIGHT,
        3.5,
        Color::from_rgba8(255, 255, 255, (20.0 * alpha).round() as u8),
        scale,
    );
    let fraction = value.clamp(0.0, 1.0);
    let progress_width = INLINE_METER_WIDTH * fraction;
    if progress_width > 0.0 {
        fill_rounded(
            pixmap,
            bar_x,
            bar_y,
            progress_width,
            INLINE_BAR_HEIGHT,
            3.5_f32.min(progress_width / 2.0),
            Color::from_rgba8(
                METER_COLOR.0,
                METER_COLOR.1,
                METER_COLOR.2,
                (255.0 * alpha).round() as u8,
            ),
            scale,
        );
    }
}

pub(crate) fn animated_row_offset(
    expansion: f32,
    handle_center_x: f32,
    state_slot: Option<f32>,
) -> f32 {
    match state_slot {
        Some(slot) => form_dot_center_x(expansion, handle_center_x, slot) - slot,
        None => form_content_offset(expansion),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_inline_row(
    pixmap: &mut Pixmap,
    font: &Font,
    items: &[InlineItem],
    center_y: f32,
    offset_x: f32,
    scale: f32,
    expansion: f32,
    closing: bool,
    dot_center_x: f32,
    state_slot: Option<f32>,
) {
    let headline_baseline = text_baseline(font, HEADLINE_FONT_PX, center_y);
    let label_baseline = text_baseline(font, LABEL_FONT_PX, center_y);
    let roles = inline_item_reveal_roles(items);
    let dot_right = dot_center_x + DOT_DIAMETER / 2.0;
    let final_dot_right = state_slot.unwrap_or(dot_center_x) + DOT_DIAMETER / 2.0;
    let final_origin = final_dot_right + DOT_TEXT_GAP;
    let mut cursor = offset_x + SIDE_PADDING;
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            cursor += INLINE_GAP;
        }
        let final_x = cursor;
        let width = inline_item_width(font, item);
        let progress = item_reveal_progress(expansion, roles[index]);
        if index > 0 && progress > 0.0 {
            draw_divider(
                pixmap,
                final_x - INLINE_GAP / 2.0,
                center_y,
                progress,
                scale,
            );
        }
        let reveal_x = dot_right + DOT_TEXT_GAP + (final_x - final_origin) * progress;
        match item {
            InlineItem::State { text, style } => {
                let dot = palette(style).dot;
                draw_dot(
                    pixmap,
                    dot_center_x,
                    center_y,
                    DOT_DIAMETER,
                    (dot.0, dot.1, dot.2, 255),
                    scale,
                );
                if progress > 0.0 && !text.is_empty() {
                    draw_text(
                        pixmap,
                        font,
                        text,
                        dot_right + DOT_TEXT_GAP,
                        headline_baseline,
                        HEADLINE_FONT_PX,
                        TEXT_COLOR,
                        progress,
                        scale,
                    );
                }
            }
            InlineItem::Tag { text } => {
                if progress > 0.0 {
                    draw_text(
                        pixmap,
                        font,
                        text,
                        reveal_x,
                        headline_baseline,
                        HEADLINE_FONT_PX,
                        TEXT_COLOR,
                        progress,
                        scale,
                    );
                }
            }
            InlineItem::Plugin { key, primitive } => match primitive {
                DisplayPrimitive::Text(text) => {
                    if progress > 0.0 {
                        draw_text(
                            pixmap,
                            font,
                            text,
                            reveal_x,
                            label_baseline,
                            LABEL_FONT_PX,
                            TEXT_COLOR,
                            progress,
                            scale,
                        );
                    }
                }
                DisplayPrimitive::Value(value) => {
                    if progress > 0.0 {
                        let text = format!("{key}: {}", value_text(value));
                        draw_text(
                            pixmap,
                            font,
                            &text,
                            reveal_x,
                            label_baseline,
                            LABEL_FONT_PX,
                            TEXT_COLOR,
                            progress,
                            scale,
                        );
                    }
                }
                DisplayPrimitive::Badge(text) => {
                    let badge_width = text_width(font, text, LABEL_FONT_PX) + CELL_PADDING;
                    fill_rounded(
                        pixmap,
                        reveal_x,
                        center_y - 10.0,
                        badge_width,
                        20.0,
                        10.0,
                        Color::from_rgba8(196, 181, 253, (45.0 * progress).round() as u8),
                        scale,
                    );
                    if progress > 0.0 {
                        draw_text(
                            pixmap,
                            font,
                            text,
                            reveal_x + CELL_PADDING / 2.0,
                            label_baseline,
                            LABEL_FONT_PX,
                            TEXT_COLOR,
                            progress,
                            scale,
                        );
                    }
                }
                DisplayPrimitive::Meter(value) => {
                    draw_meter(
                        pixmap,
                        font,
                        reveal_x,
                        center_y,
                        key,
                        *value as f32,
                        progress,
                        scale,
                    );
                }
                DisplayPrimitive::Light(on) => {
                    let (rgb, base_alpha) = if *on {
                        ((74, 222, 128), 255.0)
                    } else {
                        ((75, 85, 99), 100.0)
                    };
                    let expanded_x = reveal_x + DOT_DIAMETER / 2.0;
                    let (center_x, alpha) = if closing {
                        let close = light_merge_progress(expansion);
                        let x = dot_center_x + (expanded_x - dot_center_x) * close;
                        (x, base_alpha * light_merge_alpha(expansion))
                    } else {
                        (expanded_x, base_alpha * progress)
                    };
                    if alpha > 0.0 {
                        draw_dot(
                            pixmap,
                            center_x,
                            center_y,
                            DOT_DIAMETER,
                            (rgb.0, rgb.1, rgb.2, alpha.round() as u8),
                            scale,
                        );
                    }
                }
            },
        }
        cursor += width;
    }
}
