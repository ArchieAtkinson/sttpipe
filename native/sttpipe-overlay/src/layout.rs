use crate::anim::{form_handle_height, form_handle_width};
use crate::draft::{draft_box_height, DRAFT_MAX_LINES};
use crate::model::OverlayForm;

pub(crate) const ROW_HEIGHT: u32 = 28;
pub(crate) const HANDLE_HIT_SIZE: i32 = 24;
pub(crate) const DRAFT_GAP: f32 = 6.0;
const MIN_DRAFT_CARD_HEIGHT: i32 = 24;
const ENVELOPE_PAD: f32 = 12.0;
const OVERLAY_TOP_MARGIN: u32 = 22;
pub const DRAFT_MAX_WIDTH: u32 = 520;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub fn contains(&self, point: (f64, f64)) -> bool {
        point.0 >= self.x as f64
            && point.0 < (self.x + self.width) as f64
            && point.1 >= self.y as f64
            && point.1 < (self.y + self.height) as f64
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftPlacement {
    Above,
    Below,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverlayLayout {
    pub anchor: (i32, i32),
    pub output_size: (i32, i32),
    pub form: OverlayForm,
    pub placement: DraftPlacement,
    pub surface_size: (u32, u32),
    pub surface_pos: (i32, i32),
    pub handle_rect: Rect,
    pub card_rect: Option<Rect>,
    pub hit_rect: Rect,
}

pub(crate) const FALLBACK_OUTPUT_SIZE: (i32, i32) = (1920, 1080);

pub(crate) fn handle_size_for(form: OverlayForm, row_width: f32) -> (i32, i32) {
    match form {
        OverlayForm::Dot => (HANDLE_HIT_SIZE, HANDLE_HIT_SIZE),
        OverlayForm::Pill => ((row_width.ceil() as i32).max(1), ROW_HEIGHT as i32),
    }
}

pub(crate) fn animated_handle_size(row_width: f32, expansion: f32) -> (i32, i32) {
    let dot = handle_size_for(OverlayForm::Dot, row_width);
    let pill = handle_size_for(OverlayForm::Pill, row_width);
    let width = form_handle_width(dot.0 as f32, pill.0 as f32, expansion).round() as i32;
    let height = form_handle_height(dot.1 as f32, pill.1 as f32, expansion).round() as i32;
    (width.max(1), height.max(1))
}

pub fn stable_handle_size(row_width: f32) -> (i32, i32) {
    let dot = handle_size_for(OverlayForm::Dot, row_width);
    let pill = handle_size_for(OverlayForm::Pill, row_width);
    (dot.0.max(pill.0), dot.1.max(pill.1))
}

pub fn resolve_output_size(
    entered_output: Option<(i32, i32)>,
    fallback_output: Option<(i32, i32)>,
) -> (i32, i32) {
    let valid = |size: Option<(i32, i32)>| size.filter(|(width, height)| *width > 0 && *height > 0);
    valid(entered_output)
        .or_else(|| valid(fallback_output))
        .unwrap_or(FALLBACK_OUTPUT_SIZE)
}

pub fn resolve_anchor(
    preferred: Option<(i32, i32)>,
    handle_size: (i32, i32),
    output_size: (i32, i32),
) -> (i32, i32) {
    match preferred {
        Some(raw) => clamp_anchor(raw, handle_size, output_size),
        None => clamp_anchor(
            default_anchor(output_size, handle_size),
            handle_size,
            output_size,
        ),
    }
}

fn clamp_axis(anchor: i32, handle: i32, output: i32) -> i32 {
    let left = handle / 2;
    let right = handle - left;
    let min = left.min(output / 2).max(0);
    let max = (output - right).max(min);
    anchor.clamp(min, max)
}

pub(crate) fn clamp_anchor(
    anchor: (i32, i32),
    handle_size: (i32, i32),
    output_size: (i32, i32),
) -> (i32, i32) {
    (
        clamp_axis(anchor.0, handle_size.0, output_size.0),
        clamp_axis(anchor.1, handle_size.1, output_size.1),
    )
}

fn default_anchor(output_size: (i32, i32), handle_size: (i32, i32)) -> (i32, i32) {
    (
        (output_size.0 / 2).max(0),
        OVERLAY_TOP_MARGIN as i32 + handle_size.1 / 2,
    )
}

fn draft_placement(
    anchor: (i32, i32),
    handle_size: (i32, i32),
    card_height: i32,
    output_size: (i32, i32),
) -> DraftPlacement {
    let need = card_height + DRAFT_GAP.ceil() as i32;
    let above = anchor.1;
    let below = output_size.1 - (anchor.1 + handle_size.1);
    if below >= need {
        DraftPlacement::Below
    } else if above >= need {
        DraftPlacement::Above
    } else if above >= below {
        DraftPlacement::Above
    } else {
        DraftPlacement::Below
    }
}

pub fn layout_overlay(
    anchor: (i32, i32),
    output_size: (i32, i32),
    form: OverlayForm,
    row_width: f32,
    reserve_card: bool,
) -> OverlayLayout {
    let expansion = if form == OverlayForm::Pill { 1.0 } else { 0.0 };
    layout_overlay_animated(
        anchor,
        output_size,
        form,
        row_width,
        reserve_card,
        expansion,
    )
}

pub fn layout_overlay_animated(
    anchor: (i32, i32),
    output_size: (i32, i32),
    form: OverlayForm,
    row_width: f32,
    reserve_card: bool,
    expansion: f32,
) -> OverlayLayout {
    let handle_size = animated_handle_size(row_width, expansion);
    let anchor = clamp_anchor(anchor, handle_size, output_size);
    let pad = ENVELOPE_PAD as i32;
    let gap = DRAFT_GAP.ceil() as i32;
    let full_card = reserve_card.then(|| {
        let requested_width = (DRAFT_MAX_WIDTH as i32).max(handle_size.0);
        (
            requested_width.min(output_size.0.max(1)),
            draft_box_height(DRAFT_MAX_LINES).ceil() as i32,
        )
    });
    let handle_screen = Rect {
        x: anchor.0 - handle_size.0 / 2,
        y: anchor.1 - handle_size.1 / 2,
        width: handle_size.0,
        height: handle_size.1,
    };
    let placement = match full_card {
        Some((_, card_height)) => draft_placement(
            (handle_screen.x, handle_screen.y),
            handle_size,
            card_height,
            output_size,
        ),
        None => DraftPlacement::Below,
    };
    let card_screen = full_card.and_then(|(width, requested_height)| {
        let available_height = match placement {
            DraftPlacement::Below => {
                output_size.1 - (handle_screen.y + handle_screen.height) - gap
            }
            DraftPlacement::Above => handle_screen.y - gap,
        };
        let height = requested_height.min(available_height);
        if height < MIN_DRAFT_CARD_HEIGHT {
            return None;
        }
        let max_x = (output_size.0 - width).max(0);
        let centered_x = handle_screen.x + (handle_screen.width - width) / 2;
        let x = centered_x.clamp(0, max_x);
        let y = match placement {
            DraftPlacement::Below => handle_screen.y + handle_screen.height + gap,
            DraftPlacement::Above => handle_screen.y - gap - height,
        };
        Some(Rect {
            x,
            y,
            width,
            height,
        })
    });

    let mut left = handle_screen.x;
    let mut top = handle_screen.y;
    let mut right = handle_screen.x + handle_screen.width;
    let mut bottom = handle_screen.y + handle_screen.height;
    if let Some(card) = card_screen {
        left = left.min(card.x);
        top = top.min(card.y);
        right = right.max(card.x + card.width);
        bottom = bottom.max(card.y + card.height);
    }
    let desired_surface_x = left - pad;
    let desired_surface_y = top - pad;
    let desired_surface_width = (right - left) + pad * 2;
    let desired_surface_height = (bottom - top) + pad * 2;
    let surface_width = desired_surface_width.min(output_size.0).max(1);
    let surface_height = desired_surface_height.min(output_size.1).max(1);
    let surface_x = desired_surface_x.clamp(0, (output_size.0 - surface_width).max(0));
    let surface_y = desired_surface_y.clamp(0, (output_size.1 - surface_height).max(0));
    let to_local = |rect: Rect| Rect {
        x: rect.x - surface_x,
        y: rect.y - surface_y,
        width: rect.width,
        height: rect.height,
    };
    let handle_rect = to_local(handle_screen);
    let card_rect = card_screen.map(to_local);
    let hit_rect = handle_rect;
    OverlayLayout {
        anchor,
        output_size,
        form,
        placement,
        surface_size: (surface_width as u32, surface_height as u32),
        surface_pos: (surface_x, surface_y),
        handle_rect,
        card_rect,
        hit_rect,
    }
}

pub fn draft_card_reserved(configured: bool, form: OverlayForm, draft_visible: bool) -> bool {
    configured && (form == OverlayForm::Pill || draft_visible)
}

#[cfg(test)]
#[path = "layout_tests.rs"]
mod tests;
