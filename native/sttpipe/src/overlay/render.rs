use sttpipe_toolkit::config::Config;
use sttpipe_toolkit::display::DisplayPrimitive;
use crate::overlay::anim::{
    form_content_offset, form_dot_center_x, form_handle_height, form_handle_width,
    item_reveal_progress, DraftAnimation, FormAnimation, RevealRole, FRAME_INTERVAL,
};
use crate::overlay::client::{fetch_snapshot, POLL_TIMEOUT};
use crate::overlay::model::{
    build_panel, overlay_form, parse_overlay_items, DraftView, InlineItem, OverlayForm,
    OverlayItem, OverlaySnapshot, PanelModel,
};
use fontdue::{Font, FontSettings};
use smithay_client_toolkit::delegate_layer;
use smithay_client_toolkit::delegate_output;
use smithay_client_toolkit::delegate_shm;
use smithay_client_toolkit::globals::GlobalData;
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::client::globals::registry_queue_init;
use smithay_client_toolkit::reexports::client::protocol::{
    wl_compositor, wl_output, wl_pointer, wl_region, wl_registry, wl_seat, wl_shm, wl_surface,
};
use smithay_client_toolkit::reexports::client::{
    Connection, Dispatch, Proxy, QueueHandle, WEnum,
};
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use wayland_protocols::wp::relative_pointer::zv1::client::{
    zwp_relative_pointer_manager_v1, zwp_relative_pointer_v1,
};
use std::fs;
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};
use tiny_skia::{
    Color, FillRule, GradientStop, LinearGradient, Paint, Path, PathBuilder, Pixmap, Point,
    SpreadMode, Stroke, Transform,
};

const ROW_HEIGHT: u32 = 28;
const HANDLE_HIT_SIZE: i32 = 24;
const DRAG_THRESHOLD: f64 = 3.0;
const DRAG_LOG_INTERVAL: Duration = Duration::from_millis(100);
const BTN_LEFT: u32 = 0x110;
const SIDE_PADDING: f32 = 10.0;
const CELL_PADDING: f32 = 10.0;
const INLINE_GAP: f32 = 10.0;
const DIVIDER_WIDTH: f32 = 1.0;
const DIVIDER_HEIGHT: f32 = 12.0;
const INLINE_METER_WIDTH: f32 = 64.0;
const INLINE_BAR_HEIGHT: f32 = 7.0;
const DOT_DIAMETER: f32 = 9.0;
const DOT_TEXT_GAP: f32 = 6.0;
const HEADLINE_FONT_PX: f32 = 14.0;
const CAPTION_FONT_PX: f32 = 10.5;
const LABEL_FONT_PX: f32 = 13.0;
const TEXT_COLOR: (u8, u8, u8) = (229, 231, 235);
const MUTED_TEXT_COLOR: (u8, u8, u8) = (148, 163, 184);
const DIVIDER_COLOR: (u8, u8, u8, u8) = (255, 255, 255, 30);
const METER_COLOR: (u8, u8, u8) = (148, 163, 184);
const MAX_BUFFER_SCALE: u32 = 4;
const DRAFT_MAX_WIDTH: u32 = 520;
const DRAFT_FONT_PX: f32 = 15.0;
const DRAFT_LINE_HEIGHT: f32 = 22.0;
const DRAFT_GAP: f32 = 6.0;
const DRAFT_PADDING_TOP: f32 = 9.0;
const DRAFT_PADDING_BOTTOM: f32 = 10.0;
const DRAFT_MAX_LINES: usize = 5;
const MIN_DRAFT_CARD_HEIGHT: i32 = 24;
const DRAFT_PREVIEW_COLOR: (u8, u8, u8) = (196, 202, 214);
const DRAFT_TENTATIVE_COLOR: (u8, u8, u8) = MUTED_TEXT_COLOR;
const ENVELOPE_PAD: f32 = 12.0;
const OVERLAY_TOP_MARGIN: u32 = 22;
const PILL_RADIUS: f32 = ROW_HEIGHT as f32 / 2.0;
const CARD_RADIUS: f32 = 16.0;

fn text_width(font: &Font, text: &str, px: f32) -> f32 {
    text.chars()
        .map(|ch| font.metrics(ch, px).advance_width)
        .sum()
}

fn text_baseline(font: &Font, px: f32, center_y: f32) -> f32 {
    match font.horizontal_line_metrics(px) {
        Some(metrics) => center_y + (metrics.ascent + metrics.descent) / 2.0,
        None => center_y + px * 0.35,
    }
}

fn value_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn inline_item_width(font: &Font, item: &InlineItem) -> f32 {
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

fn inline_row_width(font: &Font, items: &[InlineItem]) -> f32 {
    let elements: f32 = items
        .iter()
        .map(|item| inline_item_width(font, item))
        .sum();
    let gaps = INLINE_GAP * items.len().saturating_sub(1) as f32;
    SIDE_PADDING * 2.0 + elements + gaps
}

fn inline_state_slot_center(font: &Font, items: &[InlineItem], offset_x: f32) -> Option<f32> {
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
fn inline_item_reveal_roles(items: &[InlineItem]) -> Vec<RevealRole> {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl Rect {
    fn contains(&self, point: (f64, f64)) -> bool {
        point.0 >= self.x as f64
            && point.0 < (self.x + self.width) as f64
            && point.1 >= self.y as f64
            && point.1 < (self.y + self.height) as f64
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DraftPlacement {
    Above,
    Below,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OverlayLayout {
    anchor: (i32, i32),
    output_size: (i32, i32),
    form: OverlayForm,
    placement: DraftPlacement,
    surface_size: (u32, u32),
    surface_pos: (i32, i32),
    handle_rect: Rect,
    card_rect: Option<Rect>,
    hit_rect: Rect,
}

const FALLBACK_OUTPUT_SIZE: (i32, i32) = (1920, 1080);

fn handle_size_for(form: OverlayForm, row_width: f32) -> (i32, i32) {
    match form {
        OverlayForm::Dot => (HANDLE_HIT_SIZE, HANDLE_HIT_SIZE),
        OverlayForm::Pill => ((row_width.ceil() as i32).max(1), ROW_HEIGHT as i32),
    }
}

fn animated_handle_size(row_width: f32, expansion: f32) -> (i32, i32) {
    let dot = handle_size_for(OverlayForm::Dot, row_width);
    let pill = handle_size_for(OverlayForm::Pill, row_width);
    let width = form_handle_width(dot.0 as f32, pill.0 as f32, expansion).round() as i32;
    let height = form_handle_height(dot.1 as f32, pill.1 as f32, expansion).round() as i32;
    (width.max(1), height.max(1))
}

fn stable_handle_size(row_width: f32) -> (i32, i32) {
    let dot = handle_size_for(OverlayForm::Dot, row_width);
    let pill = handle_size_for(OverlayForm::Pill, row_width);
    (dot.0.max(pill.0), dot.1.max(pill.1))
}

fn resolve_output_size(
    entered_output: Option<(i32, i32)>,
    fallback_output: Option<(i32, i32)>,
) -> (i32, i32) {
    let valid = |size: Option<(i32, i32)>| size.filter(|(width, height)| *width > 0 && *height > 0);
    valid(entered_output)
        .or_else(|| valid(fallback_output))
        .unwrap_or(FALLBACK_OUTPUT_SIZE)
}

fn resolve_anchor(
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

fn clamp_anchor(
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

fn layout_overlay(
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

fn layout_overlay_animated(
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

fn draft_card_reserved(configured: bool, form: OverlayForm, draft_visible: bool) -> bool {
    configured && (form == OverlayForm::Pill || draft_visible)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragMode {
    Relative,
    Absolute,
}

fn drag_mode(relative_available: bool) -> DragMode {
    if relative_available {
        DragMode::Relative
    } else {
        DragMode::Absolute
    }
}

#[derive(Debug, Clone, Copy)]
struct DragState {
    start_pointer: (f64, f64),
    start_surface_pos: (i32, i32),
    start_anchor: (i32, i32),
    mode: DragMode,
    relative_dx: f64,
    relative_dy: f64,
    moved: bool,
}

impl DragState {
    fn begin(
        pointer: (f64, f64),
        surface_pos: (i32, i32),
        anchor: (i32, i32),
        mode: DragMode,
    ) -> Self {
        Self {
            start_pointer: pointer,
            start_surface_pos: surface_pos,
            start_anchor: anchor,
            mode,
            relative_dx: 0.0,
            relative_dy: 0.0,
            moved: false,
        }
    }

    fn motion(
        &mut self,
        pointer: (f64, f64),
        committed_surface_pos: (i32, i32),
        handle_size: (i32, i32),
        output_size: (i32, i32),
    ) -> (i32, i32) {
        if self.mode != DragMode::Absolute {
            return self.start_anchor;
        }
        let dx = (committed_surface_pos.0 as f64 + pointer.0)
            - (self.start_surface_pos.0 as f64 + self.start_pointer.0);
        let dy = (committed_surface_pos.1 as f64 + pointer.1)
            - (self.start_surface_pos.1 as f64 + self.start_pointer.1);
        if !self.moved && dx * dx + dy * dy > DRAG_THRESHOLD * DRAG_THRESHOLD {
            self.moved = true;
        }
        if !self.moved {
            return self.start_anchor;
        }
        clamp_anchor(
            (
                self.start_anchor.0 + dx.round() as i32,
                self.start_anchor.1 + dy.round() as i32,
            ),
            handle_size,
            output_size,
        )
    }

    fn relative_motion(
        &mut self,
        dx: f64,
        dy: f64,
        handle_size: (i32, i32),
        output_size: (i32, i32),
    ) -> (i32, i32) {
        if self.mode != DragMode::Relative {
            return self.start_anchor;
        }
        self.relative_dx += dx;
        self.relative_dy += dy;
        if !self.moved
            && self.relative_dx * self.relative_dx + self.relative_dy * self.relative_dy
                > DRAG_THRESHOLD * DRAG_THRESHOLD
        {
            self.moved = true;
        }
        if !self.moved {
            return self.start_anchor;
        }
        clamp_anchor(
            (
                self.start_anchor.0 + self.relative_dx.round() as i32,
                self.start_anchor.1 + self.relative_dy.round() as i32,
            ),
            handle_size,
            output_size,
        )
    }

    fn finish(&self, anchor: (i32, i32)) -> Option<(i32, i32)> {
        self.moved.then_some(anchor)
    }
}

fn apply_absolute_drag_motion(
    drag: &mut DragState,
    pointer: (f64, f64),
    committed_surface_pos: (i32, i32),
    handle_size: (i32, i32),
    output_size: (i32, i32),
) -> Option<(i32, i32)> {
    if drag.mode != DragMode::Absolute {
        return None;
    }
    Some(drag.motion(pointer, committed_surface_pos, handle_size, output_size))
}

fn apply_relative_drag_motion(
    drag: &mut DragState,
    dx: f64,
    dy: f64,
    handle_size: (i32, i32),
    output_size: (i32, i32),
) -> Option<(i32, i32)> {
    if drag.mode != DragMode::Relative {
        return None;
    }
    Some(drag.relative_motion(dx, dy, handle_size, output_size))
}

/// Ends the active drag, saving the current anchor only when it moved. Taking
/// `drag` guarantees a later release or focus loss cannot save a second time.
fn finish_active_drag(
    drag: &mut Option<DragState>,
    anchor: &mut (i32, i32),
    preferred_anchor: &mut (i32, i32),
    anchor_explicit: &mut bool,
) -> Option<(i32, i32)> {
    let drag = drag.take()?;
    let saved = drag.finish(*anchor)?;
    *anchor = saved;
    *preferred_anchor = saved;
    *anchor_explicit = true;
    Some(saved)
}

/// Finishes any active drag and clears pointer focus state when the pointer
/// leaves or its capability disappears.
fn clear_pointer_interaction(
    drag: &mut Option<DragState>,
    pointer_focused: &mut bool,
    pointer_pos: &mut (f64, f64),
    anchor: &mut (i32, i32),
    preferred_anchor: &mut (i32, i32),
    anchor_explicit: &mut bool,
) -> Option<(i32, i32)> {
    *pointer_focused = false;
    *pointer_pos = (0.0, 0.0);
    finish_active_drag(drag, anchor, preferred_anchor, anchor_explicit)
}

const POSITION_FILE_NAME: &str = "overlay-position.json";

fn position_file_path_with(
    xdg_state_home: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Option<std::path::PathBuf> {
    let state_home = xdg_state_home
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| {
            home.filter(|value| !value.is_empty())
                .map(|home| std::path::PathBuf::from(home).join(".local/state"))
        })?;
    Some(state_home.join("sttpipe").join(POSITION_FILE_NAME))
}

fn position_file_path() -> Option<std::path::PathBuf> {
    position_file_path_with(
        std::env::var_os("XDG_STATE_HOME"),
        std::env::var_os("HOME"),
    )
}

const POSITION_VERSION: u64 = 2;

/// Reads the versioned centre-anchor position format. Pre-release unversioned
/// `{x,y}` files recorded a handle top-left without the form/width, so they
/// cannot be converted correctly for both dot and pill saves; treat them as
/// absent and fall back to the default top-centre position instead of guessing.
fn load_position(path: &std::path::Path) -> Option<(i32, i32)> {
    let text = fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let object = value.as_object()?;
    if object.get("version").and_then(serde_json::Value::as_u64) != Some(POSITION_VERSION)
        || object.get("anchor").and_then(serde_json::Value::as_str) != Some("center")
    {
        return None;
    }
    let x = object.get("x")?.as_i64()?;
    let y = object.get("y")?.as_i64()?;
    let x = i32::try_from(x).ok()?;
    let y = i32::try_from(y).ok()?;
    Some((x, y))
}

fn save_position(path: &std::path::Path, anchor: (i32, i32)) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let data = serde_json::json!({
        "version": POSITION_VERSION,
        "anchor": "center",
        "x": anchor.0,
        "y": anchor.1,
    });
    fs::write(path, format!("{data}\n"))
}

#[derive(Debug, Clone, PartialEq)]
struct DraftSpan {
    text: String,
    color: (u8, u8, u8),
}

#[derive(Debug, Clone, PartialEq, Default)]
struct DraftLine {
    spans: Vec<DraftSpan>,
}

#[derive(Debug, Clone, PartialEq)]
struct DraftLayout {
    lines: Vec<DraftLine>,
    clipped: bool,
}

struct DraftRender<'a> {
    layout: &'a DraftLayout,
    open: f32,
    height: f32,
    text_alpha: f32,
}

#[derive(Default)]
struct DraftGate {
    cleared_while_recording: bool,
    had_content: bool,
}

impl DraftGate {
    fn update(&mut self, recording: bool, has_content: bool) -> bool {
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

fn draft_runs(draft: &DraftView) -> Vec<(String, (u8, u8, u8))> {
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

fn push_span(line: &mut DraftLine, text: &str, color: (u8, u8, u8)) {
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

fn draft_layout(font: &Font, draft: &DraftView, max_width: f32) -> DraftLayout {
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

fn draft_box_height(line_count: usize) -> f32 {
    DRAFT_PADDING_TOP + line_count as f32 * DRAFT_LINE_HEIGHT + DRAFT_PADDING_BOTTOM
}

const POLL_INTERVAL: Duration = Duration::from_millis(80);
const FONT_BYTES: &[u8] = include_bytes!("../../assets/Inter-SemiBold.ttf");
const FONT_REGULAR_BYTES: &[u8] = include_bytes!("../../assets/Inter-Regular.ttf");

struct OverlayFonts {
    ui: Font,
    draft: Font,
}

impl OverlayFonts {
    fn load() -> Result<Self, String> {
        let ui = Font::from_bytes(FONT_BYTES, FontSettings::default())
            .map_err(|error| format!("failed to load embedded overlay font: {error}"))?;
        let draft = Font::from_bytes(FONT_REGULAR_BYTES, FontSettings::default())
            .map_err(|error| format!("failed to load embedded draft font: {error}"))?;
        Ok(Self { ui, draft })
    }
}

struct App {
    shm: Shm,
    _layer_shell: LayerShell,
    compositor: wl_compositor::WlCompositor,
    output_state: OutputState,
    surface_output: Option<wl_output::WlOutput>,
    pool: SlotPool,
    surface: wl_surface::WlSurface,
    _layer: LayerSurface,
    fonts: OverlayFonts,
    reserve_draft: bool,
    items: Vec<OverlayItem>,
    snapshot: OverlaySnapshot,
    panel: PanelModel,
    form: OverlayForm,
    form_anim: FormAnimation,
    anim: DraftAnimation,
    draft_gate: DraftGate,
    shown_draft: Option<DraftView>,
    width: u32,
    height: u32,
    configured: bool,
    needs_redraw: bool,
    next_frame: Option<Instant>,
    closed: bool,
    _seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    relative_pointer_manager: Option<zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1>,
    relative_pointer: Option<zwp_relative_pointer_v1::ZwpRelativePointerV1>,
    pointer_focused: bool,
    pointer_pos: (f64, f64),
    drag: Option<DragState>,
    preferred_anchor: (i32, i32),
    anchor: (i32, i32),
    anchor_explicit: bool,
    output_size: (i32, i32),
    layout: OverlayLayout,
    committed_surface_pos: (i32, i32),
    position_path: Option<std::path::PathBuf>,
    debug: bool,
    last_drag_log: Option<Instant>,
}

impl Dispatch<wl_registry::WlRegistry, smithay_client_toolkit::reexports::client::globals::GlobalListContents>
    for App
{
    fn event(
        _state: &mut Self,
        _proxy: &wl_registry::WlRegistry,
        _event: wl_registry::Event,
        _data: &smithay_client_toolkit::reexports::client::globals::GlobalListContents,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_compositor::WlCompositor, GlobalData> for App {
    fn event(
        _state: &mut Self,
        _proxy: &wl_compositor::WlCompositor,
        _event: wl_compositor::Event,
        _data: &GlobalData,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for App {
    fn event(
        state: &mut Self,
        _proxy: &wl_surface::WlSurface,
        event: wl_surface::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_surface::Event::Enter { output } => {
                if state.surface_output.as_ref() != Some(&output) {
                    state.surface_output = Some(output);
                    state.needs_redraw = true;
                }
            }
            wl_surface::Event::Leave { output } => {
                if state.surface_output.as_ref() == Some(&output) {
                    state.surface_output = None;
                    state.needs_redraw = true;
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_region::WlRegion, ()> for App {
    fn event(
        _state: &mut Self,
        _proxy: &wl_region::WlRegion,
        _event: wl_region::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_seat::WlSeat, GlobalData> for App {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _data: &GlobalData,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities { capabilities } = event {
            let capabilities = wl_seat::Capability::from_bits_truncate(capabilities.into());
            if capabilities.contains(wl_seat::Capability::Pointer) {
                if state.pointer.is_none() {
                    state.pointer = Some(seat.get_pointer(qh, ()));
                    state.ensure_relative_pointer(qh);
                }
            } else if let Some(pointer) = state.pointer.take() {
                state.pointer_capability_lost();
                if pointer.version() >= 3 {
                    pointer.release();
                }
            }
        }
    }
}

impl Dispatch<zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1, GlobalData> for App {
    fn event(
        _state: &mut Self,
        _proxy: &zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1,
        _event: zwp_relative_pointer_manager_v1::Event,
        _data: &GlobalData,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwp_relative_pointer_v1::ZwpRelativePointerV1, ()> for App {
    fn event(
        state: &mut Self,
        _proxy: &zwp_relative_pointer_v1::ZwpRelativePointerV1,
        event: zwp_relative_pointer_v1::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let zwp_relative_pointer_v1::Event::RelativeMotion { dx, dy, .. } = event {
            // wayland-scanner decodes the protocol fixed-point values to f64.
            state.relative_motion(qh, dx, dy);
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for App {
    fn event(
        state: &mut Self,
        _pointer: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface_x,
                surface_y,
                ..
            } => {
                state.pointer_focused = true;
                state.pointer_pos = (surface_x, surface_y);
            }
            wl_pointer::Event::Leave { .. } => {
                state.pointer_left();
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                state.pointer_pos = (surface_x, surface_y);
                state.pointer_moved(qh);
            }
            wl_pointer::Event::Button {
                button, state: button_state, ..
            } => match button_state {
                WEnum::Value(wl_pointer::ButtonState::Pressed) => {
                    state.pointer_pressed(button);
                }
                WEnum::Value(wl_pointer::ButtonState::Released) => {
                    state.pointer_released(button);
                }
                _ => {}
            },
            _ => {}
        }
    }
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl LayerShellHandler for App {
    fn closed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _layer: &LayerSurface,
    ) {
        self.closed = true;
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        _layer: &LayerSurface,
        _configure: LayerSurfaceConfigure,
        _serial: u32,
    ) {
        self.sync_layout(qh, Instant::now());
        self.width = self.layout.surface_size.0;
        self.height = self.layout.surface_size.1;
        self.configured = true;
        self.needs_redraw = true;
    }
}

delegate_shm!(App);
delegate_layer!(App);
delegate_output!(App);

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _output: wl_output::WlOutput) {
        self.needs_redraw = true;
    }

    fn update_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
        self.needs_redraw = true;
    }

    fn output_destroyed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }
}

fn debug_log(enabled: bool, message: &str) {
    if enabled {
        eprintln!("sttpipe overlay: {message}");
    }
}

fn rounded_rect_path(x: f32, y: f32, width: f32, height: f32, radius: f32) -> Option<Path> {
    let r = radius.max(0.0).min(width / 2.0).min(height / 2.0);
    let k = 0.552_284_8 * r;
    let mut builder = PathBuilder::new();
    builder.move_to(x + r, y);
    builder.line_to(x + width - r, y);
    builder.cubic_to(x + width - r + k, y, x + width, y + r - k, x + width, y + r);
    builder.line_to(x + width, y + height - r);
    builder.cubic_to(
        x + width,
        y + height - r + k,
        x + width - r + k,
        y + height,
        x + width - r,
        y + height,
    );
    builder.line_to(x + r, y + height);
    builder.cubic_to(x + r - k, y + height, x, y + height - r + k, x, y + height - r);
    builder.line_to(x, y + r);
    builder.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    builder.close();
    builder.finish()
}

fn fill_rounded(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    radius: f32,
    color: Color,
    scale: f32,
) {
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    let Some(path) = rounded_rect_path(x, y, width, height, radius) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    pixmap.fill_path(
        &path,
        &paint,
        FillRule::Winding,
        Transform::from_scale(scale, scale),
        None,
    );
}

fn draw_shadow(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    radius: f32,
    strength: f32,
    scale: f32,
) {
    let strength = strength.clamp(0.0, 1.0);
    if strength <= 0.0 {
        return;
    }
    for (grow, alpha, offset_y) in [(6.0, 10.0, 3.0), (3.0, 15.0, 2.0), (1.0, 18.0, 1.0)] {
        fill_rounded(
            pixmap,
            x - grow,
            y - grow + offset_y,
            width + grow * 2.0,
            height + grow * 2.0,
            radius + grow,
            Color::from_rgba8(0, 0, 0, (alpha * strength).round() as u8),
            scale,
        );
    }
}

fn draw_panel_frame(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    radius: f32,
    scale: f32,
) {
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    let w = (width - 1.0).max(1.0);
    let h = (height - 1.0).max(1.0);
    let Some(path) = rounded_rect_path(x + 0.5, y + 0.5, w, h, radius) else {
        return;
    };
    let transform = Transform::from_scale(scale, scale);
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(21, 23, 29, 235));
    pixmap.fill_path(&path, &paint, FillRule::Winding, transform, None);
    let mut border = Paint::default();
    border.set_color(Color::from_rgba8(255, 255, 255, 26));
    let stroke = Stroke {
        width: 1.0,
        ..Default::default()
    };
    pixmap.stroke_path(&path, &border, &stroke, transform, None);
    if width > 3.0 && height > 3.0 {
        let Some(highlight) =
            rounded_rect_path(x + 1.5, y + 1.5, width - 3.0, height - 3.0, (radius - 1.0).max(0.0))
        else {
            return;
        };
        let mut paint = Paint::default();
        paint.set_color(Color::from_rgba8(255, 255, 255, 12));
        let stroke = Stroke {
            width: 1.0,
            ..Default::default()
        };
        pixmap.stroke_path(&highlight, &paint, &stroke, transform, None);
    }
}

fn draw_top_fade(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    radius: f32,
    scale: f32,
) {
    if width <= 2.0 || height <= 2.0 {
        return;
    }
    let fade_height = 10.0_f32.min(height - 2.0);
    let Some(shader) = LinearGradient::new(
        Point::from_xy(x, y + 0.5),
        Point::from_xy(x, y + 0.5 + fade_height),
        vec![
            GradientStop::new(0.0, Color::from_rgba8(21, 23, 29, 248)),
            GradientStop::new(1.0, Color::from_rgba8(21, 23, 29, 0)),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    ) else {
        return;
    };
    let Some(path) = rounded_rect_path(
        x + 0.5,
        y + 0.5,
        (width - 1.0).max(1.0),
        (height - 1.0).max(1.0),
        radius,
    ) else {
        return;
    };
    let mut paint = Paint::default();
    paint.shader = shader;
    pixmap.fill_path(
        &path,
        &paint,
        FillRule::Winding,
        Transform::from_scale(scale, scale),
        None,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_text(
    pixmap: &mut Pixmap,
    font: &Font,
    text: &str,
    x: f32,
    baseline: f32,
    px: f32,
    color: (u8, u8, u8),
    alpha: f32,
    scale: f32,
) {
    draw_text_clipped(
        pixmap, font, text, x, baseline, px, color, alpha, scale, None,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_text_clipped(
    pixmap: &mut Pixmap,
    font: &Font,
    text: &str,
    x: f32,
    baseline: f32,
    px: f32,
    color: (u8, u8, u8),
    alpha: f32,
    scale: f32,
    clip: Option<(f32, f32, f32, f32)>,
) {
    let width = pixmap.width() as i32;
    let height = pixmap.height() as i32;
    let clip = clip.map(|(cx, cy, cw, ch)| {
        (
            (cx * scale).floor() as i32,
            (cy * scale).floor() as i32,
            (cw * scale).ceil() as i32,
            (ch * scale).ceil() as i32,
        )
    });
    let mut pen = x * scale;
    let baseline_px = baseline * scale;
    let font_px = px * scale;
    for ch in text.chars() {
        let (metrics, bitmap) = font.rasterize(ch, font_px);
        let gx = pen + metrics.xmin as f32;
        let gy = baseline_px - metrics.height as f32 - metrics.ymin as f32;
        for row in 0..metrics.height {
            let py = gy.round() as i32 + row as i32;
            if py < 0 || py >= height {
                continue;
            }
            for col in 0..metrics.width {
                let px_x = gx.round() as i32 + col as i32;
                if px_x < 0 || px_x >= width {
                    continue;
                }
                if let Some((cx, cy, cw, ch)) = clip {
                    if px_x < cx || px_x >= cx + cw || py < cy || py >= cy + ch {
                        continue;
                    }
                }
                let coverage = bitmap[row * metrics.width + col] as f32 / 255.0 * alpha;
                if coverage <= 0.0 {
                    continue;
                }
                let index = ((py * width + px_x) * 4) as usize;
                let data = pixmap.data_mut();
                let inv = 1.0 - coverage;
                let rgb = [color.0, color.1, color.2];
                for channel in 0..3 {
                    let source = rgb[channel] as f32 * coverage;
                    let dest = data[index + channel] as f32 * inv;
                    data[index + channel] = (source + dest).round().clamp(0.0, 255.0) as u8;
                }
                let dest_alpha = data[index + 3] as f32;
                data[index + 3] = (coverage * 255.0 + dest_alpha * inv)
                    .round()
                    .clamp(0.0, 255.0) as u8;
            }
        }
        pen += metrics.advance_width;
    }
}

struct Palette {
    dot: (u8, u8, u8),
}

fn palette(style: &str) -> Palette {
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

fn draw_dot(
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

fn draw_divider(pixmap: &mut Pixmap, center_x: f32, center_y: f32, alpha: f32, scale: f32) {
    fill_rounded(
        pixmap,
        center_x - DIVIDER_WIDTH / 2.0,
        center_y - DIVIDER_HEIGHT / 2.0,
        DIVIDER_WIDTH,
        DIVIDER_HEIGHT,
        DIVIDER_WIDTH / 2.0,
        Color::from_rgba8(
            DIVIDER_COLOR.0,
            DIVIDER_COLOR.1,
            DIVIDER_COLOR.2,
            (DIVIDER_COLOR.3 as f32 * alpha.clamp(0.0, 1.0)).round() as u8,
        ),
        scale,
    );
}

fn draw_meter(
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

fn animated_row_offset(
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
fn draw_inline_row(
    pixmap: &mut Pixmap,
    font: &Font,
    items: &[InlineItem],
    center_y: f32,
    offset_x: f32,
    scale: f32,
    expansion: f32,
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
        let reveal_x = dot_right
            + DOT_TEXT_GAP
            + (final_x - final_origin) * progress;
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
                    let color = if *on {
                        (74, 222, 128, (255.0 * progress).round() as u8)
                    } else {
                        (75, 85, 99, (100.0 * progress).round() as u8)
                    };
                    draw_dot(
                        pixmap,
                        reveal_x + DOT_DIAMETER / 2.0,
                        center_y,
                        DOT_DIAMETER,
                        color,
                        scale,
                    );
                }
            },
        }
        cursor += width;
    }
}

fn render_overlay(
    pixmap: &mut Pixmap,
    fonts: &OverlayFonts,
    panel: &PanelModel,
    draft: Option<&DraftRender<'_>>,
    _form: OverlayForm,
    layout: &OverlayLayout,
    scale: f32,
    expansion: f32,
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
        let target_width = (DRAFT_MAX_WIDTH as f32)
            .max(row_width)
            .min(max_card_width);
        let start_width = row_width.min(target_width);
        let card_width = start_width + (target_width - start_width) * open;
        let card_height = draft.height.max(0.0).min(max_card_height);
        if open > 0.0 && card_height > 0.0 {
            let card_center_x = card_rect.x as f32 + max_card_width / 2.0;
            let card_x = card_center_x - card_width / 2.0;
            let card_y = match layout.placement {
                DraftPlacement::Above => {
                    card_rect.y as f32 + max_card_height - card_height
                }
                DraftPlacement::Below => card_rect.y as f32,
            };
            let radius = PILL_RADIUS + (CARD_RADIUS - PILL_RADIUS) * open;
            draw_shadow(
                pixmap, card_x, card_y, card_width, card_height, radius, open, scale,
            );
            draw_panel_frame(
                pixmap, card_x, card_y, card_width, card_height, radius, scale,
            );
            let clip = (
                card_x + 1.0,
                card_y + 1.0,
                (card_width - 2.0).max(0.0),
                (card_height - 2.0).max(0.0),
            );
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
        pixmap, pill_x, pill_y, pill_width, pill_height, pill_radius, 1.0, scale,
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

impl App {
    fn output_scale(&self) -> u32 {
        let outputs: Vec<_> = self.output_state.outputs().collect();
        outputs
            .iter()
            .filter_map(|output| self.output_state.info(output))
            .map(|info| info.scale_factor.max(1) as u32)
            .max()
            .unwrap_or(1)
            .clamp(1, MAX_BUFFER_SCALE)
    }

    fn current_output_size(&self) -> Option<(i32, i32)> {
        let entered = self
            .surface_output
            .as_ref()
            .and_then(|output| self.output_state.info(output))
            .and_then(|info| info.logical_size);
        let fallback = self
            .output_state
            .outputs()
            .filter_map(|output| self.output_state.info(&output))
            .filter_map(|info| info.logical_size)
            .find(|(width, height)| *width > 0 && *height > 0);
        Some(resolve_output_size(entered, fallback))
    }

    fn apply_layer_layout(&self, qh: &QueueHandle<Self>) {
        self._layer.set_anchor(Anchor::TOP | Anchor::LEFT);
        self._layer
            .set_size(self.layout.surface_size.0, self.layout.surface_size.1);
        self._layer.set_margin(
            self.layout.surface_pos.1,
            0,
            0,
            self.layout.surface_pos.0,
        );
        let region = self.compositor.create_region(qh, ());
        let hit = self.layout.hit_rect;
        region.add(hit.x, hit.y, hit.width, hit.height);
        self._layer.set_input_region(Some(&region));
        region.destroy();
    }

    fn sync_layout(&mut self, qh: &QueueHandle<Self>, now: Instant) -> bool {
        let output_size = self.current_output_size().unwrap_or(self.output_size);
        let row_width = inline_row_width(&self.fonts.ui, &self.panel.items);
        let stable_size = stable_handle_size(row_width);
        let anchor = resolve_anchor(
            self.anchor_explicit.then_some(self.preferred_anchor),
            stable_size,
            output_size,
        );
        self.anchor = anchor;
        self.output_size = output_size;
        let expansion = self.form_anim.expansion(now);
        let draft_visible = self.anim.is_visible(now);
        let reserve_card = draft_card_reserved(self.reserve_draft, self.form, draft_visible);
        let layout = layout_overlay_animated(
            anchor,
            output_size,
            self.form,
            row_width,
            reserve_card,
            expansion,
        );
        if layout == self.layout {
            return false;
        }
        self.layout = layout;
        self.width = layout.surface_size.0;
        self.height = layout.surface_size.1;
        self.apply_layer_layout(qh);
        true
    }

    fn save_anchor(&self) {
        if let Some(path) = &self.position_path {
            if let Err(error) = save_position(path, self.preferred_anchor) {
                eprintln!("sttpipe overlay: failed to save position: {error}");
            }
        }
    }

    fn ensure_relative_pointer(&mut self, qh: &QueueHandle<Self>) {
        self.teardown_relative_pointer();
        let relative = match (&self.relative_pointer_manager, &self.pointer) {
            (Some(manager), Some(pointer)) => {
                Some(manager.get_relative_pointer(pointer, qh, ()))
            }
            _ => None,
        };
        self.relative_pointer = relative;
    }

    fn teardown_relative_pointer(&mut self) {
        if let Some(relative) = self.relative_pointer.take() {
            relative.destroy();
        }
    }

    fn finish_drag(&mut self) -> bool {
        finish_active_drag(
            &mut self.drag,
            &mut self.anchor,
            &mut self.preferred_anchor,
            &mut self.anchor_explicit,
        )
        .is_some()
    }

    fn pointer_left(&mut self) {
        if self.drag.is_some() {
            self.debug_drag("focus-lost", Instant::now());
        }
        let saved = clear_pointer_interaction(
            &mut self.drag,
            &mut self.pointer_focused,
            &mut self.pointer_pos,
            &mut self.anchor,
            &mut self.preferred_anchor,
            &mut self.anchor_explicit,
        );
        if saved.is_some() {
            self.save_anchor();
        }
    }

    fn pointer_capability_lost(&mut self) {
        if self.drag.is_some() {
            self.debug_drag("capability-lost", Instant::now());
        }
        let saved = clear_pointer_interaction(
            &mut self.drag,
            &mut self.pointer_focused,
            &mut self.pointer_pos,
            &mut self.anchor,
            &mut self.preferred_anchor,
            &mut self.anchor_explicit,
        );
        if saved.is_some() {
            self.save_anchor();
        }
        self.teardown_relative_pointer();
    }

    fn pointer_pressed(&mut self, button: u32) {
        if button != BTN_LEFT || self.drag.is_some() {
            return;
        }
        if self.layout.hit_rect.contains(self.pointer_pos) {
            let mode = drag_mode(self.relative_pointer.is_some());
            self.drag = Some(DragState::begin(
                self.pointer_pos,
                self.committed_surface_pos,
                self.anchor,
                mode,
            ));
            self.debug_drag("press", Instant::now());
        }
    }

    fn pointer_moved(&mut self, qh: &QueueHandle<Self>) {
        let Some(drag) = self.drag.as_mut() else {
            return;
        };
        let now = Instant::now();
        let handle_size = (self.layout.handle_rect.width, self.layout.handle_rect.height);
        let Some(new_anchor) = apply_absolute_drag_motion(
            drag,
            self.pointer_pos,
            self.committed_surface_pos,
            handle_size,
            self.output_size,
        ) else {
            // Relative-pointer drags ignore absolute surface motion for the
            // anchor so moving the surface cannot feed back into input.
            return;
        };
        let moved = drag.moved;
        self.debug_drag("motion", now);
        if moved && new_anchor != self.anchor {
            self.anchor = new_anchor;
            self.preferred_anchor = new_anchor;
            self.anchor_explicit = true;
            self.sync_layout(qh, now);
            self.needs_redraw = true;
        }
    }

    fn relative_motion(&mut self, qh: &QueueHandle<Self>, dx: f64, dy: f64) {
        let Some(drag) = self.drag.as_mut() else {
            return;
        };
        let now = Instant::now();
        let handle_size = (self.layout.handle_rect.width, self.layout.handle_rect.height);
        let Some(new_anchor) =
            apply_relative_drag_motion(drag, dx, dy, handle_size, self.output_size)
        else {
            return;
        };
        let moved = drag.moved;
        if moved && new_anchor != self.anchor {
            self.anchor = new_anchor;
            self.preferred_anchor = new_anchor;
            self.anchor_explicit = true;
            self.sync_layout(qh, now);
            self.needs_redraw = true;
        }
        self.debug_drag("motion", now);
    }

    fn pointer_released(&mut self, button: u32) {
        if button != BTN_LEFT || self.drag.is_none() {
            return;
        }
        self.debug_drag("release", Instant::now());
        if self.finish_drag() {
            self.save_anchor();
        }
    }

    fn debug_drag(&mut self, event: &str, now: Instant) {
        if !self.debug {
            return;
        }
        if event == "motion" {
            if let Some(last) = self.last_drag_log {
                if now.saturating_duration_since(last) < DRAG_LOG_INTERVAL {
                    return;
                }
            }
        }
        self.last_drag_log = Some(now);
        let (mode, relative_dx, relative_dy) = match &self.drag {
            Some(drag) => (
                match drag.mode {
                    DragMode::Relative => "relative",
                    DragMode::Absolute => "fallback-absolute",
                },
                drag.relative_dx,
                drag.relative_dy,
            ),
            None => ("none", 0.0, 0.0),
        };
        eprintln!(
            "sttpipe overlay: drag {event} mode={mode} relative_delta=({:.2},{:.2}) pointer_local=({:.2},{:.2}) committed_surface_pos=({},{}) anchor=({},{}) output_logical={}x{} scale={}",
            relative_dx,
            relative_dy,
            self.pointer_pos.0,
            self.pointer_pos.1,
            self.committed_surface_pos.0,
            self.committed_surface_pos.1,
            self.anchor.0,
            self.anchor.1,
            self.output_size.0,
            self.output_size.1,
            self.output_scale(),
        );
    }

    fn draw(&mut self, _qh: &QueueHandle<Self>, now: Instant) -> Result<(), String> {
        let scale = self.output_scale();
        if self.surface.version() >= 3 {
            self.surface.set_buffer_scale(scale as i32);
        }
        let scale_f = scale as f32;
        let width = self.width.max(1) * scale;
        let height = self.height.max(1) * scale;
        let mut pixmap =
            Pixmap::new(width, height).ok_or_else(|| "failed to allocate overlay pixmap".to_string())?;
        let layout = self
            .shown_draft
            .as_ref()
            .filter(|_| self.anim.is_visible(now))
            .map(|draft| {
                let max_width = DRAFT_MAX_WIDTH as f32 - SIDE_PADDING * 2.0;
                draft_layout(&self.fonts.draft, draft, max_width)
            });
        let draft = layout.as_ref().map(|layout| DraftRender {
            layout,
            open: self.anim.open_fraction(now),
            height: self.anim.height(now),
            text_alpha: self.anim.text_alpha(now),
        });
        let expansion = self.form_anim.expansion(now);
        render_overlay(
            &mut pixmap,
            &self.fonts,
            &self.panel,
            draft.as_ref(),
            self.form,
            &self.layout,
            scale_f,
            expansion,
        );
        let stride = (width * 4) as i32;
        let (buffer, canvas) = self
            .pool
            .create_buffer(
                width as i32,
                height as i32,
                stride,
                wl_shm::Format::Argb8888,
            )
            .map_err(|error| format!("failed to allocate overlay buffer: {error}"))?;
        let source = pixmap.data();
        let length = source.len().min(canvas.len());
        for (src, dst) in source[..length]
            .chunks_exact(4)
            .zip(canvas[..length].chunks_exact_mut(4))
        {
            if cfg!(target_endian = "little") {
                dst[0] = src[2];
                dst[1] = src[1];
                dst[2] = src[0];
                dst[3] = src[3];
            } else {
                dst[0] = src[3];
                dst[1] = src[0];
                dst[2] = src[1];
                dst[3] = src[2];
            }
        }
        buffer
            .attach_to(&self.surface)
            .map_err(|error| format!("failed to attach overlay buffer: {error}"))?;
        self.surface.damage(0, 0, width as i32, height as i32);
        self.surface.commit();
        self.committed_surface_pos = self.layout.surface_pos;
        Ok(())
    }
}

pub fn run(config: &Config) -> Result<(), String> {
    let debug = std::env::var_os("STTPIPE_OVERLAY_DEBUG").is_some();
    let selected = parse_overlay_items(&config.overlay_items);
    for skipped in &selected.skipped {
        eprintln!("sttpipe overlay: ignoring unknown overlay item: {skipped}");
    }
    let items = selected.items;
    debug_log(debug, &format!("starting with {} items", items.len()));

    let conn = Connection::connect_to_env()
        .map_err(|error| format!("cannot connect to Wayland display: {error}"))?;
    let (globals, mut event_queue) = registry_queue_init::<App>(&conn)
        .map_err(|error| format!("failed to initialize Wayland registry: {error}"))?;
    let qh = event_queue.handle();

    let compositor: wl_compositor::WlCompositor = globals
        .bind(&qh, 1..=4, GlobalData)
        .map_err(|error| format!("Wayland compositor is unavailable: {error}"))?;
    let shm = Shm::bind(&globals, &qh)
        .map_err(|error| format!("Wayland shared memory is unavailable: {error}"))?;
    let layer_shell = LayerShell::bind(&globals, &qh)
        .map_err(|error| format!("Wayland layer shell (wlr-layer-shell) is unavailable: {error}"))?;
    let output_state = OutputState::new(&globals, &qh);
    let seat: Option<wl_seat::WlSeat> = globals.bind(&qh, 1..=8, GlobalData).ok();
    let relative_pointer_manager: Option<zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1> =
        globals.bind(&qh, 1..=1, GlobalData).ok();
    debug_log(
        debug,
        if relative_pointer_manager.is_some() {
            "relative pointer manager bound"
        } else {
            "relative pointer manager unavailable; using absolute drag fallback"
        },
    );
    debug_log(debug, "Wayland globals bound");

    let surface = compositor.create_surface(&qh, ());
    let layer = layer_shell.create_layer_surface(
        &qh,
        surface.clone(),
        Layer::Overlay,
        Some("sttpipe-overlay"),
        None,
    );
    let fonts = OverlayFonts::load()?;
    let reserve_draft = items
        .iter()
        .any(|item| matches!(item, OverlayItem::Draft));
    let snapshot = OverlaySnapshot::offline();
    let panel = build_panel(&snapshot, &items);
    let form = overlay_form(&snapshot, &panel);
    let row_width = inline_row_width(&fonts.ui, &panel.items);
    let initial_output = resolve_output_size(
        None,
        output_state
            .outputs()
            .filter_map(|output| output_state.info(&output))
            .filter_map(|info| info.logical_size)
            .find(|(width, height)| *width > 0 && *height > 0),
    );
    let position_path = position_file_path();
    let saved = position_path.as_deref().and_then(load_position);
    let anchor_explicit = saved.is_some();
    let stable_size = stable_handle_size(row_width);
    let preferred_anchor =
        saved.unwrap_or_else(|| resolve_anchor(None, stable_size, initial_output));
    let anchor = resolve_anchor(
        anchor_explicit.then_some(preferred_anchor),
        stable_size,
        initial_output,
    );
    let layout = layout_overlay(
        anchor,
        initial_output,
        form,
        row_width,
        draft_card_reserved(reserve_draft, form, false),
    );
    let width = layout.surface_size.0;
    let height = layout.surface_size.1;
    layer.set_anchor(Anchor::TOP | Anchor::LEFT);
    layer.set_size(width, height);
    layer.set_margin(layout.surface_pos.1, 0, 0, layout.surface_pos.0);
    layer.set_exclusive_zone(0);
    layer.set_keyboard_interactivity(KeyboardInteractivity::None);
    let region = compositor.create_region(&qh, ());
    let hit = layout.hit_rect;
    region.add(hit.x, hit.y, hit.width, hit.height);
    layer.set_input_region(Some(&region));
    region.destroy();
    layer.wl_surface().commit();
    debug_log(debug, "layer surface created");

    let pool = SlotPool::new(
        (width as usize * height as usize * 4 * MAX_BUFFER_SCALE as usize) * 2,
        &shm,
    )
    .map_err(|error| format!("failed to allocate Wayland shared memory pool: {error}"))?;
    let mut app = App {
        shm,
        _layer_shell: layer_shell,
        compositor,
        output_state,
        surface_output: None,
        pool,
        surface,
        _layer: layer,
        fonts,
        reserve_draft,
        items,
        snapshot,
        panel,
        form,
        form_anim: FormAnimation::new(form == OverlayForm::Pill),
        anim: DraftAnimation::new(),
        draft_gate: DraftGate::default(),
        shown_draft: None,
        width,
        height,
        configured: false,
        needs_redraw: false,
        next_frame: None,
        closed: false,
        _seat: seat,
        pointer: None,
        relative_pointer_manager,
        relative_pointer: None,
        pointer_focused: false,
        pointer_pos: (0.0, 0.0),
        drag: None,
        preferred_anchor,
        anchor,
        anchor_explicit,
        output_size: initial_output,
        layout,
        committed_surface_pos: layout.surface_pos,
        position_path,
        debug,
        last_drag_log: None,
    };

    let mut next_poll = Instant::now();
    loop {
        event_queue
            .flush()
            .map_err(|error| format!("Wayland flush failed: {error}"))?;
        event_queue
            .dispatch_pending(&mut app)
            .map_err(|error| format!("Wayland dispatch failed: {error}"))?;
        if app.closed {
            debug_log(debug, "layer surface closed");
            return Ok(());
        }

        let now = Instant::now();
        if now >= next_poll {
            let fetched = fetch_snapshot(&config.socket_path, POLL_TIMEOUT);
            if fetched != app.snapshot {
                debug_log(
                    debug,
                    &format!(
                        "snapshot connected={} state={} tag={:?} level={:.3}",
                        fetched.connected, fetched.state, fetched.tag, fetched.input_level
                    ),
                );
                let panel = build_panel(&fetched, &app.items);
                let form = overlay_form(&fetched, &panel);
                app.form_anim.update(form == OverlayForm::Pill, now);
                let recording = fetched.connected && fetched.state == "recording";
                let has_content = panel.draft.is_some();
                let present = app.draft_gate.update(recording, has_content);
                if present {
                    let draft = panel.draft.clone().unwrap_or_default();
                    let max_width = DRAFT_MAX_WIDTH as f32 - SIDE_PADDING * 2.0;
                    let layout = draft_layout(&app.fonts.draft, &draft, max_width);
                    let target_height = draft_box_height(layout.lines.len().max(1));
                    app.shown_draft = Some(draft);
                    app.anim.update(true, target_height, now);
                } else if app.shown_draft.is_some() {
                    app.anim.update(false, 0.0, now);
                }
                app.next_frame = (app.anim.is_animating(now)
                    || app.form_anim.is_animating(now))
                .then_some(now + FRAME_INTERVAL);
                app.panel = panel;
                app.form = form;
                app.snapshot = fetched;
                app.sync_layout(&qh, now);
                app.needs_redraw = true;
            }
            next_poll = now + POLL_INTERVAL;
        }

        if let Some(frame_at) = app.next_frame {
            if now >= frame_at {
                app.needs_redraw = true;
                app.next_frame = (app.anim.is_animating(now)
                    || app.form_anim.is_animating(now))
                .then_some(now + FRAME_INTERVAL);
            }
        }

        let draw_now = Instant::now();
        if app.sync_layout(&qh, draw_now) {
            app.needs_redraw = true;
        }

        if app.configured && app.needs_redraw {
            let visible = app.anim.is_visible(draw_now);
            app.draw(&qh, draw_now)?;
            app.needs_redraw = false;
            if !visible {
                app.shown_draft = None;
            }
        }

        let deadline = app.next_frame.map_or(next_poll, |frame| next_poll.min(frame));
        let timeout = deadline.saturating_duration_since(Instant::now());
        let timeout_ms = timeout.as_millis().min(POLL_INTERVAL.as_millis()) as i32;

        if let Some(guard) = event_queue.prepare_read() {
            let fd = guard.connection_fd().as_raw_fd();
            let mut pollfd = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let ready = unsafe { libc::poll(&mut pollfd, 1, timeout_ms) };
            if ready > 0 && (pollfd.revents & libc::POLLIN) != 0 {
                guard
                    .read()
                    .map_err(|error| format!("Wayland read failed: {error}"))?;
            } else {
                drop(guard);
            }
        } else if timeout_ms > 0 {
            std::thread::sleep(Duration::from_millis(timeout_ms as u64));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::anim::item_reveal_start;
    use crate::overlay::model::{build_panel, parse_overlay_items, snapshot_from_reply};
    use serde_json::json;

    fn pixel(pixmap: &Pixmap, x: u32, y: u32) -> [u8; 4] {
        let index = ((y * pixmap.width() + x) * 4) as usize;
        let data = pixmap.data();
        [data[index], data[index + 1], data[index + 2], data[index + 3]]
    }

    fn test_layout(row_width: f32, reserve_card: bool) -> OverlayLayout {
        layout_overlay(
            (100, 100),
            (4000, 4000),
            OverlayForm::Pill,
            row_width,
            reserve_card,
        )
    }

    fn assert_layout_within_output(layout: &OverlayLayout) {
        let (output_width, output_height) = layout.output_size;
        assert!(layout.surface_pos.0 >= 0);
        assert!(layout.surface_pos.1 >= 0);
        assert!(
            layout.surface_pos.0 + layout.surface_size.0 as i32 <= output_width,
            "surface overflows output horizontally: {layout:?}"
        );
        assert!(
            layout.surface_pos.1 + layout.surface_size.1 as i32 <= output_height,
            "surface overflows output vertically: {layout:?}"
        );
        assert_eq!(
            (
                layout.surface_pos.0 + layout.handle_rect.x + layout.handle_rect.width / 2,
                layout.surface_pos.1 + layout.handle_rect.y + layout.handle_rect.height / 2,
            ),
            layout.anchor
        );
        assert_eq!(layout.hit_rect, layout.handle_rect);
        for rect in [Some(layout.handle_rect), layout.card_rect]
            .into_iter()
            .flatten()
        {
            assert!(rect.x >= 0 && rect.y >= 0);
            assert!(rect.x + rect.width <= layout.surface_size.0 as i32);
            assert!(rect.y + rect.height <= layout.surface_size.1 as i32);
        }
    }

    #[test]
    fn indicator_dots_scale_with_output_scale() {
        let fonts = OverlayFonts::load().unwrap();
        let snapshot = snapshot_from_reply(&json!({
            "ok": true,
            "state": "recording",
            "tag": "prose",
            "input_level": 0.5,
            "display": {"silence.speaking": {"type": "light", "on": true}}
        }));
        assert!(snapshot.connected);
        let items = parse_overlay_items(&[
            "state".to_string(),
            "tag".to_string(),
            "silence.speaking".to_string(),
        ])
        .items;
        let panel = build_panel(&snapshot, &items);
        let row_width = inline_row_width(&fonts.ui, &panel.items);
        let layout = test_layout(row_width, false);
        let (width, height) = layout.surface_size;
        let scale = 2.0_f32;
        let mut pixmap = Pixmap::new(width * 2, height * 2).unwrap();
        render_overlay(
            &mut pixmap,
            &fonts,
            &panel,
            None,
            OverlayForm::Pill,
            &layout,
            scale,
            1.0,
        );

        let pill_x = layout.handle_rect.x as f32;
        let dot_y =
            ((layout.handle_rect.y as f32 + layout.handle_rect.height as f32 / 2.0) * scale)
                as u32;
        let recording_x =
            ((pill_x + SIDE_PADDING + DOT_DIAMETER / 2.0) * scale) as u32;
        let recording = pixel(&pixmap, recording_x, dot_y);
        assert!(
            recording[0] > 200 && recording[1] < 160 && recording[2] < 160,
            "recording dot should be red at its scaled position: {recording:?}"
        );

        let corner = pixel(&pixmap, 0, 0);
        assert_eq!(corner[3], 0, "envelope corner must stay transparent: {corner:?}");

        let state_width = inline_item_width(&fonts.ui, &panel.items[0]);
        let tag_width = inline_item_width(&fonts.ui, &panel.items[1]);
        let light_center = SIDE_PADDING
            + state_width
            + INLINE_GAP
            + tag_width
            + INLINE_GAP
            + DOT_DIAMETER / 2.0;
        let light_x = ((pill_x + light_center) * scale) as u32;
        let speech = pixel(&pixmap, light_x, dot_y);
        assert!(
            speech[1] > 180 && speech[0] < 160,
            "speech light should be green: {speech:?}"
        );
    }

    #[test]
    fn collapsed_dot_has_dark_background_and_gray_inner_dot() {
        let fonts = OverlayFonts::load().unwrap();
        let snapshot = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": null,
            "input_level": 0.0,
            "display": {}
        }));
        let items = parse_overlay_items(&["state".to_string()]).items;
        let panel = build_panel(&snapshot, &items);
        let row_width = inline_row_width(&fonts.ui, &panel.items);
        let layout = layout_overlay(
            (100, 100),
            (4000, 4000),
            OverlayForm::Dot,
            row_width,
            false,
        );
        assert_eq!(layout.handle_rect.width, HANDLE_HIT_SIZE);
        let (width, height) = layout.surface_size;
        let mut pixmap = Pixmap::new(width, height).unwrap();
        render_overlay(
            &mut pixmap,
            &fonts,
            &panel,
            None,
            OverlayForm::Dot,
            &layout,
            1.0,
            0.0,
        );
        let cx = (layout.handle_rect.x + layout.handle_rect.width / 2) as u32;
        let cy = (layout.handle_rect.y + layout.handle_rect.height / 2) as u32;
        let center = pixel(&pixmap, cx, cy);
        assert!(
            center[0] > 80
                && center[0] < 140
                && center[1] > 90
                && center[1] < 140
                && center[2] > 100
                && center[2] < 160
                && center[3] > 240,
            "inner dot should be opaque gray: {center:?}"
        );
        let ring = pixel(&pixmap, cx + 7, cy);
        assert!(
            ring[0] < 60 && ring[1] < 60 && ring[2] < 60 && ring[3] > 200,
            "dot background should be opaque dark pill colour: {ring:?}"
        );
    }

    #[test]
    fn collapsed_dot_inner_dot_stays_concentric_with_background() {
        let fonts = OverlayFonts::load().unwrap();
        let panel = PanelModel {
            style: "idle".to_string(),
            items: vec![InlineItem::State {
                text: String::new(),
                style: "idle".to_string(),
            }],
            draft: None,
        };
        let row_width = inline_row_width(&fonts.ui, &panel.items);
        let output = (1280, 800);
        let cases = [
            (0.0_f32, 1.0_f32, (120, 100)),
            (0.0_f32, 2.0_f32, (301, 181)),
            (0.5_f32, 1.0_f32, (400, 220)),
            (0.5_f32, 2.0_f32, (401, 221)),
        ];
        for (expansion, scale, anchor) in cases {
            let layout = layout_overlay_animated(
                anchor,
                output,
                OverlayForm::Pill,
                row_width,
                false,
                expansion,
            );
            let (width, height) = layout.surface_size;
            let mut pixmap = Pixmap::new(
                (width as f32 * scale) as u32,
                (height as f32 * scale) as u32,
            )
            .unwrap();
            render_overlay(
                &mut pixmap,
                &fonts,
                &panel,
                None,
                OverlayForm::Pill,
                &layout,
                scale,
                expansion,
            );
            let handle_x = layout.handle_rect.x as f32;
            let handle_y = layout.handle_rect.y as f32;
            let handle_w = layout.handle_rect.width as f32;
            let handle_h = layout.handle_rect.height as f32;
            let x0 = (handle_x * scale).floor().max(0.0) as u32;
            let y0 = (handle_y * scale).floor().max(0.0) as u32;
            let x1 = ((handle_x + handle_w) * scale).ceil() as u32;
            let y1 = ((handle_y + handle_h) * scale).ceil() as u32;
            let mut bounds: Option<(u32, u32, u32, u32)> = None;
            for y in y0..y1.min(pixmap.height()) {
                for x in x0..x1.min(pixmap.width()) {
                    let p = pixel(&pixmap, x, y);
                    let is_inner_dot = p[3] > 200
                        && p[0] > 70
                        && p[0] < 170
                        && p[1] > 75
                        && p[1] < 170
                        && p[2] > 85
                        && p[2] < 190;
                    if is_inner_dot {
                        bounds = Some(match bounds {
                            Some((min_x, min_y, max_x, max_y)) => {
                                (min_x.min(x), min_y.min(y), max_x.max(x), max_y.max(y))
                            }
                            None => (x, y, x, y),
                        });
                    }
                }
            }
            let (min_x, min_y, max_x, max_y) =
                bounds.unwrap_or_else(|| panic!("no inner dot found at expansion {expansion}"));
            let observed_cx = (min_x as f32 + max_x as f32 + 1.0) / 2.0;
            let observed_cy = (min_y as f32 + max_y as f32 + 1.0) / 2.0;
            let expected_cx = (handle_x + handle_w / 2.0) * scale;
            let expected_cy = (handle_y + handle_h / 2.0) * scale;
            assert!(
                (observed_cx - expected_cx).abs() <= 1.0,
                "inner dot not horizontally centred at expansion {expansion} scale {scale}: \
                 observed {observed_cx}, expected {expected_cx} \
                 (bounds {min_x}..={max_x}, {min_y}..={max_y})"
            );
            assert!(
                (observed_cy - expected_cy).abs() <= 1.0,
                "inner dot not vertically centred at expansion {expansion} scale {scale}: \
                 observed {observed_cy}, expected {expected_cy} \
                 (bounds {min_x}..={max_x}, {min_y}..={max_y})"
            );
            let top_extent = expected_cy - min_y as f32;
            let bottom_extent = max_y as f32 + 1.0 - expected_cy;
            assert!(
                (top_extent - bottom_extent).abs() <= 1.0,
                "inner dot vertical extents asymmetric at expansion {expansion} scale {scale}: \
                 top {top_extent}, bottom {bottom_extent}"
            );
        }
    }

    #[test]
    fn collapsed_dot_colours_and_scales_around_anchor() {
        let fonts = OverlayFonts::load().unwrap();
        let cases: [(&str, [u8; 3]); 3] = [
            ("recording", [248, 113, 113]),
            ("error", [251, 191, 36]),
            ("offline", [251, 191, 36]),
        ];
        let anchor = (300, 180);
        let scale = 2.0_f32;
        for (style, expected) in cases {
            let panel = PanelModel {
                style: style.to_string(),
                items: vec![InlineItem::State {
                    text: String::new(),
                    style: style.to_string(),
                }],
                draft: None,
            };
            let row_width = inline_row_width(&fonts.ui, &panel.items);
            let layout = layout_overlay(
                anchor,
                (1280, 800),
                OverlayForm::Dot,
                row_width,
                false,
            );
            let (width, height) = layout.surface_size;
            let mut pixmap = Pixmap::new(width * 2, height * 2).unwrap();
            render_overlay(
                &mut pixmap,
                &fonts,
                &panel,
                None,
                OverlayForm::Dot,
                &layout,
                scale,
                0.0,
            );
            let cx = ((layout.handle_rect.x as f32
                + layout.handle_rect.width as f32 / 2.0)
                * scale)
                .round() as u32;
            let cy = ((layout.handle_rect.y as f32
                + layout.handle_rect.height as f32 / 2.0)
                * scale)
                .round() as u32;
            let center = pixel(&pixmap, cx, cy);
            for channel in 0..3 {
                assert!(
                    (center[channel] as i32 - expected[channel] as i32).abs() <= 3,
                    "style {style} inner colour mismatch: {center:?}"
                );
            }
            assert!(center[3] > 240, "style {style} inner dot not opaque");
            let ring_offset = (7.0 * scale).round() as i32;
            for (dx, dy) in [
                (-ring_offset, 0),
                (ring_offset, 0),
                (0, -ring_offset),
                (0, ring_offset),
            ] {
                let ring = pixel(
                    &pixmap,
                    (cx as i32 + dx) as u32,
                    (cy as i32 + dy) as u32,
                );
                assert!(
                    ring[0] < 60 && ring[1] < 60 && ring[2] < 60 && ring[3] > 200,
                    "style {style} dark ring missing at ({dx},{dy}): {ring:?}"
                );
            }
            let screen_cx = layout.surface_pos.0 as f32 + cx as f32 / scale;
            let screen_cy = layout.surface_pos.1 as f32 + cy as f32 / scale;
            assert!(
                (screen_cx - anchor.0 as f32).abs() <= 0.75
                    && (screen_cy - anchor.1 as f32).abs() <= 0.75,
                "style {style} dot not centred on anchor: ({screen_cx},{screen_cy})"
            );
        }
    }

    fn reveal_onset_time(role: RevealRole, now: Instant) -> Instant {
        let mut form = FormAnimation::new(false);
        form.update(true, now);
        for step in 1..=240_000u64 {
            let t = now + Duration::from_micros(step * 10);
            if item_reveal_progress(form.expansion(t), role) > 1e-6 {
                return t;
            }
        }
        panic!("item with role {role:?} never started revealing");
    }

    fn draft_text_onset_time(now: Instant) -> Instant {
        let mut draft = DraftAnimation::new();
        draft.update(true, 80.0, now);
        for step in 1..=240_000u64 {
            let t = now + Duration::from_micros(step * 10);
            if draft.text_alpha(t) > 1e-6 {
                return t;
            }
        }
        panic!("draft text never started fading in");
    }

    #[test]
    fn item_reveal_never_lets_later_items_lead_and_reverses_on_close() {
        let snapshot = snapshot_from_reply(&json!({
            "ok": true,
            "state": "recording",
            "tag": "prose",
            "input_level": 0.5,
            "display": {"silence.speaking": {"type": "light", "on": true}}
        }));
        assert!(snapshot.connected);
        let items = parse_overlay_items(&[
            "state".to_string(),
            "tag".to_string(),
            "silence.speaking".to_string(),
        ])
        .items;
        let panel = build_panel(&snapshot, &items);
        assert_eq!(panel.items.len(), 3);
        assert!(matches!(
            panel.items.last(),
            Some(InlineItem::Plugin {
                primitive: DisplayPrimitive::Light(_),
                ..
            })
        ));
        let roles = inline_item_reveal_roles(&panel.items);
        assert_eq!(
            roles,
            vec![
                RevealRole::State,
                RevealRole::Tag,
                RevealRole::Display(0)
            ]
        );
        let progress = |expansion: f32| -> Vec<f32> {
            panel
                .items
                .iter()
                .enumerate()
                .map(|(index, _)| item_reveal_progress(expansion, roles[index]))
                .collect()
        };
        let mut saw_strict_order = false;
        for step in 0..=100 {
            let expansion = step as f32 / 100.0;
            let p = progress(expansion);
            for index in 1..p.len() {
                assert!(
                    p[index] <= p[index - 1] + 1e-6,
                    "later item led earlier item at expansion {expansion}: {p:?}"
                );
            }
            if p[0] > p[1] + 0.01 && p[1] > p[2] + 0.01 {
                saw_strict_order = true;
            }
        }
        assert!(saw_strict_order, "items should reveal with a strict stagger");

        // Closing walks expansion back down; the silence light retracts before
        // the earlier state text reappears.
        let closing = progress(0.2);
        assert!(
            closing[0] > 0.0 && closing[2] == 0.0,
            "silence light should retract before state text: {closing:?}"
        );
        let mut onset: Vec<Option<f32>> = vec![None; 3];
        for step in (0..=100).rev() {
            let expansion = step as f32 / 100.0;
            let p = progress(expansion);
            for index in 0..3 {
                if p[index] > 1e-6 {
                    onset[index] = Some(expansion);
                }
            }
        }
        let onset: Vec<f32> = onset.into_iter().map(|value| value.unwrap()).collect();
        assert!(
            onset[0] < onset[1] && onset[1] < onset[2],
            "close order should reverse open onset: {onset:?}"
        );

        // Explicit roles still put state first and tag second when tag is
        // configured before state.
        let reordered = parse_overlay_items(&[
            "tag".to_string(),
            "state".to_string(),
            "silence.speaking".to_string(),
        ])
        .items;
        let reordered_panel = build_panel(&snapshot, &reordered);
        assert_eq!(
            inline_item_reveal_roles(&reordered_panel.items),
            vec![
                RevealRole::Tag,
                RevealRole::State,
                RevealRole::Display(0)
            ]
        );
    }

    #[test]
    fn reveal_timing_puts_draft_before_plugin_display_items() {
        let snapshot = snapshot_from_reply(&json!({
            "ok": true,
            "state": "recording",
            "tag": "prose",
            "input_level": 0.5,
            "display": {"silence.speaking": {"type": "light", "on": true}}
        }));
        let cases: [(&[&str], usize); 2] = [
            (&["state", "silence.speaking"], 1),
            (&["state", "tag", "silence.speaking"], 2),
        ];
        for (configured, display_index) in cases {
            let configured: Vec<String> = configured.iter().map(|s| s.to_string()).collect();
            let items = parse_overlay_items(&configured).items;
            let panel = build_panel(&snapshot, &items);
            assert!(matches!(
                &panel.items[display_index],
                InlineItem::Plugin {
                    primitive: DisplayPrimitive::Light(_),
                    ..
                }
            ));
            let roles = inline_item_reveal_roles(&panel.items);
            let display_role = roles[display_index];
            let state_role = roles[0];
            assert_eq!(state_role, RevealRole::State);
            let tag_index = panel
                .items
                .iter()
                .position(|item| matches!(item, InlineItem::Tag { .. }));

            let mut display_onset = None;
            for step in 0..=1000 {
                let expansion = step as f32 / 1000.0;
                if item_reveal_progress(expansion, display_role) > 1e-6 {
                    display_onset = Some(expansion);
                    break;
                }
            }
            let display_onset = display_onset.expect("display item should eventually reveal");
            assert!(
                item_reveal_progress(display_onset, state_role) > 0.01,
                "display item led the state/tag text: onset {display_onset}"
            );
            if let Some(tag_index) = tag_index {
                let tag_role = roles[tag_index];
                let tag_onset = (0..=1000)
                    .map(|step| step as f32 / 1000.0)
                    .find(|e| item_reveal_progress(*e, tag_role) > 1e-6)
                    .expect("tag should reveal");
                assert!(
                    tag_onset < display_onset,
                    "tag must reveal before display item: tag {tag_onset}, display {display_onset}"
                );
            }
            assert_eq!(
                item_reveal_progress(display_onset * 0.5, display_role),
                0.0,
                "display item should have zero progress early in open"
            );

            let now = Instant::now();
            let mut form = FormAnimation::new(false);
            form.update(true, now);
            let mut draft = DraftAnimation::new();
            draft.update(true, 80.0, now);
            let mut state_on = None;
            let mut tag_on = None;
            let mut draft_on = None;
            let mut display_on = None;
            let mut display_before_draft = false;
            for step in 1..=240_000u64 {
                let t = now + Duration::from_micros(step * 10);
                let expansion = form.expansion(t);
                let state_progress = item_reveal_progress(expansion, state_role);
                let display_progress = item_reveal_progress(expansion, display_role);
                let draft_alpha = draft.text_alpha(t);
                if state_on.is_none() && state_progress > 1e-6 {
                    state_on = Some(t);
                }
                if tag_on.is_none() {
                    if let Some(tag_index) = tag_index {
                        let tag_progress = item_reveal_progress(expansion, roles[tag_index]);
                        if tag_progress > 1e-6 {
                            tag_on = Some(t);
                        }
                    }
                }
                if draft_on.is_none() && draft_alpha > 1e-6 {
                    draft_on = Some(t);
                }
                if display_on.is_none() && display_progress > 1e-6 {
                    display_on = Some(t);
                    display_before_draft = draft_alpha <= 1e-6;
                    break;
                }
            }
            let state_on = state_on.expect("state should start");
            let draft_on = draft_on.expect("draft text should start");
            let display_on = display_on.expect("display item should start");
            assert!(!display_before_draft, "display item began before draft text");
            assert!(
                draft_on > state_on,
                "draft text should start after state text: state {state_on:?}, draft {draft_on:?}"
            );
            assert!(
                display_on > draft_on,
                "display item should start after draft text: draft {draft_on:?}, display {display_on:?}"
            );
            if let Some(tag_on) = tag_on {
                assert!(
                    tag_on > state_on && tag_on < draft_on,
                    "tag should start between state and draft text: \
                     state {state_on:?}, tag {tag_on:?}, draft {draft_on:?}"
                );
            }
        }
    }

    #[test]
    fn reveal_roles_follow_item_kind_not_rank_count() {
        let snapshot = snapshot_from_reply(&json!({
            "ok": true,
            "state": "recording",
            "tag": "prose",
            "input_level": 0.5,
            "display": {
                "silence.speaking": {"type": "light", "on": true},
                "demo.text": {"type": "text", "text": "hi"}
            },
            "draft": {"text": "hello", "preview": ""}
        }));
        assert!(snapshot.connected);

        // State + tag with a draft: tag keeps its own early role rather than
        // being mistaken for a display item because there are only two items.
        let state_tag_items = parse_overlay_items(&[
            "state".to_string(),
            "tag".to_string(),
            "draft".to_string(),
        ])
        .items;
        let state_tag = build_panel(&snapshot, &state_tag_items);
        assert_eq!(state_tag.items.len(), 2);
        assert!(state_tag.draft.is_some());
        let roles = inline_item_reveal_roles(&state_tag.items);
        assert_eq!(roles, vec![RevealRole::State, RevealRole::Tag]);
        assert_eq!(item_reveal_start(roles[0]), 0.04);
        assert_eq!(item_reveal_start(roles[1]), 0.06);
        let now = Instant::now();
        let state_on = reveal_onset_time(roles[0], now);
        let tag_on = reveal_onset_time(roles[1], now);
        let draft_on = draft_text_onset_time(now);
        assert!(state_on < tag_on && tag_on < draft_on);

        // Two plugins without a tag both use the display threshold, staggered
        // among themselves.
        let no_tag_items = parse_overlay_items(&[
            "state".to_string(),
            "silence.speaking".to_string(),
            "demo.text".to_string(),
        ])
        .items;
        let no_tag = build_panel(&snapshot, &no_tag_items);
        assert_eq!(no_tag.items.len(), 3);
        let roles = inline_item_reveal_roles(&no_tag.items);
        assert_eq!(
            roles,
            vec![
                RevealRole::State,
                RevealRole::Display(0),
                RevealRole::Display(1)
            ]
        );
        assert_eq!(item_reveal_start(roles[1]), 0.22);
        assert_eq!(item_reveal_start(roles[2]), 0.28);
        assert_eq!(item_reveal_progress(0.1, roles[1]), 0.0);
        assert_eq!(item_reveal_progress(0.1, roles[2]), 0.0);
        let now = Instant::now();
        let state_on = reveal_onset_time(roles[0], now);
        let first_plugin_on = reveal_onset_time(roles[1], now);
        let second_plugin_on = reveal_onset_time(roles[2], now);
        let draft_on = draft_text_onset_time(now);
        assert!(state_on < draft_on && draft_on < first_plugin_on);
        assert!(first_plugin_on < second_plugin_on);

        // Plugin-only config (no state or tag) still starts at the display
        // threshold, not at the state/tag thresholds.
        let plugin_only_items = parse_overlay_items(&[
            "silence.speaking".to_string(),
            "demo.text".to_string(),
        ])
        .items;
        let plugin_only = build_panel(&snapshot, &plugin_only_items);
        assert_eq!(plugin_only.items.len(), 2);
        let roles = inline_item_reveal_roles(&plugin_only.items);
        assert_eq!(
            roles,
            vec![RevealRole::Display(0), RevealRole::Display(1)]
        );
        assert_eq!(item_reveal_start(roles[0]), 0.22);
        assert_eq!(item_reveal_start(roles[1]), 0.28);
        assert_eq!(item_reveal_progress(0.1, roles[0]), 0.0);
        assert_eq!(item_reveal_progress(0.2, roles[0]), 0.0);
        let now = Instant::now();
        let first_plugin_on = reveal_onset_time(roles[0], now);
        let second_plugin_on = reveal_onset_time(roles[1], now);
        let draft_on = draft_text_onset_time(now);
        assert!(draft_on < first_plugin_on && first_plugin_on < second_plugin_on);
    }

    #[test]
    fn reveal_close_reverses_order_around_draft() {
        let snapshot = snapshot_from_reply(&json!({
            "ok": true,
            "state": "recording",
            "tag": "prose",
            "input_level": 0.5,
            "display": {"silence.speaking": {"type": "light", "on": true}},
            "draft": {"text": "hello", "preview": ""}
        }));
        let items = parse_overlay_items(&[
            "state".to_string(),
            "tag".to_string(),
            "silence.speaking".to_string(),
            "draft".to_string(),
        ])
        .items;
        let panel = build_panel(&snapshot, &items);
        assert!(panel.draft.is_some());
        let roles = inline_item_reveal_roles(&panel.items);
        assert_eq!(
            roles,
            vec![
                RevealRole::State,
                RevealRole::Tag,
                RevealRole::Display(0)
            ]
        );
        let now = Instant::now();
        let mut form = FormAnimation::new(true);
        let mut draft = DraftAnimation::new();
        draft.update(true, 80.0, now);
        let closed_at = now + Duration::from_millis(300);
        form.update(false, closed_at);
        draft.update(false, 0.0, closed_at);

        let mut display_off = None;
        let mut draft_off = None;
        let mut tag_off = None;
        let mut state_off = None;
        for step in 1..=240_000u64 {
            let t = closed_at + Duration::from_micros(step * 10);
            let expansion = form.expansion(t);
            let display_progress = item_reveal_progress(expansion, roles[2]);
            let tag_progress = item_reveal_progress(expansion, roles[1]);
            let state_progress = item_reveal_progress(expansion, roles[0]);
            let draft_alpha = draft.text_alpha(t);
            if display_off.is_none() && display_progress <= 1e-6 {
                display_off = Some(t);
            }
            if draft_off.is_none() && draft_alpha <= 1e-6 {
                draft_off = Some(t);
            }
            if tag_off.is_none() && tag_progress <= 1e-6 {
                tag_off = Some(t);
            }
            if state_off.is_none() && state_progress <= 1e-6 {
                state_off = Some(t);
            }
            if display_off.is_some()
                && draft_off.is_some()
                && tag_off.is_some()
                && state_off.is_some()
            {
                break;
            }
        }
        let display_off = display_off.expect("display item should retract");
        let draft_off = draft_off.expect("draft text should fade out");
        let tag_off = tag_off.expect("tag should retract");
        let state_off = state_off.expect("state should retract");
        assert!(
            display_off < draft_off,
            "display item should retract before draft text: display {display_off:?}, draft {draft_off:?}"
        );
        assert!(
            draft_off < tag_off && tag_off < state_off,
            "close should reverse state/tag/draft order: \
             draft {draft_off:?}, tag {tag_off:?}, state {state_off:?}"
        );
    }

    #[test]
    fn draft_block_grows_panel_and_render_preview_png() {
        let fonts = OverlayFonts::load().unwrap();
        let items = parse_overlay_items(&[
            "state".to_string(),
            "tag".to_string(),
            "draft".to_string(),
        ])
        .items;
        let snapshot = snapshot_from_reply(&json!({
            "ok": true,
            "state": "recording",
            "tag": "prose",
            "input_level": 0.3,
            "display": {"silence.speaking": {"type": "light", "on": true}},
            "draft": {
                "text": "Hello world, this is the accepted draft so far and it wraps onto another line when long. ",
                "preview": "and this is the committed text",
                "tentative": " with the tentative tail"
            }
        }));
        let panel = build_panel(&snapshot, &items);
        let row_width = inline_row_width(&fonts.ui, &panel.items);
        let overlay_layout = test_layout(row_width, true);
        let (width, height) = overlay_layout.surface_size;
        assert!(width >= DRAFT_MAX_WIDTH);
        assert!(height > ROW_HEIGHT);
        let layout = draft_layout(
            &fonts.draft,
            panel.draft.as_ref().unwrap(),
            DRAFT_MAX_WIDTH as f32 - SIDE_PADDING * 2.0,
        );
        let draft_height = draft_box_height(layout.lines.len().max(1));
        let draft = DraftRender {
            layout: &layout,
            open: 1.0,
            height: draft_height,
            text_alpha: 1.0,
        };
        let mut pixmap = Pixmap::new(width, height).unwrap();
        render_overlay(
            &mut pixmap,
            &fonts,
            &panel,
            Some(&draft),
            OverlayForm::Pill,
            &overlay_layout,
            1.0,
            1.0,
        );
        if let Ok(path) = std::env::var("STTPIPE_PREVIEW_PNG") {
            pixmap.save_png(path).unwrap();
        }

        let empty_recording = snapshot_from_reply(&json!({
            "ok": true,
            "state": "recording",
            "tag": "prose",
            "input_level": 0.3,
            "display": {"silence.speaking": {"type": "light", "on": true}},
            "draft": {"text": "", "preview": ""}
        }));
        let active = build_panel(&empty_recording, &items);
        assert!(active.draft.is_none());

        let row_only = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": "prose",
            "input_level": 0.0,
            "display": {"silence.speaking": {"type": "light", "on": false}},
            "draft": {"text": "", "preview": ""}
        }));
        let collapsed = build_panel(&row_only, &items);
        assert_eq!(collapsed.draft, None);
        let (_, pill_height) = test_layout(row_width, false).surface_size;
        assert!(pill_height < height);
    }

    #[test]
    fn clipped_draft_fade_stays_inside_rounded_card() {
        let fonts = OverlayFonts::load().unwrap();
        let items = parse_overlay_items(&[
            "state".to_string(),
            "tag".to_string(),
            "draft".to_string(),
        ])
        .items;
        let snapshot = snapshot_from_reply(&json!({
            "ok": true,
            "state": "recording",
            "tag": "prose",
            "input_level": 0.3,
            "display": {},
            "draft": {
                "text": "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight",
                "preview": "",
                "tentative": ""
            }
        }));
        let panel = build_panel(&snapshot, &items);
        let row_width = inline_row_width(&fonts.ui, &panel.items);
        let overlay_layout = test_layout(row_width, true);
        let (width, height) = overlay_layout.surface_size;
        let layout = draft_layout(
            &fonts.draft,
            panel.draft.as_ref().unwrap(),
            DRAFT_MAX_WIDTH as f32 - SIDE_PADDING * 2.0,
        );
        assert!(layout.clipped);
        let draft_height = draft_box_height(layout.lines.len().max(1));
        let draft = DraftRender {
            layout: &layout,
            open: 1.0,
            height: draft_height,
            text_alpha: 1.0,
        };
        let mut pixmap = Pixmap::new(width, height).unwrap();
        render_overlay(
            &mut pixmap,
            &fonts,
            &panel,
            Some(&draft),
            OverlayForm::Pill,
            &overlay_layout,
            1.0,
            1.0,
        );
        let card = overlay_layout.card_rect.unwrap();
        let card_x = card.x as u32;
        let card_y = card.y as u32;
        let corner = pixel(&pixmap, card_x + 1, card_y + 1);
        assert!(
            corner[3] < 20,
            "fade must not draw outside the rounded corner: {corner:?}"
        );
    }

    #[test]
    fn draft_gate_opens_on_recording_and_closes_only_after_content_is_cleared() {
        let mut gate = DraftGate::default();
        assert!(gate.update(true, false), "REC opens the empty card");
        assert!(gate.update(true, false), "empty recording keeps it open");
        assert!(gate.update(true, true), "content keeps it open");
        assert!(!gate.update(true, false), "clearing closes it");
        assert!(!gate.update(true, false), "it stays closed while recording empty");
        assert!(gate.update(true, true), "new content reopens it");
        assert!(gate.update(false, true), "an idle draft stays visible");
        assert!(!gate.update(false, false), "idle empty clears the latch");
        assert!(gate.update(true, false), "a new REC opens it again");
    }

    #[test]
    fn empty_recording_card_draws_a_blank_box() {
        let fonts = OverlayFonts::load().unwrap();
        let items = parse_overlay_items(&[
            "state".to_string(),
            "tag".to_string(),
            "draft".to_string(),
        ])
        .items;
        let snapshot = snapshot_from_reply(&json!({
            "ok": true,
            "state": "recording",
            "tag": "prose",
            "input_level": 0.0,
            "display": {}
        }));
        let panel = build_panel(&snapshot, &items);
        assert!(panel.draft.is_none());
        let row_width = inline_row_width(&fonts.ui, &panel.items);
        let overlay_layout = test_layout(row_width, true);
        let (width, height) = overlay_layout.surface_size;
        let mut pixmap = Pixmap::new(width, height).unwrap();
        let layout = DraftLayout {
            lines: Vec::new(),
            clipped: false,
        };
        let draft = DraftRender {
            layout: &layout,
            open: 1.0,
            height: draft_box_height(1),
            text_alpha: 0.0,
        };
        render_overlay(
            &mut pixmap,
            &fonts,
            &panel,
            Some(&draft),
            OverlayForm::Pill,
            &overlay_layout,
            1.0,
            1.0,
        );
        let card = overlay_layout.card_rect.unwrap();
        let card_x = card.x as u32;
        let card_y = card.y as u32;
        let inside = pixel(&pixmap, card_x + 20, card_y + 20);
        assert!(
            inside[3] > 200,
            "an empty recording card should still draw its frame: {inside:?}"
        );
    }

    #[test]
    fn envelope_reserves_card_space_only_for_the_draft_item() {
        let row_width = 160.0;
        let (pill_w, pill_h) = test_layout(row_width, false).surface_size;
        let (draft_w, draft_h) = test_layout(row_width, true).surface_size;
        assert_eq!(pill_w, 160 + ENVELOPE_PAD as u32 * 2);
        assert_eq!(pill_h, ROW_HEIGHT + ENVELOPE_PAD as u32 * 2);
        assert_eq!(draft_w, DRAFT_MAX_WIDTH + ENVELOPE_PAD as u32 * 2);
        assert!(draft_h > pill_h);
        assert!(
            draft_h
                >= (ROW_HEIGHT as f32 + DRAFT_GAP + draft_box_height(DRAFT_MAX_LINES)) as u32
        );
    }

    fn handle_center(layout: &OverlayLayout) -> (i32, i32) {
        (
            layout.surface_pos.0 + layout.handle_rect.x + layout.handle_rect.width / 2,
            layout.surface_pos.1 + layout.handle_rect.y + layout.handle_rect.height / 2,
        )
    }

    #[test]
    fn layout_keeps_handle_anchored_when_form_or_draft_changes() {
        let output = (1280, 800);
        let anchor = (300, 400);
        let dot = layout_overlay(anchor, output, OverlayForm::Dot, 80.0, false);
        assert_eq!(dot.form, OverlayForm::Dot);
        assert_eq!(dot.card_rect, None);
        assert_eq!(dot.anchor, anchor);
        assert_eq!(handle_center(&dot), anchor);
        let pill = layout_overlay(anchor, output, OverlayForm::Pill, 180.0, true);
        assert_eq!(pill.anchor, anchor);
        assert_eq!(handle_center(&pill), anchor);
        let pill_no_draft = layout_overlay(anchor, output, OverlayForm::Pill, 180.0, false);
        assert_eq!(pill_no_draft.anchor, anchor);
        assert_eq!(handle_center(&pill_no_draft), anchor);
        assert!(dot.surface_size != pill.surface_size);
        assert_eq!(dot.handle_rect.width, HANDLE_HIT_SIZE);
        assert_eq!(dot.handle_rect.height, HANDLE_HIT_SIZE);
    }

    #[test]
    fn animated_layout_grows_symmetrically_with_stable_anchor_and_hit_region() {
        let output = (1280, 800);
        let anchor = (640, 300);
        let row_width = 180.0;
        let layouts: Vec<OverlayLayout> = [0.0, 0.25, 0.5, 0.75, 1.0]
            .into_iter()
            .map(|expansion| {
                layout_overlay_animated(
                    anchor,
                    output,
                    OverlayForm::Pill,
                    row_width,
                    true,
                    expansion,
                )
            })
            .collect();
        assert_eq!(layouts[0].handle_rect.width, HANDLE_HIT_SIZE);
        assert_eq!(layouts[4].handle_rect.width, 180);
        let widths: Vec<i32> = layouts
            .iter()
            .map(|layout| layout.handle_rect.width)
            .collect();
        assert!(widths.windows(2).all(|pair| pair[1] > pair[0]), "{widths:?}");
        let heights: Vec<i32> = layouts
            .iter()
            .map(|layout| layout.handle_rect.height)
            .collect();
        assert!(heights.windows(2).all(|pair| pair[1] >= pair[0]), "{heights:?}");
        assert_eq!(heights.first(), Some(&(HANDLE_HIT_SIZE)));
        assert_eq!(heights.last(), Some(&(ROW_HEIGHT as i32)));

        let bare_sizes: Vec<(u32, u32)> = [0.0, 0.5, 1.0]
            .into_iter()
            .map(|expansion| {
                layout_overlay_animated(
                    anchor,
                    output,
                    OverlayForm::Pill,
                    row_width,
                    false,
                    expansion,
                )
                .surface_size
            })
            .collect();
        assert!(bare_sizes.windows(2).all(|pair| pair[1].0 > pair[0].0));

        for layout in &layouts {
            assert_eq!(layout.anchor, anchor);
            assert_eq!(handle_center(layout), anchor);
            assert_eq!(layout.hit_rect, layout.handle_rect);
            assert_layout_within_output(layout);
            if let Some(card) = layout.card_rect {
                assert!(!layout
                    .hit_rect
                    .contains(((card.x + 2) as f64, (card.y + 2) as f64)));
            }
            assert!(layout
                .hit_rect
                .contains(((layout.handle_rect.x + 1) as f64, (layout.handle_rect.y + 1) as f64)));
        }
    }

    #[test]
    fn closing_draft_keeps_card_geometry_after_form_collapses_to_dot() {
        let output = (1280, 800);
        let anchor = (400, 300);
        let row_width = 180.0;
        assert!(draft_card_reserved(true, OverlayForm::Pill, false));
        assert!(draft_card_reserved(true, OverlayForm::Dot, true));
        assert!(!draft_card_reserved(true, OverlayForm::Dot, false));
        assert!(!draft_card_reserved(false, OverlayForm::Pill, true));

        let closing = layout_overlay_animated(
            anchor,
            output,
            OverlayForm::Dot,
            row_width,
            true,
            0.0,
        );
        assert_eq!(closing.form, OverlayForm::Dot);
        assert_eq!(closing.handle_rect.width, HANDLE_HIT_SIZE);
        assert_eq!(closing.hit_rect, closing.handle_rect);
        assert_layout_within_output(&closing);
        assert!(closing.card_rect.is_some());

        let closed = layout_overlay_animated(
            anchor,
            output,
            OverlayForm::Dot,
            row_width,
            false,
            0.0,
        );
        assert_eq!(closed.card_rect, None);
    }

    #[test]
    fn state_dot_and_label_share_row_offset_without_overlap_at_midpoint() {
        let fonts = OverlayFonts::load().unwrap();
        let snapshot = snapshot_from_reply(&json!({
            "ok": true,
            "state": "recording",
            "tag": "a".repeat(40),
            "input_level": 0.5,
            "display": {}
        }));
        let items = parse_overlay_items(&["state".to_string(), "tag".to_string()]).items;
        let panel = build_panel(&snapshot, &items);
        let row_width = inline_row_width(&fonts.ui, &panel.items);
        let output = (1280, 800);
        let anchor = (640, 300);
        let expansion = 0.5;
        let layout = layout_overlay_animated(
            anchor,
            output,
            OverlayForm::Pill,
            row_width,
            false,
            expansion,
        );
        let pill_x = layout.handle_rect.x as f32;
        let handle_center_x = pill_x + layout.handle_rect.width as f32 / 2.0;
        let slot = inline_state_slot_center(&fonts.ui, &panel.items, pill_x).unwrap();
        let offset = animated_row_offset(expansion, handle_center_x, Some(slot));
        let state_start = pill_x + SIDE_PADDING + offset;
        let state_text = match &panel.items[0] {
            InlineItem::State { text, .. } => text.as_str(),
            other => panic!("expected state item, got {other:?}"),
        };
        let state_text_end = state_start
            + DOT_DIAMETER
            + DOT_TEXT_GAP
            + text_width(&fonts.ui, state_text, HEADLINE_FONT_PX);
        let state_width = inline_item_width(&fonts.ui, &panel.items[0]);
        let next_start = state_start + state_width + INLINE_GAP;
        assert!(state_text_end < next_start, "state text overlaps next item");
        assert!(
            (next_start - state_text_end - INLINE_GAP).abs() < 0.01,
            "row slot gap changed: {next_start} - {state_text_end}"
        );

        let centers: Vec<f32> = [0.0, 0.25, 0.5, 0.75, 1.0]
            .into_iter()
            .map(|t| {
                let offset = animated_row_offset(t, handle_center_x, Some(slot));
                slot + offset
            })
            .collect();
        assert_eq!(centers[0], handle_center_x);
        assert_eq!(*centers.last().unwrap(), slot);
        assert!(
            centers.windows(2).all(|pair| pair[1] < pair[0]),
            "dot centres should move monotonically left: {centers:?}"
        );
    }

    #[test]
    fn layout_defaults_top_centre_and_clamps_handle_to_output() {
        let output = (1000, 600);
        let handle = (120, 28);
        let default = clamp_anchor(default_anchor(output, handle), handle, output);
        assert_eq!(
            default,
            (output.0 / 2, OVERLAY_TOP_MARGIN as i32 + handle.1 / 2)
        );

        let clamped = clamp_anchor((-40, -10), handle, output);
        assert_eq!(clamped, (handle.0 / 2, handle.1 / 2));
        let clamped = clamp_anchor((950, 590), handle, output);
        assert_eq!(
            clamped,
            (output.0 - handle.0 / 2, output.1 - handle.1 / 2)
        );

        let layout = layout_overlay((-40, -10), output, OverlayForm::Pill, 120.0, false);
        assert_eq!(layout.anchor, (handle.0 / 2, handle.1 / 2));
        assert_eq!(
            (
                layout.surface_pos.0 + layout.handle_rect.x,
                layout.surface_pos.1 + layout.handle_rect.y,
            ),
            (0, 0)
        );
    }

    #[test]
    fn draft_placement_uses_available_space_above_or_below() {
        let handle = (40, 28);
        let output = (800, 600);
        let card_height = 140;
        assert_eq!(
            draft_placement((100, 300), handle, card_height, output),
            DraftPlacement::Below
        );
        assert_eq!(
            draft_placement((100, 500), handle, card_height, output),
            DraftPlacement::Above
        );
        // Near neither edge: prefer below when both fit, above when below does not.
        assert_eq!(
            draft_placement((100, 180), handle, card_height, output),
            DraftPlacement::Below
        );
        assert_eq!(
            draft_placement((100, 430), handle, card_height, output),
            DraftPlacement::Above
        );
        let below = layout_overlay((100, 300), output, OverlayForm::Pill, 40.0, true);
        assert_eq!(below.placement, DraftPlacement::Below);
        let above = layout_overlay((100, 500), output, OverlayForm::Pill, 40.0, true);
        assert_eq!(above.placement, DraftPlacement::Above);
        assert!(above.card_rect.unwrap().y < above.handle_rect.y);
        assert!(below.card_rect.unwrap().y > below.handle_rect.y);
    }

    #[test]
    fn draft_card_clamps_horizontally_near_output_edges() {
        let output = (1280, 800);
        let row_width = 180.0;
        let left_anchor = (90, 200);
        let left = layout_overlay(left_anchor, output, OverlayForm::Pill, row_width, true);
        assert_eq!(left.anchor, left_anchor);
        assert_layout_within_output(&left);
        let left_card = left.card_rect.unwrap();
        assert_eq!(left.surface_pos.0 + left_card.x, 0);
        assert_eq!(left.hit_rect, left.handle_rect);

        let right_anchor = (1280 - 90, 200);
        let right = layout_overlay(right_anchor, output, OverlayForm::Pill, row_width, true);
        assert_eq!(right.anchor, right_anchor);
        assert_layout_within_output(&right);
        let right_card = right.card_rect.unwrap();
        assert_eq!(
            right.surface_pos.0 + right_card.x + right_card.width,
            1280
        );
        assert_eq!(right.hit_rect, right.handle_rect);

        // With room on both sides the card stays centred on the handle.
        let center = layout_overlay((550, 200), output, OverlayForm::Pill, row_width, true);
        assert_layout_within_output(&center);
        let center_card = center.card_rect.unwrap();
        let card_center = center.surface_pos.0 + center_card.x + center_card.width / 2;
        let handle_center = center.anchor.0;
        assert!((card_center - handle_center).abs() <= 1);
    }

    #[test]
    fn draft_card_clamps_vertically_when_neither_side_fits() {
        let output = (800, 130);
        let row_width = 180.0;

        // Near the top: more space below, capped to that side instead of overlapping.
        let below_anchor = (200, 14);
        let below = layout_overlay(below_anchor, output, OverlayForm::Pill, row_width, true);
        assert_eq!(below.placement, DraftPlacement::Below);
        assert_eq!(below.anchor, below_anchor);
        assert_layout_within_output(&below);
        let card = below.card_rect.unwrap();
        let card_top = below.surface_pos.1 + card.y;
        let card_bottom = card_top + card.height;
        let handle_bottom =
            below.surface_pos.1 + below.handle_rect.y + below.handle_rect.height;
        assert_eq!(card_top, handle_bottom + DRAFT_GAP.ceil() as i32);
        assert_eq!(card_bottom, 130);
        assert!(card_top >= handle_bottom, "card overlaps handle: {below:?}");

        // Near the bottom: more space above, capped to that side.
        let above_anchor = (200, 102);
        let above = layout_overlay(above_anchor, output, OverlayForm::Pill, row_width, true);
        assert_eq!(above.placement, DraftPlacement::Above);
        assert_eq!(above.anchor, above_anchor);
        assert_layout_within_output(&above);
        let card = above.card_rect.unwrap();
        let card_top = above.surface_pos.1 + card.y;
        let card_bottom = card_top + card.height;
        assert_eq!(card_top, 0);
        let handle_top = above.surface_pos.1 + above.handle_rect.y;
        assert!(card_bottom < handle_top, "card overlaps handle: {above:?}");
        assert_eq!(above.hit_rect, above.handle_rect);

        // Too little room on either side: hide the card instead of overlapping.
        let short = layout_overlay((200, 0), (800, 50), OverlayForm::Pill, row_width, true);
        assert_eq!(short.card_rect, None);
        assert_layout_within_output(&short);
        assert_eq!(short.hit_rect, short.handle_rect);
    }

    #[test]
    fn saved_anchor_survives_until_entered_output_is_known() {
        let saved = (2000, 900);
        let handle = (180, 28);
        let first_output = (1280, 800);
        let initial = resolve_anchor(Some(saved), handle, first_output);
        assert_eq!(initial, (1280 - 90, 800 - 14));

        let entered_output = (2560, 1440);
        let actual = resolve_anchor(Some(saved), handle, entered_output);
        assert_eq!(actual, saved);
        assert_eq!(
            resolve_anchor(Some(saved), handle, first_output),
            initial
        );
        assert_eq!(resolve_anchor(Some(saved), handle, entered_output), saved);
    }

    #[test]
    fn selected_entered_output_drives_geometry() {
        let entered = Some((1280, 800));
        let first_output = Some((2560, 1440));
        assert_eq!(resolve_output_size(entered, first_output), (1280, 800));
        assert_eq!(
            resolve_output_size(Some((0, 0)), first_output),
            (2560, 1440)
        );
        assert_eq!(resolve_output_size(None, None), FALLBACK_OUTPUT_SIZE);

        let output_size = resolve_output_size(entered, first_output);
        let layout = layout_overlay(
            (1200, 300),
            output_size,
            OverlayForm::Pill,
            180.0,
            true,
        );
        assert_eq!(layout.output_size, (1280, 800));
        assert_eq!(layout.anchor, (1280 - 90, 300));
        assert_layout_within_output(&layout);
    }

    #[test]
    fn position_file_path_honours_xdg_state_home_and_home_fallback() {
        use std::ffi::OsString;
        use std::path::PathBuf;
        let xdg = OsString::from("/tmp/fake-xdg-state");
        let home = OsString::from("/tmp/fake-home");
        assert_eq!(
            position_file_path_with(Some(xdg.clone()), Some(home.clone())),
            Some(PathBuf::from(
                "/tmp/fake-xdg-state/sttpipe/overlay-position.json"
            ))
        );
        assert_eq!(
            position_file_path_with(None, Some(home.clone())),
            Some(PathBuf::from(
                "/tmp/fake-home/.local/state/sttpipe/overlay-position.json"
            ))
        );
        assert_eq!(
            position_file_path_with(Some(OsString::new()), Some(home)),
            Some(PathBuf::from(
                "/tmp/fake-home/.local/state/sttpipe/overlay-position.json"
            ))
        );
        assert_eq!(position_file_path_with(None, None), None);
    }

    #[test]
    fn input_region_covers_only_the_handle() {
        let pill = layout_overlay((200, 200), (1200, 800), OverlayForm::Pill, 180.0, true);
        assert_eq!(pill.hit_rect, pill.handle_rect);
        let card = pill.card_rect.unwrap();
        assert!(!pill
            .hit_rect
            .contains(((card.x + 2) as f64, (card.y + 2) as f64)));
        assert!(!pill.hit_rect.contains((0.0, 0.0)));
        assert!(pill
            .hit_rect
            .contains(((pill.handle_rect.x + 2) as f64, (pill.handle_rect.y + 2) as f64)));

        let dot = layout_overlay((200, 200), (1200, 800), OverlayForm::Dot, 180.0, true);
        assert_eq!(dot.hit_rect, dot.handle_rect);
        assert_eq!((dot.hit_rect.width, dot.hit_rect.height), (24, 24));
        assert!(!dot.hit_rect.contains((0.0, 0.0)));
    }

    #[test]
    fn drag_click_without_movement_does_nothing() {
        let handle = (40, 28);
        let output = (800, 600);
        let mut drag = DragState::begin((10.0, 10.0), (100, 100), (100, 100), DragMode::Absolute);
        let anchor = drag.motion((12.0, 11.0), (100, 100), handle, output);
        assert_eq!(anchor, (100, 100));
        assert_eq!(drag.finish(anchor), None);
    }

    #[test]
    fn drag_motion_past_threshold_updates_and_clamps_anchor() {
        let handle = (40, 28);
        let output = (800, 600);
        let mut drag = DragState::begin((10.0, 10.0), (100, 100), (100, 100), DragMode::Absolute);
        let anchor = drag.motion((30.0, 25.0), (100, 100), handle, output);
        assert_eq!(anchor, (120, 115));
        assert_eq!(drag.finish(anchor), Some((120, 115)));

        let mut drag = DragState::begin((10.0, 10.0), (100, 100), (100, 100), DragMode::Absolute);
        let anchor = drag.motion((1000.0, 600.0), (100, 100), handle, output);
        assert_eq!(anchor, (780, 586));
        let anchor = drag.motion((-200.0, -200.0), (100, 100), handle, output);
        assert_eq!(anchor, (20, 14));
    }

    #[test]
    fn drag_accounts_for_surface_movement_during_commits() {
        let handle = (40, 28);
        let output = (800, 600);
        let mut drag = DragState::begin((10.0, 10.0), (90, 90), (100, 100), DragMode::Absolute);
        // Surface moved by 20px with the pointer, local coordinate is unchanged.
        let anchor = drag.motion((10.0, 10.0), (110, 90), handle, output);
        assert_eq!(anchor, (120, 100));
    }

    #[test]
    fn drag_mode_uses_relative_when_available_and_falls_back_otherwise() {
        assert_eq!(drag_mode(true), DragMode::Relative);
        assert_eq!(drag_mode(false), DragMode::Absolute);

        let handle = (40, 28);
        let output = (800, 600);
        let mut relative = DragState::begin((10.0, 10.0), (100, 100), (100, 100), DragMode::Relative);
        // Absolute pointer motion must not move a relative drag.
        let anchor = relative.motion((30.0, 25.0), (120, 120), handle, output);
        assert_eq!(anchor, (100, 100));
        assert_eq!(relative.finish(anchor), None);

        let mut absolute = DragState::begin((10.0, 10.0), (100, 100), (100, 100), DragMode::Absolute);
        // Relative motion must not move an absolute fallback drag.
        let anchor = absolute.relative_motion(20.0, 15.0, handle, output);
        assert_eq!(anchor, (100, 100));
        assert_eq!(absolute.finish(anchor), None);
    }

    #[test]
    fn relative_drag_accumulates_and_clamps() {
        let handle = (40, 28);
        let output = (800, 600);

        let mut drag = DragState::begin((10.0, 10.0), (100, 100), (100, 100), DragMode::Relative);
        let anchor = drag.relative_motion(3.0, 1.0, handle, output);
        assert_eq!(anchor, (103, 101));
        let anchor = drag.relative_motion(-1.0, 2.0, handle, output);
        assert_eq!(anchor, (102, 103));
        assert_eq!(drag.finish(anchor), Some((102, 103)));

        let mut drag = DragState::begin((10.0, 10.0), (100, 100), (100, 100), DragMode::Relative);
        let anchor = drag.relative_motion(5000.0, 5000.0, handle, output);
        assert_eq!(anchor, (780, 586));
        // Returning to the start recovers the original anchor (no clamping drift).
        let anchor = drag.relative_motion(-5000.0, -5000.0, handle, output);
        assert_eq!(anchor, (100, 100));

        let mut drag = DragState::begin((10.0, 10.0), (100, 100), (100, 100), DragMode::Relative);
        let anchor = drag.relative_motion(-5000.0, -5000.0, handle, output);
        assert_eq!(anchor, (20, 14));
    }

    #[test]
    fn relative_drag_threshold_uses_accumulated_motion() {
        let handle = (40, 28);
        let output = (800, 600);
        let mut drag = DragState::begin((10.0, 10.0), (100, 100), (100, 100), DragMode::Relative);
        let anchor = drag.relative_motion(1.5, 0.5, handle, output);
        assert_eq!(anchor, (100, 100));
        assert_eq!(drag.finish(anchor), None);
        // Still within the threshold when accumulated.
        let anchor = drag.relative_motion(1.0, 0.5, handle, output);
        assert_eq!(anchor, (100, 100));
        assert_eq!(drag.finish(anchor), None);
        // Accumulated 3.5, 1.5 crosses the threshold and keeps the full offset.
        let anchor = drag.relative_motion(1.0, 0.5, handle, output);
        assert_eq!(anchor, (104, 102));
        assert_eq!(drag.finish(anchor), Some((104, 102)));
    }

    #[test]
    fn relative_drag_surface_motion_does_not_feed_back_into_anchor() {
        let handle = (40, 28);
        let output = (800, 600);
        let mut drag = DragState::begin((10.0, 10.0), (90, 90), (100, 100), DragMode::Relative);
        // The surface moved with the pointer after commit, but relative deltas
        // are the sole source of anchor movement so it is applied only once.
        assert_eq!(drag.motion((10.0, 10.0), (140, 110), handle, output), (100, 100));
        let anchor = drag.relative_motion(20.0, 0.0, handle, output);
        assert_eq!(anchor, (120, 100));
        assert_eq!(drag.finish(anchor), Some((120, 100)));
    }

    #[test]
    fn pointer_leave_finishes_moved_drag_once_and_clears_focus() {
        let handle = (40, 28);
        let output = (800, 600);
        let mut drag = Some(DragState::begin(
            (10.0, 10.0),
            (100, 100),
            (100, 100),
            DragMode::Relative,
        ));
        let moved_anchor = drag
            .as_mut()
            .unwrap()
            .relative_motion(10.0, 5.0, handle, output);
        let mut anchor = moved_anchor;
        let mut preferred = moved_anchor;
        let mut explicit = false;
        let mut focused = true;
        let mut pointer_pos = (10.0, 10.0);
        let saved = clear_pointer_interaction(
            &mut drag,
            &mut focused,
            &mut pointer_pos,
            &mut anchor,
            &mut preferred,
            &mut explicit,
        );
        assert_eq!(saved, Some(moved_anchor));
        assert!(drag.is_none(), "leave must clear the active drag");
        assert!(!focused, "leave must clear pointer focus");
        assert_eq!(pointer_pos, (0.0, 0.0));
        assert_eq!(preferred, moved_anchor);
        assert!(explicit);
        // A later release cannot save a second time.
        assert_eq!(
            finish_active_drag(&mut drag, &mut anchor, &mut preferred, &mut explicit),
            None
        );

        // An unmoved click still clears without saving.
        let mut drag = Some(DragState::begin(
            (10.0, 10.0),
            (100, 100),
            (100, 100),
            DragMode::Relative,
        ));
        let mut anchor = (100, 100);
        let mut preferred = (100, 100);
        let mut explicit = false;
        let mut focused = true;
        let mut pointer_pos = (12.0, 11.0);
        assert_eq!(
            clear_pointer_interaction(
                &mut drag,
                &mut focused,
                &mut pointer_pos,
                &mut anchor,
                &mut preferred,
                &mut explicit,
            ),
            None
        );
        assert!(drag.is_none() && !focused && !explicit);
    }

    #[test]
    fn pointer_capability_loss_finishes_drag_and_release_is_idempotent() {
        let handle = (40, 28);
        let output = (800, 600);
        let mut drag = Some(DragState::begin(
            (10.0, 10.0),
            (100, 100),
            (100, 100),
            DragMode::Relative,
        ));
        let moved_anchor = drag
            .as_mut()
            .unwrap()
            .relative_motion(20.0, -10.0, handle, output);
        let mut anchor = moved_anchor;
        let mut preferred = moved_anchor;
        let mut explicit = false;
        let mut focused = true;
        let mut pointer_pos = (20.0, 5.0);
        let first = clear_pointer_interaction(
            &mut drag,
            &mut focused,
            &mut pointer_pos,
            &mut anchor,
            &mut preferred,
            &mut explicit,
        );
        assert_eq!(first, Some(moved_anchor));
        assert!(drag.is_none() && !focused);
        assert_eq!(
            finish_active_drag(&mut drag, &mut anchor, &mut preferred, &mut explicit),
            None
        );
        assert_eq!(anchor, moved_anchor);
        assert_eq!(preferred, moved_anchor);
        assert!(explicit);
    }

    #[test]
    fn drag_event_wiring_prevents_double_movement() {
        let handle = (40, 28);
        let output = (800, 600);

        // Fallback absolute drag applies absolute motion only.
        let mut drag = DragState::begin(
            (10.0, 10.0),
            (100, 100),
            (100, 100),
            DragMode::Absolute,
        );
        let anchor = apply_absolute_drag_motion(
            &mut drag,
            (30.0, 25.0),
            (100, 100),
            handle,
            output,
        )
        .unwrap();
        assert_eq!(anchor, (120, 115));
        assert_eq!(
            apply_relative_drag_motion(&mut drag, 20.0, 15.0, handle, output),
            None
        );
        assert_eq!(drag.finish(anchor), Some((120, 115)));

        // Relative drag applies relative motion only, even with surface moves.
        let mut drag = DragState::begin(
            (10.0, 10.0),
            (90, 90),
            (100, 100),
            DragMode::Relative,
        );
        assert_eq!(
            apply_absolute_drag_motion(
                &mut drag,
                (30.0, 25.0),
                (120, 110),
                handle,
                output,
            ),
            None
        );
        let anchor = apply_relative_drag_motion(&mut drag, 20.0, 15.0, handle, output).unwrap();
        assert_eq!(anchor, (120, 115));
        assert_eq!(
            apply_absolute_drag_motion(
                &mut drag,
                (50.0, 50.0),
                (140, 130),
                handle,
                output,
            ),
            None
        );
        assert_eq!(drag.finish(anchor), Some((120, 115)));
    }

    #[test]
    fn position_state_round_trip_and_invalid_fallback() {
        let dir = std::env::temp_dir().join(format!(
            "sttpipe-position-{}-{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        let path = dir.join("nested/overlay-position.json");
        assert_eq!(load_position(&path), None);

        // Unversioned old files recorded a top-left without the handle width;
        // they are incompatible and fall back to the default position.
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "{\"x\": 100, \"y\": 50}\n").unwrap();
        assert_eq!(load_position(&path), None);

        // New saves explicitly record version 2 centre semantics and round-trip.
        save_position(&path, (321, 123)).unwrap();
        let raw: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(raw["version"], POSITION_VERSION);
        assert_eq!(raw["anchor"], "center");
        assert_eq!(raw["x"], 321);
        assert_eq!(raw["y"], 123);
        assert_eq!(load_position(&path), Some((321, 123)));

        fs::write(&path, "not json").unwrap();
        assert_eq!(load_position(&path), None);
        fs::write(&path, "{\"x\": 1.5, \"y\": 2}").unwrap();
        assert_eq!(load_position(&path), None);
        fs::write(&path, "{\"x\": 99999999999999, \"y\": 2}").unwrap();
        assert_eq!(load_position(&path), None);
        fs::write(&path, "{\"x\": 5}").unwrap();
        assert_eq!(load_position(&path), None);
        // Partial or unknown version markers are rejected, never read as legacy.
        fs::write(&path, "{\"version\": 2, \"x\": 5, \"y\": 6}").unwrap();
        assert_eq!(load_position(&path), None);
        fs::write(
            &path,
            "{\"version\": 3, \"anchor\": \"center\", \"x\": 5, \"y\": 6}",
        )
        .unwrap();
        assert_eq!(load_position(&path), None);
        fs::write(
            &path,
            "{\"version\": 2, \"anchor\": \"top-left\", \"x\": 5, \"y\": 6}",
        )
        .unwrap();
        assert_eq!(load_position(&path), None);
        fs::remove_dir_all(dir).unwrap();
    }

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
        assert_eq!(colors, vec![TEXT_COLOR, DRAFT_PREVIEW_COLOR, DRAFT_TENTATIVE_COLOR]);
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
        let layout = draft_layout(
            &font,
            &draft_view("hi ", "supercalifragilistic", ""),
            80.0,
        );
        assert!(layout.lines.len() > 1);
        let combined: String = layout.lines.iter().map(line_text).collect();
        assert_eq!(combined, "hi supercalifragilistic");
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
