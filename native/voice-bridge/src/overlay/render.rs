use voice_bridge_toolkit::config::Config;
use voice_bridge_toolkit::display::DisplayPrimitive;
use crate::overlay::anim::{DraftAnimation, FRAME_INTERVAL};
use crate::overlay::client::{fetch_snapshot, POLL_TIMEOUT};
use crate::overlay::model::{
    build_panel, parse_overlay_items, DraftView, InlineItem, OverlayItem, OverlaySnapshot,
    PanelModel,
};
use fontdue::{Font, FontSettings};
use smithay_client_toolkit::delegate_layer;
use smithay_client_toolkit::delegate_output;
use smithay_client_toolkit::delegate_shm;
use smithay_client_toolkit::globals::GlobalData;
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::client::globals::registry_queue_init;
use smithay_client_toolkit::reexports::client::protocol::{
    wl_compositor, wl_output, wl_region, wl_registry, wl_shm, wl_surface,
};
use smithay_client_toolkit::reexports::client::{Connection, Dispatch, Proxy, QueueHandle};
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};
use tiny_skia::{
    Color, FillRule, GradientStop, LinearGradient, Paint, Path, PathBuilder, Pixmap, Point,
    SpreadMode, Stroke, Transform,
};

const ROW_HEIGHT: u32 = 28;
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

fn envelope_size(row_width: f32, reserve_draft: bool) -> (u32, u32) {
    let card_width = if reserve_draft {
        DRAFT_MAX_WIDTH as f32
    } else {
        0.0
    };
    let card_height = if reserve_draft {
        DRAFT_GAP + draft_box_height(DRAFT_MAX_LINES)
    } else {
        0.0
    };
    let width = row_width.max(card_width) + ENVELOPE_PAD * 2.0;
    let height = ROW_HEIGHT as f32 + card_height + ENVELOPE_PAD * 2.0;
    (width.ceil() as u32, height.ceil() as u32)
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
    output_state: OutputState,
    pool: SlotPool,
    surface: wl_surface::WlSurface,
    _layer: LayerSurface,
    fonts: OverlayFonts,
    reserve_draft: bool,
    items: Vec<OverlayItem>,
    snapshot: OverlaySnapshot,
    panel: PanelModel,
    anim: DraftAnimation,
    draft_gate: DraftGate,
    shown_draft: Option<DraftView>,
    width: u32,
    height: u32,
    configured: bool,
    needs_redraw: bool,
    next_frame: Option<Instant>,
    closed: bool,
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
        _state: &mut Self,
        _proxy: &wl_surface::WlSurface,
        _event: wl_surface::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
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
        _qh: &QueueHandle<Self>,
        _layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _serial: u32,
    ) {
        let (width, height) = configure.new_size;
        let row_width = inline_row_width(&self.fonts.ui, &self.panel.items);
        let (fallback_width, fallback_height) = envelope_size(row_width, self.reserve_draft);
        self.width = if width == 0 { fallback_width } else { width };
        self.height = if height == 0 { fallback_height } else { height };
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
        eprintln!("voice-bridge overlay: {message}");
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

fn draw_divider(pixmap: &mut Pixmap, center_x: f32, center_y: f32, scale: f32) {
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
            DIVIDER_COLOR.3,
        ),
        scale,
    );
}

fn draw_meter(
    pixmap: &mut Pixmap,
    font: &Font,
    x: f32,
    top: f32,
    label: &str,
    value: f32,
    scale: f32,
) {
    let center_y = top + ROW_HEIGHT as f32 / 2.0;
    draw_text(
        pixmap,
        font,
        label,
        x,
        text_baseline(font, CAPTION_FONT_PX, center_y),
        CAPTION_FONT_PX,
        MUTED_TEXT_COLOR,
        1.0,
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
        Color::from_rgba8(255, 255, 255, 20),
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
            Color::from_rgba8(METER_COLOR.0, METER_COLOR.1, METER_COLOR.2, 255),
            scale,
        );
    }
}

fn draw_inline_row(
    pixmap: &mut Pixmap,
    font: &Font,
    items: &[InlineItem],
    top: f32,
    offset_x: f32,
    scale: f32,
) {
    let center_y = top + ROW_HEIGHT as f32 / 2.0;
    let headline_baseline = text_baseline(font, HEADLINE_FONT_PX, center_y);
    let label_baseline = text_baseline(font, LABEL_FONT_PX, center_y);
    let mut x = offset_x + SIDE_PADDING;
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            draw_divider(pixmap, x + INLINE_GAP / 2.0, center_y, scale);
            x += INLINE_GAP;
        }
        let width = inline_item_width(font, item);
        match item {
            InlineItem::State { text, style } => {
                let dot = palette(style).dot;
                draw_dot(
                    pixmap,
                    x + DOT_DIAMETER / 2.0,
                    center_y,
                    DOT_DIAMETER,
                    (dot.0, dot.1, dot.2, 255),
                    scale,
                );
                draw_text(
                    pixmap,
                    font,
                    text,
                    x + DOT_DIAMETER + DOT_TEXT_GAP,
                    headline_baseline,
                    HEADLINE_FONT_PX,
                    TEXT_COLOR,
                    1.0,
                    scale,
                );
            }
            InlineItem::Tag { text } => {
                draw_text(
                    pixmap,
                    font,
                    text,
                    x,
                    headline_baseline,
                    HEADLINE_FONT_PX,
                    TEXT_COLOR,
                    1.0,
                    scale,
                );
            }
            InlineItem::Plugin { key, primitive } => match primitive {
                DisplayPrimitive::Text(text) => {
                    draw_text(
                        pixmap,
                        font,
                        text,
                        x,
                        label_baseline,
                        LABEL_FONT_PX,
                        TEXT_COLOR,
                        1.0,
                        scale,
                    );
                }
                DisplayPrimitive::Value(value) => {
                    let text = format!("{key}: {}", value_text(value));
                    draw_text(
                        pixmap,
                        font,
                        &text,
                        x,
                        label_baseline,
                        LABEL_FONT_PX,
                        TEXT_COLOR,
                        1.0,
                        scale,
                    );
                }
                DisplayPrimitive::Badge(text) => {
                    let badge_width = text_width(font, text, LABEL_FONT_PX) + CELL_PADDING;
                    fill_rounded(
                        pixmap,
                        x,
                        center_y - 10.0,
                        badge_width,
                        20.0,
                        10.0,
                        Color::from_rgba8(196, 181, 253, 45),
                        scale,
                    );
                    draw_text(
                        pixmap,
                        font,
                        text,
                        x + CELL_PADDING / 2.0,
                        label_baseline,
                        LABEL_FONT_PX,
                        TEXT_COLOR,
                        1.0,
                        scale,
                    );
                }
                DisplayPrimitive::Meter(value) => {
                    draw_meter(pixmap, font, x, top, key, *value as f32, scale);
                }
                DisplayPrimitive::Light(on) => {
                    let color = if *on {
                        (74, 222, 128, 255)
                    } else {
                        (75, 85, 99, 100)
                    };
                    draw_dot(
                        pixmap,
                        x + DOT_DIAMETER / 2.0,
                        center_y,
                        DOT_DIAMETER,
                        color,
                        scale,
                    );
                }
            },
        }
        x += width;
    }
}

fn render_panel(
    pixmap: &mut Pixmap,
    fonts: &OverlayFonts,
    panel: &PanelModel,
    draft: Option<&DraftRender<'_>>,
    scale: f32,
) {
    let logical_width = pixmap.width() as f32 / scale;
    let row_width = inline_row_width(&fonts.ui, &panel.items);
    let pill_x = ((logical_width - row_width) / 2.0).max(0.0);
    let pill_y = ENVELOPE_PAD;

    if let Some(draft) = draft {
        let open = draft.open.clamp(0.0, 1.0);
        let target_width = (DRAFT_MAX_WIDTH as f32).max(row_width);
        let card_width = row_width + (target_width - row_width) * open;
        let card_height = draft.height.max(0.0);
        if open > 0.0 && card_height > 0.0 {
            let card_x = ((logical_width - card_width) / 2.0).max(0.0);
            let card_y = pill_y + ROW_HEIGHT as f32 + DRAFT_GAP;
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
        pixmap, pill_x, pill_y, row_width, ROW_HEIGHT as f32, PILL_RADIUS, 1.0, scale,
    );
    draw_panel_frame(
        pixmap,
        pill_x,
        pill_y,
        row_width,
        ROW_HEIGHT as f32,
        PILL_RADIUS,
        scale,
    );
    draw_inline_row(pixmap, &fonts.ui, &panel.items, pill_y, pill_x, scale);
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
        render_panel(
            &mut pixmap,
            &self.fonts,
            &self.panel,
            draft.as_ref(),
            scale_f,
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
        Ok(())
    }
}

pub fn run(config: &Config) -> Result<(), String> {
    let debug = std::env::var_os("VOICE_BRIDGE_OVERLAY_DEBUG").is_some();
    let selected = parse_overlay_items(&config.overlay_items);
    for skipped in &selected.skipped {
        eprintln!("voice-bridge overlay: ignoring unknown overlay item: {skipped}");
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
    debug_log(debug, "Wayland globals bound");

    let surface = compositor.create_surface(&qh, ());
    let layer = layer_shell.create_layer_surface(
        &qh,
        surface.clone(),
        Layer::Overlay,
        Some("voice-bridge-overlay"),
        None,
    );
    let fonts = OverlayFonts::load()?;
    let reserve_draft = items
        .iter()
        .any(|item| matches!(item, OverlayItem::Draft));
    let snapshot = OverlaySnapshot::offline();
    let panel = build_panel(&snapshot, &items);
    let row_width = inline_row_width(&fonts.ui, &panel.items);
    let (width, height) = envelope_size(row_width, reserve_draft);
    // Anchoring to TOP alone makes the compositor center the surface
    // horizontally at its requested size; adding LEFT|RIGHT would stretch it.
    layer.set_anchor(Anchor::TOP);
    layer.set_size(width, height);
    layer.set_margin(
        OVERLAY_TOP_MARGIN.saturating_sub(ENVELOPE_PAD as u32) as i32,
        0,
        0,
        0,
    );
    layer.set_exclusive_zone(0);
    layer.set_keyboard_interactivity(KeyboardInteractivity::None);
    let region = compositor.create_region(&qh, ());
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
        output_state,
        pool,
        surface,
        _layer: layer,
        fonts,
        reserve_draft,
        items,
        snapshot,
        panel,
        anim: DraftAnimation::new(),
        draft_gate: DraftGate::default(),
        shown_draft: None,
        width,
        height,
        configured: false,
        needs_redraw: false,
        next_frame: None,
        closed: false,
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
                let row_width = inline_row_width(&app.fonts.ui, &panel.items);
                let (width, height) = envelope_size(row_width, app.reserve_draft);
                if width != app.width || height != app.height {
                    app.width = width;
                    app.height = height;
                    app._layer.set_size(width, height);
                }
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
                app.next_frame = app
                    .anim
                    .is_animating(now)
                    .then_some(now + FRAME_INTERVAL);
                app.panel = panel;
                app.snapshot = fetched;
                app.needs_redraw = true;
            }
            next_poll = now + POLL_INTERVAL;
        }

        if let Some(frame_at) = app.next_frame {
            if now >= frame_at {
                app.needs_redraw = true;
                app.next_frame = app
                    .anim
                    .is_animating(now)
                    .then_some(now + FRAME_INTERVAL);
            }
        }

        if app.configured && app.needs_redraw {
            let draw_now = Instant::now();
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
    use crate::overlay::model::{build_panel, parse_overlay_items, snapshot_from_reply};
    use serde_json::json;

    fn pixel(pixmap: &Pixmap, x: u32, y: u32) -> [u8; 4] {
        let index = ((y * pixmap.width() + x) * 4) as usize;
        let data = pixmap.data();
        [data[index], data[index + 1], data[index + 2], data[index + 3]]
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
        let (width, height) = envelope_size(row_width, false);
        let scale = 2.0_f32;
        let mut pixmap = Pixmap::new(width * 2, height * 2).unwrap();
        render_panel(&mut pixmap, &fonts, &panel, None, scale);

        let pill_x = (width as f32 - row_width) / 2.0;
        let dot_y = ((ENVELOPE_PAD + ROW_HEIGHT as f32 / 2.0) * scale) as u32;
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
        let (width, height) = envelope_size(row_width, true);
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
        render_panel(&mut pixmap, &fonts, &panel, Some(&draft), 1.0);
        if let Ok(path) = std::env::var("VB_PREVIEW_PNG") {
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
        let (_, pill_height) = envelope_size(row_width, false);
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
        let (width, height) = envelope_size(row_width, true);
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
        render_panel(&mut pixmap, &fonts, &panel, Some(&draft), 1.0);
        let card_x = ((width as f32 - DRAFT_MAX_WIDTH as f32) / 2.0) as u32;
        let card_y = (ENVELOPE_PAD + ROW_HEIGHT as f32 + DRAFT_GAP) as u32;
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
        let (width, height) = envelope_size(row_width, true);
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
        render_panel(&mut pixmap, &fonts, &panel, Some(&draft), 1.0);
        let card_x = ((width as f32 - DRAFT_MAX_WIDTH as f32) / 2.0) as u32;
        let card_y = (ENVELOPE_PAD + ROW_HEIGHT as f32 + DRAFT_GAP) as u32;
        let inside = pixel(&pixmap, card_x + 20, card_y + 20);
        assert!(
            inside[3] > 200,
            "an empty recording card should still draw its frame: {inside:?}"
        );
    }

    #[test]
    fn envelope_reserves_card_space_only_for_the_draft_item() {
        let row_width = 160.0;
        let (pill_w, pill_h) = envelope_size(row_width, false);
        let (draft_w, draft_h) = envelope_size(row_width, true);
        assert_eq!(pill_w, 160 + ENVELOPE_PAD as u32 * 2);
        assert_eq!(pill_h, ROW_HEIGHT + ENVELOPE_PAD as u32 * 2);
        assert_eq!(draft_w, DRAFT_MAX_WIDTH + ENVELOPE_PAD as u32 * 2);
        assert!(draft_h > pill_h);
        assert!(draft_h >= (ROW_HEIGHT as f32 + DRAFT_GAP + draft_box_height(DRAFT_MAX_LINES)) as u32);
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
