mod events;

use smithay_client_toolkit::globals::GlobalData;
use smithay_client_toolkit::output::OutputState;
use smithay_client_toolkit::reexports::client::globals::registry_queue_init;
use smithay_client_toolkit::reexports::client::protocol::{
    wl_compositor, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface,
};
use smithay_client_toolkit::reexports::client::{Connection, Proxy, QueueHandle};
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerSurface,
};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::Shm;
use std::collections::{BTreeMap, BTreeSet};
use std::os::fd::AsRawFd;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};
use sttpipe_overlay::anim::{DraftAnimation, FormAnimation, FRAME_INTERVAL};
use sttpipe_overlay::draft::{
    cursor_visible, draft_box_height, draft_layout, next_cursor_flip, DraftGate, DraftRender,
};
use sttpipe_overlay::drag::{
    apply_absolute_drag_motion, apply_relative_drag_motion, clear_pointer_interaction, drag_mode,
    finish_active_drag, DragMode, DragState,
};
use sttpipe_overlay::draw::{render_overlay, OverlayFonts};
use sttpipe_overlay::layout::{
    draft_card_reserved, layout_overlay, layout_overlay_animated, resolve_anchor,
    resolve_output_size, stable_handle_size, OverlayLayout,
};
use sttpipe_overlay::metrics::inline_row_width;
use sttpipe_overlay::model::{
    build_panel, overlay_form, parse_overlay_items, DraftView, OverlayForm, OverlayItem,
    OverlaySnapshot, PanelModel,
};
use sttpipe_overlay::position::{load_position, position_file_path, save_position};
use sttpipe_overlay::snapshot::{
    fetch_snapshot, fetch_status, spawn_display_updates, DisplayUpdate, POLL_TIMEOUT,
};
use sttpipe_overlay::MAX_BUFFER_SCALE;
use sttpipe_protocol::display::DisplayPrimitive;
use sttpipe_protocol::overlay::OverlayConfig;
use tiny_skia::Pixmap;
use wayland_protocols::wp::relative_pointer::zv1::client::{
    zwp_relative_pointer_manager_v1, zwp_relative_pointer_v1,
};

const DRAG_LOG_INTERVAL: Duration = Duration::from_millis(100);
const BTN_LEFT: u32 = 0x110;
const POLL_INTERVAL: Duration = Duration::from_millis(80);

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
    display_values: BTreeMap<String, DisplayPrimitive>,
    removed_display: BTreeSet<String>,
    display_updates: Receiver<DisplayUpdate>,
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

fn debug_log(enabled: bool, message: &str) {
    if enabled {
        eprintln!("sttpipe overlay: {message}");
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
        self._layer
            .set_margin(self.layout.surface_pos.1, 0, 0, self.layout.surface_pos.0);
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
        let reserve_card = draft_card_reserved(
            self.reserve_draft || self.panel.draft.is_some(),
            self.form,
            draft_visible,
        );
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
            (Some(manager), Some(pointer)) => Some(manager.get_relative_pointer(pointer, qh, ())),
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
        let handle_size = (
            self.layout.handle_rect.width,
            self.layout.handle_rect.height,
        );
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
        let handle_size = (
            self.layout.handle_rect.width,
            self.layout.handle_rect.height,
        );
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

    /// Applies one pushed display value update to the UI-owned display state.
    /// The UI keeps the last light value for the closing animation; the
    /// pending removal is swept once the panel has collapsed.
    fn apply_display_update(&mut self, update: DisplayUpdate) -> bool {
        match update.item {
            Some(item) => {
                self.removed_display.remove(&update.key);
                if self.display_values.get(&update.key) == Some(&item) {
                    false
                } else {
                    self.display_values.insert(update.key, item);
                    true
                }
            }
            None => {
                if matches!(
                    self.display_values.get(&update.key),
                    Some(DisplayPrimitive::Light(_))
                ) {
                    self.removed_display.insert(update.key);
                    false
                } else {
                    self.removed_display.remove(&update.key);
                    self.display_values.remove(&update.key).is_some()
                }
            }
        }
    }

    fn draw(&mut self, _qh: &QueueHandle<Self>, now: Instant) -> Result<(), String> {
        let scale = self.output_scale();
        if self.surface.version() >= 3 {
            self.surface.set_buffer_scale(scale as i32);
        }
        let scale_f = scale as f32;
        let width = self.width.max(1) * scale;
        let height = self.height.max(1) * scale;
        let mut pixmap = Pixmap::new(width, height)
            .ok_or_else(|| "failed to allocate overlay pixmap".to_string())?;
        let layout = self
            .shown_draft
            .as_ref()
            .filter(|_| self.anim.is_visible(now))
            .map(|draft| {
                let max_width = sttpipe_overlay::layout::DRAFT_MAX_WIDTH as f32
                    - sttpipe_overlay::metrics::SIDE_PADDING * 2.0;
                draft_layout(&self.fonts.draft, draft, max_width)
            });
        let draft = layout.as_ref().map(|layout| DraftRender {
            layout,
            open: self.anim.open_fraction(now),
            height: self.anim.height(now),
            text_alpha: self.anim.text_alpha(now),
            cursor_visible: cursor_visible(now),
        });
        let expansion = self.form_anim.expansion(now);
        let closing = self.form_anim.is_closing(now);
        render_overlay(
            &mut pixmap,
            &self.fonts,
            &self.panel,
            draft.as_ref(),
            &self.layout,
            scale_f,
            expansion,
            closing,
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
        let (source_chunks, _) = source[..length].as_chunks::<4>();
        let (canvas_chunks, _) = canvas[..length].as_chunks_mut::<4>();
        for (src, dst) in source_chunks.iter().zip(canvas_chunks.iter_mut()) {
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

pub fn run(config: &OverlayConfig) -> Result<(), String> {
    let debug = std::env::var_os("STTPIPE_OVERLAY_DEBUG").is_some();
    let selected = parse_overlay_items(&config.items);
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
    let layer_shell = LayerShell::bind(&globals, &qh).map_err(|error| {
        format!("Wayland layer shell (wlr-layer-shell) is unavailable: {error}")
    })?;
    let output_state = OutputState::new(&globals, &qh);
    let seat: Option<wl_seat::WlSeat> = globals.bind(&qh, 1..=8, GlobalData).ok();
    let relative_pointer_manager: Option<
        zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1,
    > = globals.bind(&qh, 1..=1, GlobalData).ok();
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
    let configured_draft = items.iter().any(|item| matches!(item, OverlayItem::Draft));
    let (display_tx, display_rx) = std::sync::mpsc::channel();
    spawn_display_updates(config.socket_path.clone(), display_tx);
    let snapshot = fetch_snapshot(&config.socket_path, POLL_TIMEOUT);
    let reserve_draft = configured_draft || snapshot.draft.is_some();
    let display_values = snapshot.display.clone();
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
        display_values,
        removed_display: BTreeSet::new(),
        display_updates: display_rx,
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
        let mut display_dirty = false;
        while let Ok(update) = app.display_updates.try_recv() {
            display_dirty |= app.apply_display_update(update);
        }
        if now >= next_poll || display_dirty {
            let mut fetched = fetch_status(&config.socket_path, POLL_TIMEOUT);
            if !fetched.connected {
                app.display_values.clear();
                app.removed_display.clear();
            }
            fetched.display = app.display_values.clone();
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
                    let max_width = sttpipe_overlay::layout::DRAFT_MAX_WIDTH as f32
                        - sttpipe_overlay::metrics::SIDE_PADDING * 2.0;
                    let layout = draft_layout(&app.fonts.draft, &draft, max_width);
                    let target_height = draft_box_height(layout.lines.len().max(1));
                    app.shown_draft = Some(draft);
                    app.anim.update(true, target_height, now);
                } else if app.shown_draft.is_some() {
                    app.anim.update(false, 0.0, now);
                }
                let animation_frame = (app.anim.is_animating(now)
                    || app.form_anim.is_animating(now))
                .then_some(now + FRAME_INTERVAL);
                let cursor_frame = app.anim.is_visible(now).then(|| next_cursor_flip(now));
                app.next_frame = animation_frame.into_iter().chain(cursor_frame).min();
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
                let animation_frame = (app.anim.is_animating(now)
                    || app.form_anim.is_animating(now))
                .then_some(now + FRAME_INTERVAL);
                let cursor_frame = app.anim.is_visible(now).then(|| next_cursor_flip(now));
                app.next_frame = animation_frame.into_iter().chain(cursor_frame).min();
            }
        }
        if !app.removed_display.is_empty()
            && app.form == OverlayForm::Dot
            && !app.form_anim.is_animating(now)
        {
            let keys: Vec<String> = std::mem::take(&mut app.removed_display)
                .into_iter()
                .collect();
            let mut changed = false;
            for key in keys {
                changed |= app.display_values.remove(&key).is_some();
            }
            if changed {
                let mut snapshot = app.snapshot.clone();
                snapshot.display = app.display_values.clone();
                let panel = build_panel(&snapshot, &app.items);
                app.snapshot = snapshot;
                if panel != app.panel {
                    app.panel = panel;
                    app.sync_layout(&qh, now);
                    app.needs_redraw = true;
                }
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

        let deadline = app
            .next_frame
            .map_or(next_poll, |frame| next_poll.min(frame));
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
