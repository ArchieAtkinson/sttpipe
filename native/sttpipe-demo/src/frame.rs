use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use sttpipe_overlay::anim::{DraftAnimation, FormAnimation, FRAME_INTERVAL};
use sttpipe_overlay::draft::{
    cursor_on_phase, draft_box_height, draft_layout, DraftGate, DraftRender,
};
use sttpipe_overlay::draw::{render_overlay, OverlayFonts};
use sttpipe_overlay::layout::{
    draft_card_reserved, layout_overlay_animated, stable_handle_size, DRAFT_MAX_WIDTH,
};
use sttpipe_overlay::metrics::{inline_row_width, SIDE_PADDING};
use sttpipe_overlay::model::{
    build_panel, overlay_form, DraftView, OverlayForm, OverlayItem, OverlaySnapshot,
};
use sttpipe_protocol::display::DisplayPrimitive;
use tiny_skia::{Paint, Pixmap, PixmapPaint, Transform};

use crate::editor::{EditorArea, EditorRenderer};
use crate::keybinds::KeybindStrip;
use crate::scenario::{DemoState, Event, RunState, Timeline};

const CANVAS: [u8; 3] = [14, 16, 20];
const EDITOR_MARGIN: f32 = 24.0;
const EDITOR_TOP: f32 = 72.0;
const OVERLAY_TOP: i32 = 16;
const KEYSTRIP_HEIGHT: f32 = 54.0;
const KEYSTRIP_GAP: f32 = 12.0;

pub struct FrameRenderer {
    timeline: Timeline,
    fonts: OverlayFonts,
    editor: EditorRenderer,
    keybinds: KeybindStrip,
}

struct DraftPaint {
    visible: bool,
    open: f32,
    height: f32,
    text_alpha: f32,
}

impl FrameRenderer {
    pub fn new(timeline: Timeline) -> Result<Self, String> {
        let fonts = OverlayFonts::load()?;
        let editor = EditorRenderer::load(&timeline.scenario().editor.filename)?;
        let keybinds = KeybindStrip::load()?;
        Ok(Self {
            timeline,
            fonts,
            editor,
            keybinds,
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
        let keybind_top = height as f32 - EDITOR_MARGIN - KEYSTRIP_HEIGHT;
        let editor = EditorArea {
            x: EDITOR_MARGIN,
            y: EDITOR_TOP,
            width: (width as f32 - EDITOR_MARGIN * 2.0).max(0.0),
            height: (keybind_top - KEYSTRIP_GAP - EDITOR_TOP).max(0.0),
        };
        self.editor.draw(&mut pixmap, &state.text, editor);
        let keybinds = EditorArea {
            x: EDITOR_MARGIN,
            y: keybind_top,
            width: (width as f32 - EDITOR_MARGIN * 2.0).max(0.0),
            height: KEYSTRIP_HEIGHT,
        };
        self.keybinds
            .draw(&mut pixmap, keybinds, state.pressed_key.as_deref());

        let uses_draft = self.timeline.uses_draft();
        let draft_view = DraftView {
            text: state.draft.text.clone(),
            preview: state.draft.preview.clone(),
            tentative: state.draft.tentative.clone(),
        };
        let mut display = BTreeMap::new();
        display.insert(
            "silence.speaking".to_string(),
            DisplayPrimitive::Light(state.speaking),
        );
        let snapshot = OverlaySnapshot {
            connected: true,
            state: if state.recording { "recording" } else { "idle" }.to_string(),
            tag: state.tag,
            input_level: state.level,
            display,
            draft: uses_draft.then(|| draft_view.clone()),
            error: None,
        };
        let mut items = vec![
            OverlayItem::State,
            OverlayItem::Tag,
            OverlayItem::Plugin("silence.speaking".to_string()),
        ];
        if uses_draft {
            items.push(OverlayItem::Draft);
        }
        let panel = build_panel(&snapshot, &items);
        let expansion = self.expansion_at(time_ms);
        let form = if state.recording || expansion > 0.001 {
            OverlayForm::Pill
        } else {
            overlay_form(&snapshot, &panel)
        };
        let draft_paint = self.draft_paint_at(time_ms);
        let draft_visible = draft_paint.visible;
        let draft_layout_data = draft_visible.then(|| {
            let max_width = DRAFT_MAX_WIDTH as f32 - SIDE_PADDING * 2.0;
            draft_layout(&self.fonts.draft, &draft_view, max_width)
        });
        let draft_render = draft_layout_data.as_ref().map(|layout| DraftRender {
            layout,
            open: draft_paint.open,
            height: draft_paint.height,
            text_alpha: draft_paint.text_alpha,
            cursor_visible: cursor_on_phase(time_ms),
        });

        let row_width = inline_row_width(&self.fonts.ui, &panel.items);
        let stable = stable_handle_size(row_width);
        let anchor = (((width as i32 - stable.0) / 2).max(0), OVERLAY_TOP);
        let reserve_card = draft_card_reserved(uses_draft, form, draft_visible);
        let layout = layout_overlay_animated(
            anchor,
            (width as i32, height as i32),
            form,
            row_width,
            reserve_card,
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
            draft_render.as_ref(),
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
        let base = Instant::now();
        let mut animation = FormAnimation::new(false);
        for event in &self.timeline.scenario().events {
            let Event::State { at_ms, state, .. } = event else {
                continue;
            };
            if *at_ms > time_ms {
                break;
            }
            animation.update(
                *state == RunState::Recording,
                base + Duration::from_millis(*at_ms),
            );
        }
        animation.expansion(base + Duration::from_millis(time_ms))
    }

    fn draft_paint_at(&self, time_ms: u64) -> DraftPaint {
        let base = Instant::now();
        let now = base + Duration::from_millis(time_ms);
        let mut gate = DraftGate::default();
        let mut animation = DraftAnimation::new();
        let step_ms = (FRAME_INTERVAL.as_millis() as u64).max(1);

        // The draft card's target height changes as text wraps. Replay updates
        // at the overlay's animation cadence so each retarget can finish its
        // tween instead of being restarted at the render timestamp.
        let mut samples = Vec::new();
        for event in &self.timeline.scenario().events {
            let at_ms = match event {
                Event::State { at_ms, .. }
                | Event::DraftType { at_ms, .. }
                | Event::DraftCommit { at_ms, .. }
                | Event::DraftAccept { at_ms, .. } => *at_ms,
                _ => continue,
            };
            if at_ms > time_ms {
                break;
            }
            samples.push(at_ms);
        }
        let mut sample = 0;
        while sample < time_ms {
            samples.push(sample);
            sample += step_ms;
        }
        samples.push(time_ms);
        samples.sort_unstable();
        samples.dedup();

        for at_ms in samples {
            let state = self.timeline.state_at(at_ms);
            self.update_draft_animation(
                &mut gate,
                &mut animation,
                &state,
                base + Duration::from_millis(at_ms),
            );
        }
        DraftPaint {
            visible: animation.is_visible(now),
            open: animation.open_fraction(now),
            height: animation.height(now),
            text_alpha: animation.text_alpha(now),
        }
    }

    fn update_draft_animation(
        &self,
        gate: &mut DraftGate,
        animation: &mut DraftAnimation,
        state: &DemoState,
        now: Instant,
    ) {
        let present = gate.update(state.recording, !state.draft.is_empty());
        if present {
            let view = DraftView {
                text: state.draft.text.clone(),
                preview: state.draft.preview.clone(),
                tentative: state.draft.tentative.clone(),
            };
            let max_width = DRAFT_MAX_WIDTH as f32 - SIDE_PADDING * 2.0;
            let layout = draft_layout(&self.fonts.draft, &view, max_width);
            let height = draft_box_height(layout.lines.len().max(1));
            animation.update(true, height, now);
        } else {
            animation.update(false, 0.0, now);
        }
    }
}

fn fill_canvas(pixmap: &mut Pixmap, color: [u8; 3]) {
    let mut paint = Paint::default();
    paint.set_color_rgba8(color[0], color[1], color[2], 255);
    pixmap.fill_rect(
        tiny_skia::Rect::from_xywh(0.0, 0.0, pixmap.width() as f32, pixmap.height() as f32)
            .unwrap(),
        &paint,
        Transform::identity(),
        None,
    );
}
