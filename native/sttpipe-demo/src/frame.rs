use std::collections::BTreeMap;

use sttpipe_overlay::draw::{render_overlay, OverlayFonts};
use sttpipe_overlay::layout::{layout_overlay_animated, stable_handle_size};
use sttpipe_overlay::metrics::inline_row_width;
use sttpipe_overlay::model::{
    build_panel, overlay_form, OverlayForm, OverlayItem, OverlaySnapshot,
};
use tiny_skia::{Paint, Pixmap, PixmapPaint, Transform};

use crate::editor::{EditorArea, EditorRenderer};
use crate::scenario::{Event, RunState, Timeline};

const CANVAS: [u8; 3] = [14, 16, 20];
const EDITOR_MARGIN: f32 = 24.0;
const EDITOR_TOP: f32 = 72.0;
const OVERLAY_TOP: i32 = 16;
const EXPAND_MS: f32 = 180.0;

pub struct FrameRenderer {
    timeline: Timeline,
    fonts: OverlayFonts,
    editor: EditorRenderer,
}

impl FrameRenderer {
    pub fn new(timeline: Timeline) -> Result<Self, String> {
        let fonts = OverlayFonts::load()?;
        let editor = EditorRenderer::load(&timeline.scenario().editor.filename)?;
        Ok(Self {
            timeline,
            fonts,
            editor,
        })
    }

    pub fn timeline(&self) -> &Timeline {
        &self.timeline
    }

    pub fn render(&self, time_ms: u64) -> Result<Pixmap, String> {
        let scenario = self.timeline.scenario();
        let width = scenario.width;
        let height = scenario.height;
        let mut pixmap = Pixmap::new(width, height)
            .ok_or_else(|| format!("cannot allocate a {width}x{height} frame"))?;
        fill_canvas(&mut pixmap, CANVAS);

        let state = self.timeline.state_at(time_ms);
        let area = EditorArea {
            x: EDITOR_MARGIN,
            y: EDITOR_TOP,
            width: (width as f32 - EDITOR_MARGIN * 2.0).max(0.0),
            height: (height as f32 - EDITOR_TOP - EDITOR_MARGIN).max(0.0),
        };
        self.editor.draw(&mut pixmap, &state.text, area);

        let snapshot = OverlaySnapshot {
            connected: true,
            state: if state.recording { "recording" } else { "idle" }.to_string(),
            tag: state.tag,
            input_level: state.level,
            display: BTreeMap::new(),
            draft: None,
            error: None,
        };
        let items = [OverlayItem::State, OverlayItem::Tag];
        let panel = build_panel(&snapshot, &items);
        let expansion = self.expansion_at(time_ms);
        let form = if state.recording || expansion > 0.001 {
            OverlayForm::Pill
        } else {
            overlay_form(&snapshot, &panel)
        };
        let row_width = inline_row_width(&self.fonts.ui, &panel.items);
        let stable = stable_handle_size(row_width);
        let anchor = (
            ((width as i32 - stable.0) / 2).max(0),
            OVERLAY_TOP,
        );
        let layout = layout_overlay_animated(
            anchor,
            (width as i32, height as i32),
            form,
            row_width,
            false,
            expansion,
        );
        let overlay_width = layout.surface_size.0.max(1) as u32;
        let overlay_height = layout.surface_size.1.max(1) as u32;
        let mut overlay = Pixmap::new(overlay_width, overlay_height)
            .ok_or_else(|| "cannot allocate the overlay surface".to_string())?;
        render_overlay(
            &mut overlay,
            &self.fonts,
            &panel,
            None,
            &layout,
            1.0,
            expansion,
            false,
        );
        pixmap.draw_pixmap(
            layout.surface_pos.0,
            layout.surface_pos.1,
            overlay.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );

        Ok(pixmap)
    }

    fn expansion_at(&self, time_ms: u64) -> f32 {
        let mut expansion = 0.0_f32;
        let mut previous_at = 0_u64;
        for event in &self.timeline.scenario().events {
            let Event::State { at_ms, state } = event else {
                continue;
            };
            if *at_ms > time_ms {
                break;
            }
            let target = if *state == RunState::Recording {
                1.0
            } else {
                0.0
            };
            expansion = approach(expansion, target, at_ms.saturating_sub(previous_at));
            previous_at = *at_ms;
        }
        let target = if self.timeline.state_at(time_ms).recording {
            1.0
        } else {
            0.0
        };
        approach(expansion, target, time_ms.saturating_sub(previous_at))
    }
}

fn approach(current: f32, target: f32, elapsed_ms: u64) -> f32 {
    let step = elapsed_ms as f32 / EXPAND_MS;
    if target > current {
        (current + step).min(target)
    } else {
        (current - step).max(target)
    }
}

fn fill_canvas(pixmap: &mut Pixmap, color: [u8; 3]) {
    let mut paint = Paint::default();
    paint.set_color_rgba8(color[0], color[1], color[2], 255);
    pixmap.fill_rect(
        tiny_skia::Rect::from_xywh(0.0, 0.0, pixmap.width() as f32, pixmap.height() as f32).unwrap(),
        &paint,
        Transform::identity(),
        None,
    );
}
