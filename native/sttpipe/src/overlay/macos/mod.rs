use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::ptr;
use std::rc::{Rc, Weak};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{class, define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSColor, NSEvent,
    NSGraphicsContext, NSPanel, NSScreen, NSStatusWindowLevel, NSView, NSWindowCollectionBehavior,
    NSWindowStyleMask,
};
use objc2_core_foundation::{CFData, CFRetained};
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGContext, CGDataProvider, CGImage,
    CGImageAlphaInfo,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSTimer};
use sttpipe_overlay::anim::{DraftAnimation, FormAnimation, FRAME_INTERVAL};
use sttpipe_overlay::draft::{
    cursor_visible, draft_box_height, draft_layout, next_cursor_flip, DraftGate, DraftRender,
};
use sttpipe_overlay::drag::{
    apply_absolute_drag_motion, drag_mode, finish_active_drag, DragMode, DragState,
};
use sttpipe_overlay::draw::{render_overlay, OverlayFonts};
use sttpipe_overlay::layout::{
    draft_card_reserved, layout_overlay, layout_overlay_animated, resolve_anchor,
    stable_handle_size, OverlayLayout,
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
use sttpipe_protocol::display::DisplayPrimitive;
use sttpipe_protocol::overlay::OverlayConfig;
use tiny_skia::Pixmap;

const DRAG_LOG_INTERVAL: Duration = Duration::from_millis(100);
const POLL_INTERVAL: Duration = Duration::from_millis(80);

struct App {
    socket_path: PathBuf,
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
    needs_redraw: bool,
    next_frame: Option<Instant>,
    next_poll: Instant,
    pointer_pos: (f64, f64),
    drag: Option<DragState>,
    preferred_anchor: (i32, i32),
    anchor: (i32, i32),
    anchor_explicit: bool,
    output_size: (i32, i32),
    layout: OverlayLayout,
    committed_surface_pos: (i32, i32),
    position_path: Option<PathBuf>,
    debug: bool,
    last_drag_log: Option<Instant>,
    screen_frame: NSRect,
    view: Retained<OverlayView>,
    window: Retained<OverlayPanel>,
    ignores_mouse: bool,
    error: Option<String>,
}

struct ViewIvars {
    state: RefCell<Weak<RefCell<App>>>,
    image: RefCell<Option<CFRetained<CGImage>>>,
}

impl Default for ViewIvars {
    fn default() -> Self {
        Self {
            state: RefCell::new(Weak::new()),
            image: RefCell::new(None),
        }
    }
}

define_class!(
    // SAFETY:
    // - NSPanel has no subclassing requirements beyond those of NSWindow.
    // - `OverlayPanel` does not implement `Drop` and has no ivars.
    #[unsafe(super = NSPanel)]
    #[thread_kind = MainThreadOnly]
    struct OverlayPanel;

    impl OverlayPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            false
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            false
        }
    }
);

define_class!(
    // SAFETY:
    // - NSView has no subclassing requirements beyond those of NSResponder.
    // - `OverlayView` does not implement `Drop`; ivars are initialized with
    //   `set_ivars` before `initWithFrame:` runs.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = ViewIvars]
    struct OverlayView;

    impl OverlayView {
        #[unsafe(method(isOpaque))]
        fn is_opaque(&self) -> bool {
            false
        }

        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            false
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            false
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty_rect: NSRect) {
            let Some(context) = NSGraphicsContext::currentContext() else {
                return;
            };
            let image = self.ivars().image.borrow();
            let Some(image) = image.as_deref() else {
                return;
            };
            let cg_context = context.CGContext();
            CGContext::draw_image(Some(&cg_context), self.bounds(), Some(image));
        }

        #[unsafe(method(viewDidChangeBackingProperties))]
        fn view_did_change_backing_properties(&self) {
            with_app(self, |app| app.needs_redraw = true);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let position = pointer_location(self, event);
            with_app(self, |app| app.pointer_pressed(position));
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            let position = pointer_location(self, event);
            with_app(self, |app| app.pointer_moved(position));
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {
            with_app(self, |app| app.pointer_released());
        }
    }
);

struct TimerTargetIvars {
    state: RefCell<Weak<RefCell<App>>>,
}

define_class!(
    // SAFETY:
    // - NSObject has no subclassing requirements.
    // - `TimerTarget` does not implement `Drop`.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = TimerTargetIvars]
    struct TimerTarget;

    impl TimerTarget {
        #[unsafe(method(tick:))]
        fn tick(&self, _timer: &NSTimer) {
            let weak = self.ivars().state.borrow().clone();
            let Some(state) = weak.upgrade() else {
                return;
            };
            let result = {
                let mut app = state.borrow_mut();
                app.tick(Instant::now())
            };
            if let Err(error) = result {
                let mut app = state.borrow_mut();
                app.error = Some(error);
                NSApplication::sharedApplication(self.mtm()).stop(None);
            }
        }
    }
);

fn pointer_location(view: &OverlayView, event: &NSEvent) -> (f64, f64) {
    let point = view.convertPoint_fromView(event.locationInWindow(), None);
    let height = view.bounds().size.height;
    (point.x, height - point.y)
}

fn with_app(view: &OverlayView, f: impl FnOnce(&mut App)) {
    let weak = view.ivars().state.borrow().clone();
    if let Some(state) = weak.upgrade() {
        if let Ok(mut app) = state.try_borrow_mut() {
            f(&mut app);
        }
    }
}

fn debug_log(enabled: bool, message: &str) {
    if enabled {
        eprintln!("sttpipe overlay: {message}");
    }
}

fn window_frame_for(screen_frame: NSRect, surface_pos: (i32, i32), size: (u32, u32)) -> NSRect {
    let width = size.0 as f64;
    let height = size.1 as f64;
    let screen_top = screen_frame.origin.y + screen_frame.size.height;
    let x = screen_frame.origin.x + surface_pos.0 as f64;
    let y = screen_top - surface_pos.1 as f64 - height;
    NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
}

impl App {
    fn view_scale(&self) -> u32 {
        self.view
            .window()
            .map(|window| window.backingScaleFactor())
            .unwrap_or(1.0)
            .round()
            .max(1.0) as u32
    }

    fn apply_window_layout(&mut self) {
        let size = (self.layout.surface_size.0, self.layout.surface_size.1);
        let frame = window_frame_for(self.screen_frame, self.layout.surface_pos, size);
        self.window.setFrame_display(frame, true);
        self.view.setFrame(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(size.0 as f64, size.1 as f64),
        ));
        self.committed_surface_pos = self.layout.surface_pos;
    }

    fn sync_layout(&mut self, now: Instant) -> bool {
        let output_size = self.output_size;
        let row_width = inline_row_width(&self.fonts.ui, &self.panel.items);
        let stable_size = stable_handle_size(row_width);
        let anchor = resolve_anchor(
            self.anchor_explicit.then_some(self.preferred_anchor),
            stable_size,
            output_size,
        );
        self.anchor = anchor;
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
        self.apply_window_layout();
        true
    }

    fn save_anchor(&self) {
        if let Some(path) = &self.position_path {
            if let Err(error) = save_position(path, self.preferred_anchor) {
                eprintln!("sttpipe overlay: failed to save position: {error}");
            }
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

    fn pointer_pressed(&mut self, position: (f64, f64)) {
        self.pointer_pos = position;
        if self.drag.is_some() {
            return;
        }
        if self.layout.hit_rect.contains(position) {
            let mode = drag_mode(false);
            self.drag = Some(DragState::begin(
                position,
                self.committed_surface_pos,
                self.anchor,
                mode,
            ));
            self.debug_drag("press", Instant::now());
        }
    }

    fn pointer_moved(&mut self, position: (f64, f64)) {
        self.pointer_pos = position;
        let handle_size = (
            self.layout.handle_rect.width,
            self.layout.handle_rect.height,
        );
        let motion = match self.drag.as_mut() {
            Some(drag) => apply_absolute_drag_motion(
                drag,
                position,
                self.committed_surface_pos,
                handle_size,
                self.output_size,
            )
            .map(|new_anchor| (new_anchor, drag.moved)),
            None => None,
        };
        let Some((new_anchor, moved)) = motion else {
            return;
        };
        let now = Instant::now();
        if moved {
            self.debug_drag("motion", now);
            if new_anchor != self.anchor {
                self.anchor = new_anchor;
                self.preferred_anchor = new_anchor;
                self.anchor_explicit = true;
                self.sync_layout(now);
                self.needs_redraw = true;
            }
        }
    }

    fn pointer_released(&mut self) {
        if self.drag.is_none() {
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
            self.view_scale(),
        );
    }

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

    fn update_click_through(&mut self) {
        let inside = if self.drag.is_some() {
            true
        } else {
            let mouse: NSPoint = unsafe { msg_send![class!(NSEvent), mouseLocation] };
            let frame = self.window.frame();
            let local = (
                mouse.x - frame.origin.x,
                frame.size.height - (mouse.y - frame.origin.y),
            );
            self.layout.hit_rect.contains(local)
        };
        let ignore = !inside;
        if ignore != self.ignores_mouse {
            self.window.setIgnoresMouseEvents(ignore);
            self.ignores_mouse = ignore;
        }
    }

    fn tick(&mut self, now: Instant) -> Result<(), String> {
        self.update_click_through();
        let mut display_dirty = false;
        while let Ok(update) = self.display_updates.try_recv() {
            display_dirty |= self.apply_display_update(update);
        }
        if now >= self.next_poll || display_dirty {
            let mut fetched = fetch_status(&self.socket_path, POLL_TIMEOUT);
            if !fetched.connected {
                self.display_values.clear();
                self.removed_display.clear();
            }
            fetched.display = self.display_values.clone();
            if fetched != self.snapshot {
                debug_log(
                    self.debug,
                    &format!(
                        "snapshot connected={} state={} tag={:?} level={:.3}",
                        fetched.connected, fetched.state, fetched.tag, fetched.input_level
                    ),
                );
                let panel = build_panel(&fetched, &self.items);
                let form = overlay_form(&fetched, &panel);
                self.form_anim.update(form == OverlayForm::Pill, now);
                let recording = fetched.connected && fetched.state == "recording";
                let has_content = panel.draft.is_some();
                let present = self.draft_gate.update(recording, has_content);
                if present {
                    let draft = panel.draft.clone().unwrap_or_default();
                    let max_width = sttpipe_overlay::layout::DRAFT_MAX_WIDTH as f32
                        - sttpipe_overlay::metrics::SIDE_PADDING * 2.0;
                    let layout = draft_layout(&self.fonts.draft, &draft, max_width);
                    let target_height = draft_box_height(layout.lines.len().max(1));
                    self.shown_draft = Some(draft);
                    self.anim.update(true, target_height, now);
                } else if self.shown_draft.is_some() {
                    self.anim.update(false, 0.0, now);
                }
                let animation_frame = (self.anim.is_animating(now)
                    || self.form_anim.is_animating(now))
                .then_some(now + FRAME_INTERVAL);
                let cursor_frame = self.anim.is_visible(now).then(|| next_cursor_flip(now));
                self.next_frame = animation_frame.into_iter().chain(cursor_frame).min();
                self.panel = panel;
                self.form = form;
                self.snapshot = fetched;
                self.sync_layout(now);
                self.needs_redraw = true;
            }
            self.next_poll = now + POLL_INTERVAL;
        }

        if let Some(frame_at) = self.next_frame {
            if now >= frame_at {
                self.needs_redraw = true;
                let animation_frame = (self.anim.is_animating(now)
                    || self.form_anim.is_animating(now))
                .then_some(now + FRAME_INTERVAL);
                let cursor_frame = self.anim.is_visible(now).then(|| next_cursor_flip(now));
                self.next_frame = animation_frame.into_iter().chain(cursor_frame).min();
            }
        }
        if !self.removed_display.is_empty()
            && self.form == OverlayForm::Dot
            && !self.form_anim.is_animating(now)
        {
            let keys: Vec<String> = std::mem::take(&mut self.removed_display)
                .into_iter()
                .collect();
            let mut changed = false;
            for key in keys {
                changed |= self.display_values.remove(&key).is_some();
            }
            if changed {
                let mut snapshot = self.snapshot.clone();
                snapshot.display = self.display_values.clone();
                let panel = build_panel(&snapshot, &self.items);
                self.snapshot = snapshot;
                if panel != self.panel {
                    self.panel = panel;
                    self.sync_layout(now);
                    self.needs_redraw = true;
                }
            }
        }

        if self.sync_layout(now) {
            self.needs_redraw = true;
        }

        if self.needs_redraw {
            let visible = self.anim.is_visible(now);
            self.draw(now)?;
            self.needs_redraw = false;
            if !visible {
                self.shown_draft = None;
            }
        }
        Ok(())
    }

    fn draw(&mut self, now: Instant) -> Result<(), String> {
        let scale = self.view_scale();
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

        let bytes = pixmap.data();
        let length =
            isize::try_from(bytes.len()).map_err(|_| "overlay pixmap is too large".to_string())?;
        let data = unsafe { CFData::new(None, bytes.as_ptr(), length) }
            .ok_or_else(|| "failed to allocate overlay image data".to_string())?;
        let provider = CGDataProvider::with_cf_data(Some(&data))
            .ok_or_else(|| "failed to create overlay image provider".to_string())?;
        let color_space = CGColorSpace::new_device_rgb()
            .ok_or_else(|| "failed to create overlay color space".to_string())?;
        let bitmap_info = CGBitmapInfo::from_bits_retain(CGImageAlphaInfo::PremultipliedLast.0);
        let image = unsafe {
            CGImage::new(
                width as usize,
                height as usize,
                8,
                32,
                (width * 4) as usize,
                Some(&color_space),
                bitmap_info,
                Some(&provider),
                ptr::null(),
                false,
                CGColorRenderingIntent::RenderingIntentDefault,
            )
        }
        .ok_or_else(|| "failed to create overlay image".to_string())?;
        self.view.ivars().image.replace(Some(image));
        self.view.setNeedsDisplay(true);
        Ok(())
    }
}

pub fn run(config: &OverlayConfig) -> Result<(), String> {
    let mtm =
        MainThreadMarker::new().ok_or_else(|| "overlay must run on the main thread".to_string())?;
    let debug = std::env::var_os("STTPIPE_OVERLAY_DEBUG").is_some();
    let selected = parse_overlay_items(&config.items);
    for skipped in &selected.skipped {
        eprintln!("sttpipe overlay: ignoring unknown overlay item: {skipped}");
    }
    let items = selected.items;
    debug_log(debug, &format!("starting with {} items", items.len()));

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

    let screen_frame = NSScreen::mainScreen(mtm)
        .map(|screen| screen.frame())
        .unwrap_or_else(|| NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1920.0, 1080.0)));
    let output_size = (
        screen_frame.size.width.round().max(1.0) as i32,
        screen_frame.size.height.round().max(1.0) as i32,
    );
    let position_path = position_file_path();
    let saved = position_path.as_deref().and_then(load_position);
    let anchor_explicit = saved.is_some();
    let stable_size = stable_handle_size(row_width);
    let preferred_anchor = saved.unwrap_or_else(|| resolve_anchor(None, stable_size, output_size));
    let anchor = resolve_anchor(
        anchor_explicit.then_some(preferred_anchor),
        stable_size,
        output_size,
    );
    let layout = layout_overlay(
        anchor,
        output_size,
        form,
        row_width,
        draft_card_reserved(reserve_draft, form, false),
    );
    let width = layout.surface_size.0;
    let height = layout.surface_size.1;

    let ns_app = NSApplication::sharedApplication(mtm);
    let _ = ns_app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    ns_app.finishLaunching();

    let initial_rect = window_frame_for(screen_frame, layout.surface_pos, (width, height));
    let view_alloc = mtm.alloc::<OverlayView>().set_ivars(ViewIvars::default());
    let view: Retained<OverlayView> = unsafe {
        msg_send![
            super(view_alloc),
            initWithFrame: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width as f64, height as f64))
        ]
    };

    let panel_alloc = mtm.alloc::<OverlayPanel>().set_ivars(());
    let window: Retained<OverlayPanel> = unsafe {
        msg_send![
            super(panel_alloc),
            initWithContentRect: initial_rect,
            styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            backing: NSBackingStoreType::Buffered,
            defer: false
        ]
    };
    window.setOpaque(false);
    let clear = NSColor::clearColor();
    window.setBackgroundColor(Some(&clear));
    window.setHasShadow(false);
    window.setLevel(NSStatusWindowLevel);
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    window.setMovable(false);
    window.setMovableByWindowBackground(false);
    window.setHidesOnDeactivate(false);
    window.setIgnoresMouseEvents(false);
    window.setAcceptsMouseMovedEvents(false);
    window.setFloatingPanel(true);
    window.setBecomesKeyOnlyIfNeeded(true);
    unsafe { window.setReleasedWhenClosed(false) };
    window.setContentView(Some(&view));
    window.setFrame_display(initial_rect, true);
    view.setFrame(NSRect::new(
        NSPoint::new(0.0, 0.0),
        NSSize::new(width as f64, height as f64),
    ));

    let state = Rc::new(RefCell::new(App {
        socket_path: config.socket_path.clone(),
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
        needs_redraw: true,
        next_frame: None,
        next_poll: Instant::now(),
        pointer_pos: (0.0, 0.0),
        drag: None,
        preferred_anchor,
        anchor,
        anchor_explicit,
        output_size,
        layout,
        committed_surface_pos: layout.surface_pos,
        position_path,
        debug,
        last_drag_log: None,
        screen_frame,
        view: view.clone(),
        window: window.clone(),
        ignores_mouse: false,
        error: None,
    }));
    view.ivars().state.replace(Rc::downgrade(&state));

    window.orderFrontRegardless();

    let timer_target_alloc = mtm.alloc::<TimerTarget>().set_ivars(TimerTargetIvars {
        state: RefCell::new(Rc::downgrade(&state)),
    });
    let timer_target: Retained<TimerTarget> = unsafe { msg_send![super(timer_target_alloc), init] };
    let target: &AnyObject = &timer_target;
    let _timer = unsafe {
        NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
            FRAME_INTERVAL.as_secs_f64(),
            target,
            sel!(tick:),
            None,
            true,
        )
    };

    ns_app.run();

    let error = state.borrow().error.clone();
    if let Some(error) = error {
        return Err(error);
    }
    Ok(())
}
