use std::collections::BTreeMap;
use std::ffi::CStr;
use std::os::fd::AsRawFd;
use std::os::raw::c_char;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Map, Value};
use smithay_client_toolkit::delegate_layer;
use smithay_client_toolkit::delegate_output;
use smithay_client_toolkit::delegate_shm;
use smithay_client_toolkit::globals::GlobalData;
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::client::globals::{registry_queue_init, GlobalListContents};
use smithay_client_toolkit::reexports::client::protocol::{
    wl_compositor, wl_keyboard, wl_output, wl_region, wl_registry, wl_seat, wl_shm, wl_surface,
};
use smithay_client_toolkit::reexports::client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use sttpipe_overlay::draw::{render_leader, OverlayFonts};
use sttpipe_overlay::layout::{
    layout_overlay, resolve_anchor, resolve_output_size, stable_handle_size, Rect,
};
use sttpipe_overlay::metrics::inline_row_width;
use sttpipe_overlay::model::{build_panel, overlay_form, parse_overlay_items, OverlayItem};
use sttpipe_overlay::position::{load_position, position_file_path};
use sttpipe_overlay::snapshot::fetch_snapshot;
use sttpipe_overlay::{layout_leader_for, LeaderLayout, LeaderOrigin, LeaderSection};
use sttpipe_protocol::client::send_command;
use sttpipe_toolkit::config::Config;
use tiny_skia::Pixmap;
use xkbcommon_dl::{
    xkb_context, xkb_context_flags, xkb_key_direction, xkb_keymap, xkb_keymap_compile_flags,
    xkb_keymap_format, xkb_state, xkbcommon_option, XkbCommon,
};

use crate::leader::keymap::{read_keymap, KeymapBytes, MAX_KEYMAP_BYTES};
use crate::leader::keys::canonical_key_name;
use crate::leader::model::{action_request, LeaderAction, LeaderKeymap};
use crate::leader::{check_reply_ok, DISPATCH_TIMEOUT, KEYBINDS_QUERY_TIMEOUT};

/// How long the palette takes to grow out of the overlay pill.
const OPEN_DURATION: Duration = Duration::from_millis(220);

/// evdev keycode for Escape (`KEY_ESC`). Used as a fallback dismiss when no
/// usable keymap is available, so the exclusive grab is never a trap.
const ESCAPE_EVDEV: u32 = 1;

/// What a raw key press should do, decided without the action table so it can
/// be tested without a Wayland connection.
#[derive(Debug, PartialEq, Eq)]
enum KeyDecision {
    /// The key could not be mapped. Do not reset the idle timer: an unusable
    /// keymap or an unnamed keysym must not keep the palette alive forever.
    Ignore,
    /// The key was named but triggers nothing; it still counts as typing.
    Refresh,
    /// Dismiss the palette.
    Close,
    /// Dispatch the action bound to this canonical key name.
    Dispatch(String),
}

/// Decides what a key press does. `name` is the xkb keysym name, or `None` when
/// there is no usable keymap or the keysym is unnamed.
fn decide_key(key: u32, name: Option<&str>) -> KeyDecision {
    let Some(name) = name else {
        // Without a keymap we cannot name keys, so keep the raw Escape keycode
        // as an escape hatch and let the idle timeout handle everything else.
        return if key == ESCAPE_EVDEV {
            KeyDecision::Close
        } else {
            KeyDecision::Ignore
        };
    };
    if name.eq_ignore_ascii_case("escape") {
        return KeyDecision::Close;
    }
    match canonical_key_name(name) {
        Some(key_name) => KeyDecision::Dispatch(key_name),
        None => KeyDecision::Refresh,
    }
}

struct XkbKeyboard {
    handle: &'static XkbCommon,
    context: *mut xkb_context,
    keymap: *mut xkb_keymap,
    state: *mut xkb_state,
}

impl XkbKeyboard {
    fn new(text: &[u8]) -> Result<Self, String> {
        let handle = xkbcommon_option().ok_or_else(|| {
            "libxkbcommon is unavailable (runtime library could not be loaded)".to_string()
        })?;
        let mut bytes = text;
        while bytes.last() == Some(&0) {
            bytes = &bytes[..bytes.len() - 1];
        }
        if bytes.is_empty() {
            return Err("compositor sent an empty keymap".to_string());
        }
        unsafe {
            let context = (handle.xkb_context_new)(xkb_context_flags::XKB_CONTEXT_NO_FLAGS);
            if context.is_null() {
                return Err("failed to create xkbcommon context".to_string());
            }
            let keymap = (handle.xkb_keymap_new_from_buffer)(
                context,
                bytes.as_ptr() as *const c_char,
                bytes.len(),
                xkb_keymap_format::XKB_KEYMAP_FORMAT_TEXT_V1,
                xkb_keymap_compile_flags::XKB_KEYMAP_COMPILE_NO_FLAGS,
            );
            if keymap.is_null() {
                (handle.xkb_context_unref)(context);
                return Err("failed to compile compositor keymap".to_string());
            }
            let state = (handle.xkb_state_new)(keymap);
            if state.is_null() {
                (handle.xkb_keymap_unref)(keymap);
                (handle.xkb_context_unref)(context);
                return Err("failed to create xkbcommon state".to_string());
            }
            Ok(Self {
                handle,
                context,
                keymap,
                state,
            })
        }
    }

    fn update_modifiers(&mut self, depressed: u32, latched: u32, locked: u32, group: u32) {
        unsafe {
            (self.handle.xkb_state_update_mask)(
                self.state, depressed, latched, locked, 0, 0, group,
            );
        }
    }

    fn key_name(&mut self, evdev_key: u32) -> Option<String> {
        let keycode = evdev_key + 8;
        unsafe {
            (self.handle.xkb_state_update_key)(
                self.state,
                keycode,
                xkb_key_direction::XKB_KEY_DOWN,
            );
            let sym = (self.handle.xkb_state_key_get_one_sym)(self.state, keycode);
            if sym == 0 {
                return None;
            }
            let mut buffer = [0 as c_char; 64];
            let len = (self.handle.xkb_keysym_get_name)(sym, buffer.as_mut_ptr(), buffer.len());
            if len <= 0 {
                return None;
            }
            let name = CStr::from_ptr(buffer.as_ptr())
                .to_string_lossy()
                .into_owned();
            if name.is_empty() {
                None
            } else {
                Some(name)
            }
        }
    }
}

impl Drop for XkbKeyboard {
    fn drop(&mut self) {
        unsafe {
            (self.handle.xkb_state_unref)(self.state);
            (self.handle.xkb_keymap_unref)(self.keymap);
            (self.handle.xkb_context_unref)(self.context);
        }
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
    layer: Option<LayerSurface>,
    fonts: OverlayFonts,
    sections: Vec<LeaderSection>,
    layout: LeaderLayout,
    /// Where the overlay pill was when the palette was created, so the palette
    /// can open beside it and grow out of it.
    origin: Option<LeaderOrigin>,
    actions: BTreeMap<String, LeaderAction>,
    socket_path: PathBuf,
    timeout: Duration,
    scale: u32,
    width: u32,
    height: u32,
    configured: bool,
    needs_redraw: bool,
    /// When the opening animation started, set on the first frame drawn.
    opened_at: Option<Instant>,
    /// Whether the opening animation is still running.
    opening: bool,
    /// Extra re-commits left, so the compositor places the surface on an output.
    placement_retries: u8,
    closed: bool,
    error: Option<String>,
    pending_action: Option<(String, Map<String, Value>)>,
    _seat: Option<wl_seat::WlSeat>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    xkb: Option<XkbKeyboard>,
    deadline: Instant,
}

impl App {
    fn current_output_size(&self) -> (i32, i32) {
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
        resolve_output_size(entered, fallback)
    }

    fn output_scale(&self) -> u32 {
        let entered = self
            .surface_output
            .as_ref()
            .and_then(|output| self.output_state.info(output))
            .map(|info| info.scale_factor.max(1) as u32);
        let fallback = self
            .output_state
            .outputs()
            .filter_map(|output| self.output_state.info(&output))
            .map(|info| info.scale_factor.max(1) as u32)
            .max()
            .unwrap_or(1);
        entered
            .unwrap_or(fallback)
            .clamp(1, sttpipe_overlay::MAX_BUFFER_SCALE)
    }

    fn apply_layer_layout(&self, qh: &QueueHandle<Self>) {
        let Some(layer) = self.layer.as_ref() else {
            return;
        };
        layer.set_anchor(Anchor::TOP | Anchor::LEFT);
        layer.set_size(self.width, self.height);
        layer.set_margin(self.layout.surface_pos.1, 0, 0, self.layout.surface_pos.0);
        layer.set_exclusive_zone(0);
        layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        let region = self.compositor.create_region(qh, ());
        region.add(0, 0, self.width as i32, self.height as i32);
        layer.set_input_region(Some(&region));
        region.destroy();
    }

    /// Releases the layer surface and keyboard grab so the compositor can
    /// dismiss the palette before we block on the daemon dispatch reply.
    fn teardown(&mut self, conn: &Connection) {
        if let Some(keyboard) = self.keyboard.take() {
            if keyboard.version() >= 3 {
                keyboard.release();
            }
        }
        self.xkb = None;
        self.layer = None;
        self.surface.destroy();
        let _ = conn.flush();
    }

    fn sync_layout(&mut self, qh: &QueueHandle<Self>) -> bool {
        let layout = layout_leader_for(
            &self.fonts.ui,
            &self.sections,
            self.current_output_size(),
            self.origin,
        );
        let scale = self.output_scale();
        let changed = layout != self.layout || scale != self.scale;
        self.layout = layout;
        self.width = layout.surface_size.0;
        self.height = layout.surface_size.1;
        self.scale = scale;
        if changed {
            self.apply_layer_layout(qh);
        }
        changed
    }

    fn handle_key(&mut self, key: u32) {
        let name = match self.xkb.as_mut() {
            Some(xkb) => xkb.key_name(key),
            None => None,
        };
        match decide_key(key, name.as_deref()) {
            KeyDecision::Ignore => {}
            KeyDecision::Refresh => {
                self.deadline = Instant::now() + self.timeout;
            }
            KeyDecision::Close => {
                self.deadline = Instant::now() + self.timeout;
                self.closed = true;
            }
            KeyDecision::Dispatch(key_name) => {
                self.deadline = Instant::now() + self.timeout;
                if let Some(action) = self.actions.get(&key_name) {
                    self.pending_action = Some(action_request(action));
                    self.closed = true;
                }
            }
        }
    }

    /// Fraction of the opening animation: 0 is a pill-sized bar, 1 is the fully
    /// open palette. The clock starts on the first frame drawn.
    fn open_fraction(&mut self) -> f32 {
        let start = *self.opened_at.get_or_insert_with(Instant::now);
        let elapsed = Instant::now().saturating_duration_since(start);
        (elapsed.as_secs_f32() / OPEN_DURATION.as_secs_f32()).clamp(0.0, 1.0)
    }

    fn draw(&mut self) -> Result<(), String> {
        let open = self.open_fraction();
        self.opening = open < 1.0;
        let scale = self.scale.max(1);
        if self.surface.version() >= 3 {
            self.surface.set_buffer_scale(scale as i32);
        }
        let width = self.width.max(1) * scale;
        let height = self.height.max(1) * scale;
        let mut pixmap = Pixmap::new(width, height)
            .ok_or_else(|| "failed to allocate leader pixmap".to_string())?;
        render_leader(
            &mut pixmap,
            &self.fonts,
            &self.sections,
            &self.layout,
            scale as f32,
            open,
        );
        let stride = (width * 4) as i32;
        // Every slot may still be held by the compositor if it has not drawn
        // the surface yet. Skip the frame instead of failing, and try again on
        // the next repaint.
        let Ok((buffer, canvas)) = self.pool.create_buffer(
            width as i32,
            height as i32,
            stride,
            wl_shm::Format::Argb8888,
        ) else {
            return Ok(());
        };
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
            .map_err(|error| format!("failed to attach leader buffer: {error}"))?;
        self.surface.damage(0, 0, width as i32, height as i32);
        self.surface.commit();
        Ok(())
    }
}

/// Where the overlay pill is, and what the overlay is occupying beside it, so
/// the palette can open clear of it the way the draft card does.
///
/// Mirrors the overlay's own placement: the same item list, snapshot and saved
/// drag anchor, so a pill that has been dragged (or is showing as a dot rather
/// than a pill) is still matched.
fn leader_origin(config: &Config, fonts: &OverlayFonts, output_size: (i32, i32)) -> LeaderOrigin {
    let snapshot = fetch_snapshot(&config.socket_path, KEYBINDS_QUERY_TIMEOUT);
    let selected = parse_overlay_items(&config.overlay_items);
    let draft_configured = selected
        .items
        .iter()
        .any(|item| matches!(item, OverlayItem::Draft));
    let panel = build_panel(&snapshot, &selected.items);
    let form = overlay_form(&snapshot, &panel);
    let row_width = inline_row_width(&fonts.ui, &panel.items);
    let saved = position_file_path().as_deref().and_then(load_position);
    let anchor = resolve_anchor(saved, stable_handle_size(row_width), output_size);
    let reserve_card = draft_configured || snapshot.draft.is_some();
    let overlay = layout_overlay(anchor, output_size, form, row_width, reserve_card);
    // `handle_rect` and `card_rect` are surface-local.
    let to_output = |rect: Rect| Rect {
        x: overlay.surface_pos.0 + rect.x,
        y: overlay.surface_pos.1 + rect.y,
        width: rect.width,
        height: rect.height,
    };
    let pill = to_output(overlay.handle_rect);
    // Only count the card when a draft is actually showing: with the card
    // merely reserved the band is empty, and the palette should sit beside the
    // pill rather than being pushed past the space it reserves.
    let occupied = match overlay.card_rect {
        Some(card) if snapshot.draft.is_some() => {
            let card = to_output(card);
            let left = pill.x.min(card.x);
            let top = pill.y.min(card.y);
            let right = (pill.x + pill.width).max(card.x + card.width);
            let bottom = (pill.y + pill.height).max(card.y + card.height);
            Rect {
                x: left,
                y: top,
                width: right - left,
                height: bottom - top,
            }
        }
        _ => pill,
    };
    LeaderOrigin { pill, occupied }
}

pub(super) fn run(config: &Config, keymap: LeaderKeymap, timeout: Duration) -> Result<(), String> {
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

    let surface = compositor.create_surface(&qh, ());
    let layer = layer_shell.create_layer_surface(
        &qh,
        surface.clone(),
        Layer::Overlay,
        Some("sttpipe-leader"),
        None,
    );
    let fonts = OverlayFonts::load()?;

    let output_size = resolve_output_size(
        None,
        output_state
            .outputs()
            .filter_map(|output| output_state.info(&output))
            .filter_map(|info| info.logical_size)
            .find(|(width, height)| *width > 0 && *height > 0),
    );
    let scale = output_state
        .outputs()
        .filter_map(|output| output_state.info(&output))
        .map(|info| info.scale_factor.max(1) as u32)
        .max()
        .unwrap_or(1)
        .clamp(1, sttpipe_overlay::MAX_BUFFER_SCALE);

    let sections = keymap.sections;
    let origin = leader_origin(config, &fonts, output_size);
    let layout = layout_leader_for(&fonts.ui, &sections, output_size, Some(origin));
    let width = layout.surface_size.0;
    let height = layout.surface_size.1;

    // Room for several frames so the repaint retries below cannot exhaust the
    // pool before the compositor starts releasing buffers.
    let pool_bytes = (width as usize).max(1)
        * (height as usize).max(1)
        * 4
        * scale as usize
        * scale as usize
        * 6;
    let pool = SlotPool::new(pool_bytes, &shm)
        .map_err(|error| format!("failed to allocate Wayland shared memory pool: {error}"))?;

    let mut app = App {
        shm,
        _layer_shell: layer_shell,
        compositor,
        output_state,
        surface_output: None,
        pool,
        surface,
        layer: Some(layer),
        fonts,
        sections,
        layout,
        origin: Some(origin),
        actions: keymap.actions,
        socket_path: config.socket_path.clone(),
        timeout,
        scale,
        width,
        height,
        configured: false,
        needs_redraw: false,
        opened_at: None,
        opening: false,
        placement_retries: 40,
        closed: false,
        error: None,
        pending_action: None,
        _seat: seat,
        keyboard: None,
        xkb: None,
        deadline: Instant::now() + timeout,
    };
    app.sync_layout(&qh);
    app.apply_layer_layout(&qh);
    app.surface.commit();

    loop {
        event_queue
            .flush()
            .map_err(|error| format!("Wayland flush failed: {error}"))?;
        event_queue
            .dispatch_pending(&mut app)
            .map_err(|error| format!("Wayland dispatch failed: {error}"))?;
        if let Some(error) = app.error.take() {
            return Err(error);
        }
        if app.closed {
            break;
        }
        if Instant::now() >= app.deadline {
            break;
        }
        if app.configured && (app.needs_redraw || app.placement_retries > 0 || app.opening) {
            app.draw()?;
            app.needs_redraw = false;
            // A freshly-mapped layer surface is only placed on its output
            // after a further commit or two, so keep repainting on a short
            // timer regardless of damage. `wl_surface.enter` is not a usable
            // signal here: compositors send it for unplaced layer surfaces
            // too, so it cannot be used to stop early.
            app.placement_retries = app.placement_retries.saturating_sub(1);
        }

        let remaining = app.deadline.saturating_duration_since(Instant::now());
        let poll_cap = if app.opening {
            // Repaint quickly while the palette is growing out of the pill.
            Duration::from_millis(16)
        } else if app.placement_retries > 0 {
            Duration::from_millis(50)
        } else {
            remaining
        };
        let timeout_ms = poll_cap.min(remaining).as_millis().min(i32::MAX as u128) as i32;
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

    let pending_action = app.pending_action.take();
    let socket_path = app.socket_path.clone();
    app.teardown(&conn);
    drop(app);
    if let Some((command, fields)) = pending_action {
        let reply = send_command(&socket_path, &command, DISPATCH_TIMEOUT, fields)?;
        check_reply_ok(&reply, "command failed")?;
    }
    Ok(())
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for App {
    fn event(
        _state: &mut Self,
        _proxy: &wl_registry::WlRegistry,
        _event: wl_registry::Event,
        _data: &GlobalListContents,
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
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_surface::Event::Enter { output }
                if state.surface_output.as_ref() != Some(&output) =>
            {
                state.surface_output = Some(output);
                state.sync_layout(qh);
                state.needs_redraw = true;
            }
            wl_surface::Event::Leave { output }
                if state.surface_output.as_ref() == Some(&output) =>
            {
                state.surface_output = None;
                state.sync_layout(qh);
                state.needs_redraw = true;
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
            if capabilities.contains(wl_seat::Capability::Keyboard) {
                if state.keyboard.is_none() {
                    state.keyboard = Some(seat.get_keyboard(qh, ()));
                }
            } else if let Some(keyboard) = state.keyboard.take() {
                if keyboard.version() >= 3 {
                    keyboard.release();
                }
            }
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for App {
    fn event(
        state: &mut Self,
        _keyboard: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap { format, fd, size } => {
                if !matches!(format, WEnum::Value(wl_keyboard::KeymapFormat::XkbV1)) {
                    eprintln!(
                        "sttpipe leader: ignoring keymap in an unsupported format; \
                         the palette can only be dismissed by pressing Escape or waiting"
                    );
                    return;
                }
                let mut file = std::fs::File::from(fd);
                let bytes = match read_keymap(&mut file, size) {
                    Ok(KeymapBytes::Text(bytes)) => bytes,
                    Ok(KeymapBytes::Empty) => {
                        eprintln!(
                            "sttpipe leader: compositor sent an empty keymap (size {size}); \
                             keys are unavailable"
                        );
                        return;
                    }
                    Ok(KeymapBytes::TooLarge(size)) => {
                        eprintln!(
                            "sttpipe leader: refusing to read a {size} byte keymap \
                             (limit {MAX_KEYMAP_BYTES}); keys are unavailable"
                        );
                        return;
                    }
                    Err(error) => {
                        eprintln!(
                            "sttpipe leader: failed to read compositor keymap: {error}; \
                             keys are unavailable"
                        );
                        return;
                    }
                };
                match XkbKeyboard::new(&bytes) {
                    Ok(xkb) => state.xkb = Some(xkb),
                    Err(error) => {
                        eprintln!(
                            "sttpipe leader: unusable compositor keymap: {error}; \
                             keys are unavailable"
                        );
                    }
                }
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                if let Some(xkb) = state.xkb.as_mut() {
                    xkb.update_modifiers(mods_depressed, mods_latched, mods_locked, group);
                }
            }
            wl_keyboard::Event::Key {
                key,
                state: key_state,
                ..
            } => {
                if matches!(key_state, WEnum::Value(wl_keyboard::KeyState::Pressed)) {
                    state.handle_key(key);
                }
            }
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
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _layer: &LayerSurface) {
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
        self.sync_layout(qh);
        self.configured = true;
        self.needs_redraw = true;
    }
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
        self.sync_layout(qh);
        self.needs_redraw = true;
    }

    fn update_output(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
        self.sync_layout(qh);
        self.needs_redraw = true;
    }

    fn output_destroyed(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
        self.sync_layout(qh);
        self.needs_redraw = true;
    }
}

delegate_shm!(App);
delegate_layer!(App);
delegate_output!(App);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unnamed_key_without_a_keymap_is_ignored_so_it_cannot_hold_the_palette_open() {
        assert_eq!(decide_key(30, None), KeyDecision::Ignore);
    }

    #[test]
    fn the_raw_escape_keycode_closes_without_a_keymap() {
        assert_eq!(decide_key(ESCAPE_EVDEV, None), KeyDecision::Close);
    }

    #[test]
    fn a_named_escape_closes() {
        assert_eq!(decide_key(1, Some("Escape")), KeyDecision::Close);
        assert_eq!(decide_key(1, Some("escape")), KeyDecision::Close);
    }

    #[test]
    fn a_bound_key_dispatches_its_canonical_name() {
        assert_eq!(
            decide_key(38, Some("l")),
            KeyDecision::Dispatch("l".to_string())
        );
        assert_eq!(
            decide_key(28, Some("Return")),
            KeyDecision::Dispatch("enter".to_string())
        );
    }

    #[test]
    fn a_named_modifier_refreshes_without_dispatching() {
        assert_eq!(decide_key(50, Some("Shift_L")), KeyDecision::Refresh);
    }
}
