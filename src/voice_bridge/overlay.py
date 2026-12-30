from __future__ import annotations

import math
import os
import sys
import threading
import traceback
from dataclasses import dataclass
from typing import Any

from voice_bridge.config import DEFAULT_OVERLAY_BINDS, Config
from voice_bridge.formatting import TAGS
from voice_bridge.niri import read_niri_binds
from voice_bridge.server import send_command

POLL_INTERVAL_S = 0.08
POLL_TIMEOUT_S = 1.0
PANEL_WIDTH = 300
PANEL_HEIGHT = 210
METER_FRAME_MS = 16
METER_TIME_CONSTANT_S = 0.08
METER_SNAP = 0.001

CSS = """
window.overlay {
  background-color: rgba(21, 23, 29, 0.92);
  border: 1px solid rgba(255, 255, 255, 0.10);
  border-radius: 12px;
}
window.overlay .panel { padding: 14px; }
window.overlay label {
  color: #e6e8ee;
  font-family: monospace;
  font-size: 12px;
}
window.overlay .headline { font-weight: 700; }
window.overlay .caption { color: #8f96a3; font-size: 10px; }
window.overlay .dot { font-size: 13px; }
window.overlay.recording .dot,
window.overlay.recording .headline { color: #7dd3fc; }
window.overlay.idle .dot { color: #6b7280; }
window.overlay.idle .headline { color: #9aa3b2; }
window.overlay.offline .dot,
window.overlay.offline .headline { color: #f87171; }
window.overlay .key { color: #c4b5fd; }
window.overlay .action { color: #d7dae0; }
progressbar.meter > trough {
  min-height: 8px;
  background-color: rgba(255, 255, 255, 0.08);
  border: none;
  border-radius: 4px;
}
progressbar.meter > trough > progress {
  min-height: 8px;
  background-color: #475569;
  border-radius: 4px;
}
window.overlay.recording progressbar.meter > trough > progress { background-color: #38bdf8; }
"""


class OverlayUnavailable(RuntimeError):
    pass


@dataclass(frozen=True)
class OverlaySnapshot:
    connected: bool
    state: str = "idle"
    tag: str = "prose"
    input_level: float = 0.0


@dataclass(frozen=True)
class ViewState:
    headline: str
    meter: float
    style: str


OFFLINE = OverlaySnapshot(connected=False)


def _debug(message: str) -> None:
    if os.environ.get("VOICE_BRIDGE_OVERLAY_DEBUG"):
        print(f"voice-bridge overlay: {message}", file=sys.stderr, flush=True)


def _level(raw: object) -> float:
    try:
        value = float(raw)  # type: ignore[arg-type]
    except (TypeError, ValueError):
        return 0.0
    if not math.isfinite(value):
        return 0.0
    return min(1.0, max(0.0, value))


def snapshot_from_reply(reply: object) -> OverlaySnapshot:
    if not isinstance(reply, dict) or reply.get("ok") is not True:
        return OFFLINE
    state = reply.get("state")
    tag = reply.get("tag")
    if state not in ("idle", "recording") or tag not in TAGS:
        return OFFLINE
    return OverlaySnapshot(True, state, tag, _level(reply.get("input_level", 0.0)))


def smooth_meter(current: float, target: float, dt: float) -> float:
    """Ease the displayed meter toward its latest target."""
    if dt <= 0.0:
        return current
    alpha = 1.0 - math.exp(-dt / METER_TIME_CONSTANT_S)
    value = current + (target - current) * alpha
    value = min(1.0, max(0.0, value))
    if abs(value - target) < METER_SNAP:
        return target
    return value


def render_snapshot(snapshot: OverlaySnapshot) -> ViewState:
    if not snapshot.connected:
        return ViewState("OFFLINE", 0.0, "offline")
    if snapshot.state == "recording":
        return ViewState(
            f"RECORDING · {snapshot.tag}",
            min(1.0, max(0.0, snapshot.input_level)),
            "recording",
        )
    return ViewState(f"IDLE · {snapshot.tag}", 0.0, "idle")


def resolve_overlay_binds(config: Config) -> tuple[tuple[str, str], ...]:
    if config.overlay_binds is not None:
        return config.overlay_binds
    binds = read_niri_binds(config.niri_config_path)
    return binds or DEFAULT_OVERLAY_BINDS


def fetch_snapshot(socket_path: Any, timeout: float = POLL_TIMEOUT_S) -> OverlaySnapshot:
    try:
        reply = send_command(socket_path, "status", timeout=timeout)
    except Exception:
        return OFFLINE
    return snapshot_from_reply(reply)


def _preload_layer_shell() -> None:
    # gtk4-layer-shell must be loaded before libwayland-client is pulled in by GI.
    import ctypes

    for name in ("libgtk4-layer-shell.so.0", "libgtk4-layer-shell.so"):
        try:
            ctypes.CDLL(name)
            return
        except OSError:
            continue


def _load_gtk():
    try:
        import gi

        _preload_layer_shell()
        gi.require_version("Gdk", "4.0")
        gi.require_version("Gtk", "4.0")
        gi.require_version("Gtk4LayerShell", "1.0")
        from gi.repository import Gdk, Gio, GLib, Gtk, Gtk4LayerShell
    except (ImportError, ValueError, OSError) as exc:
        raise OverlayUnavailable(
            "the overlay needs GTK4 and gtk4-layer-shell; run "
            "`uv sync --extra overlay` from the Nix dev shell"
        ) from exc
    return Gdk, Gio, GLib, Gtk, Gtk4LayerShell


def run_overlay(config: Config) -> int:
    Gdk, Gio, GLib, Gtk, LayerShell = _load_gtk()
    _debug("GTK and Gtk4LayerShell loaded")

    provider = Gtk.CssProvider()
    provider.load_from_string(CSS)

    class OverlayWindow(Gtk.ApplicationWindow):
        def __init__(self, application: Any) -> None:
            super().__init__(application=application)
            self.set_title("voice-bridge")
            self.set_decorated(False)
            self.set_resizable(False)
            self.set_can_focus(False)
            self.set_default_size(PANEL_WIDTH, PANEL_HEIGHT)
            self.add_css_class("overlay")

            root = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
            root.add_css_class("panel")
            # A corner-anchored layer surface gets no compositor-constrained size.
            root.set_size_request(PANEL_WIDTH, PANEL_HEIGHT)

            header = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8)
            dot = Gtk.Label(label="●")
            dot.add_css_class("dot")
            self.headline = Gtk.Label(label="OFFLINE")
            self.headline.set_xalign(0.0)
            self.headline.set_hexpand(True)
            self.headline.add_css_class("headline")
            header.append(dot)
            header.append(self.headline)
            root.append(header)

            meter_row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8)
            caption = Gtk.Label(label="INPUT")
            caption.add_css_class("caption")
            caption.set_valign(Gtk.Align.CENTER)
            self.meter = Gtk.ProgressBar()
            self.meter.add_css_class("meter")
            self.meter.set_hexpand(True)
            self.meter.set_valign(Gtk.Align.CENTER)
            self.meter.set_fraction(0.0)
            self._meter_current = 0.0
            self._meter_target = 0.0
            self._meter_animating = False
            meter_row.append(caption)
            meter_row.append(self.meter)
            root.append(meter_row)

            binds = Gtk.Grid()
            binds.set_row_spacing(4)
            binds.set_column_spacing(18)
            binds.set_margin_top(4)
            for row, (keys, label) in enumerate(resolve_overlay_binds(config)):
                key_label = Gtk.Label(label=keys)
                key_label.set_xalign(0.0)
                key_label.add_css_class("key")
                action_label = Gtk.Label(label=label)
                action_label.set_xalign(0.0)
                action_label.set_hexpand(True)
                action_label.add_css_class("action")
                binds.attach(key_label, 0, row, 1, 1)
                binds.attach(action_label, 1, row, 1, 1)
            root.append(binds)

            self.set_child(root)
            self.apply_snapshot(OFFLINE)

            LayerShell.init_for_window(self)
            LayerShell.set_namespace(self, "voice-bridge-overlay")
            LayerShell.set_layer(self, LayerShell.Layer.OVERLAY)
            LayerShell.set_anchor(self, LayerShell.Edge.BOTTOM, True)
            LayerShell.set_anchor(self, LayerShell.Edge.RIGHT, True)
            LayerShell.set_margin(self, LayerShell.Edge.BOTTOM, 24)
            LayerShell.set_margin(self, LayerShell.Edge.RIGHT, 24)
            LayerShell.set_exclusive_zone(self, 0)
            LayerShell.set_keyboard_mode(self, LayerShell.KeyboardMode.NONE)
            self.connect("realize", self._on_realize)
            self.connect("map", self._on_map)
            _debug(
                "window initialized: "
                f"layer_window={LayerShell.is_layer_window(self)} "
                f"default_size={self.get_default_size()}"
            )

        def _on_realize(self, widget: Any) -> None:
            surface = widget.get_surface()
            _debug(f"realized: surface={surface is not None}")
            if surface is None:
                return
            try:
                import cairo

                surface.set_input_region(cairo.Region())
                _debug("empty input region set")
            except Exception as exc:
                _debug(f"could not clear input region: {exc!r}")

        def _on_map(self, widget: Any) -> None:
            width, height = widget.get_width(), widget.get_height()
            _debug(f"mapped: window={width}x{height}")

        def apply_snapshot(self, snapshot: OverlaySnapshot) -> bool:
            view = render_snapshot(snapshot)
            self.headline.set_label(view.headline)
            self._meter_target = view.meter
            if self._meter_current != view.meter and not self._meter_animating:
                self._meter_animating = True
                GLib.timeout_add(METER_FRAME_MS, self._animate_meter)
            for style in ("recording", "idle", "offline"):
                self.remove_css_class(style)
            self.add_css_class(view.style)
            return False

        def _animate_meter(self) -> bool:
            self._meter_current = smooth_meter(
                self._meter_current,
                self._meter_target,
                METER_FRAME_MS / 1000.0,
            )
            self.meter.set_fraction(self._meter_current)
            if self._meter_current == self._meter_target:
                self._meter_animating = False
                return False
            return True

    stop = threading.Event()
    app = Gtk.Application(
        application_id="dev.voicebridge.Overlay",
        flags=Gio.ApplicationFlags.NON_UNIQUE,
    )

    def poll(window: Any) -> None:
        previous: OverlaySnapshot | None = None
        while not stop.is_set():
            snapshot = fetch_snapshot(config.socket_path)
            if snapshot != previous:
                previous = snapshot
                GLib.idle_add(window.apply_snapshot, snapshot)
            stop.wait(POLL_INTERVAL_S)

    def activate(application: Any) -> None:
        _debug("activate")
        try:
            display = Gdk.Display.get_default()
            _debug(f"display={display is not None}")
            Gtk.StyleContext.add_provider_for_display(
                display,
                provider,
                Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION,
            )
            window = OverlayWindow(application)
            window.present()
            _debug("present returned")
            threading.Thread(
                target=poll, args=(window,), name="overlay-poll", daemon=True
            ).start()
        except Exception:
            traceback.print_exc()
            raise

    def shutdown(_application: Any) -> None:
        _debug("shutdown")
        stop.set()

    app.connect("activate", activate)
    app.connect("shutdown", shutdown)
    try:
        status = int(app.run([]))
        _debug(f"application exited with {status}")
        return status
    except KeyboardInterrupt:
        stop.set()
        _debug("interrupted")
        return 0
