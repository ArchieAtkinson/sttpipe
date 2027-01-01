use crate::anim::RevealRole;
use crate::model::InlineItem;
use fontdue::Font;
use sttpipe_protocol::display::DisplayPrimitive;

pub const SIDE_PADDING: f32 = 10.0;
pub(crate) const CELL_PADDING: f32 = 10.0;
pub(crate) const INLINE_GAP: f32 = 10.0;
pub(crate) const DIVIDER_WIDTH: f32 = 1.0;
pub(crate) const DIVIDER_HEIGHT: f32 = 12.0;
pub(crate) const INLINE_METER_WIDTH: f32 = 64.0;
pub(crate) const INLINE_BAR_HEIGHT: f32 = 7.0;
pub(crate) const DOT_DIAMETER: f32 = 9.0;
pub(crate) const DOT_TEXT_GAP: f32 = 6.0;
pub(crate) const HEADLINE_FONT_PX: f32 = 14.0;
pub(crate) const CAPTION_FONT_PX: f32 = 10.5;
pub(crate) const LABEL_FONT_PX: f32 = 13.0;
pub(crate) const TEXT_COLOR: (u8, u8, u8) = (229, 231, 235);
pub(crate) const MUTED_TEXT_COLOR: (u8, u8, u8) = (148, 163, 184);
pub(crate) const DIVIDER_COLOR: (u8, u8, u8, u8) = (255, 255, 255, 30);
pub(crate) const METER_COLOR: (u8, u8, u8) = (148, 163, 184);

pub(crate) fn text_width(font: &Font, text: &str, px: f32) -> f32 {
    text.chars()
        .map(|ch| font.metrics(ch, px).advance_width)
        .sum()
}

pub(crate) fn text_baseline(font: &Font, px: f32, center_y: f32) -> f32 {
    match font.horizontal_line_metrics(px) {
        Some(metrics) => center_y + (metrics.ascent + metrics.descent) / 2.0,
        None => center_y + px * 0.35,
    }
}

pub(crate) fn value_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

pub(crate) fn inline_item_width(font: &Font, item: &InlineItem) -> f32 {
    match item {
        InlineItem::State { text, .. } => {
            DOT_DIAMETER + DOT_TEXT_GAP + text_width(font, text, HEADLINE_FONT_PX)
        }
        InlineItem::Tag { text } => text_width(font, text, HEADLINE_FONT_PX),
        InlineItem::Plugin { key, primitive } => match primitive {
            DisplayPrimitive::Text(text) => text_width(font, text, LABEL_FONT_PX),
            DisplayPrimitive::Value(value) => {
                let text = format!("{key}: {}", value_text(value));
                text_width(font, &text, LABEL_FONT_PX)
            }
            DisplayPrimitive::Badge(text) => text_width(font, text, LABEL_FONT_PX) + CELL_PADDING,
            DisplayPrimitive::Meter(_) => {
                text_width(font, key, CAPTION_FONT_PX) + 8.0 + INLINE_METER_WIDTH
            }
            DisplayPrimitive::Light(_) => DOT_DIAMETER,
        },
    }
}

pub fn inline_row_width(font: &Font, items: &[InlineItem]) -> f32 {
    let elements: f32 = items
        .iter()
        .map(|item| inline_item_width(font, item))
        .sum();
    let gaps = INLINE_GAP * items.len().saturating_sub(1) as f32;
    SIDE_PADDING * 2.0 + elements + gaps
}

pub(crate) fn inline_state_slot_center(
    font: &Font,
    items: &[InlineItem],
    offset_x: f32,
) -> Option<f32> {
    let mut x = offset_x + SIDE_PADDING;
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            x += INLINE_GAP;
        }
        if matches!(item, InlineItem::State { .. }) {
            return Some(x + DOT_DIAMETER / 2.0);
        }
        x += inline_item_width(font, item);
    }
    None
}

/// Explicit reveal role per item: state and tag keep their own roles, while
/// display/plugin items are staggered only among themselves in configured row
/// order.
pub(crate) fn inline_item_reveal_roles(items: &[InlineItem]) -> Vec<RevealRole> {
    let mut display_index = 0;
    items
        .iter()
        .map(|item| match item {
            InlineItem::State { .. } => RevealRole::State,
            InlineItem::Tag { .. } => RevealRole::Tag,
            InlineItem::Plugin { .. } => {
                let role = RevealRole::Display(display_index);
                display_index += 1;
                role
            }
        })
        .collect()
}
