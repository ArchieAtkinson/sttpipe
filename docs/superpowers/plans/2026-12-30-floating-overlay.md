# Floating Overlay Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a read-only, always-on-top Niri overlay showing voice-bridge state, active tag, live microphone level and configured keybinds.

**Architecture:** The daemon computes a smoothed input level from captured audio and includes it in the existing `status` reply. A separate `voice-bridge overlay` process polls that reply and renders it in a GTK4 layer-shell window. The render model is pure Python and tested; GTK is an optional dependency imported only when the overlay actually runs.

**Tech Stack:** Python 3.12+, GTK4, gtk4-layer-shell via PyGObject, existing Unix-socket protocol.

**Spec:** The agreed overlay plan in the conversation; this project has no separate overlay design document.

## Global Constraints

- Read-only overlay: it never takes keyboard focus and has no clickable controls.
- Live input level only; do not show a device name.
- Binds default to the README's Niri binds and may be overridden with `overlay_binds`.
- Existing default install (`uv sync`, `uv run voice-bridge serve`) must keep working without GTK packages.

## Review Focus

- Daemon unavailable or malformed status reply: overlay shows `OFFLINE`, never crashes.
- Level value outside 0..1 or non-numeric: clamp or treat as zero.
- Malformed `overlay_binds`: fail configuration loading with a clear error.
- Large input level steps: meter changes are bounded and reset when recording ends.
- Overlay running in a terminal without GTK extras: clear install message, no traceback.

---

### Task 1: Daemon input level

**Files:** Modify `src/voice_bridge/daemon.py`; test `tests/test_daemon.py`.

- [ ] Add tests: idle status has `input_level: 0.0`; loud frames raise it; quiet frames decay it; stopping resets it.
- [ ] Run the tests and see them fail on the missing field.
- [ ] Compute RMS from accepted f32 frames, map dBFS to 0..1 and smooth with attack 0.5 / release 0.15; reset on start, stop and failure.
- [ ] Re-run daemon tests and commit.

### Task 2: Overlay bind configuration

**Files:** Modify `src/voice_bridge/config.py`; test `tests/test_config.py`.

- [ ] Add tests for default binds and a TOML override; include a malformed entry test.
- [ ] Run them and see them fail.
- [ ] Add `overlay_binds: tuple[tuple[str, str], ...]` and parse `keys`/`label` tables.
- [ ] Re-run config tests and commit.

### Task 3: Overlay model and GTK surface

**Files:** Create `src/voice_bridge/overlay.py`, `tests/test_overlay.py`; modify `pyproject.toml`.

- [ ] Add tests for `snapshot_from_reply` (recording, idle, bad replies) and `render_snapshot` (headline, meter, CSS class).
- [ ] Run them and see them fail.
- [ ] Implement the pure model, background poller and lazy-imported GTK view with layer-shell anchoring, no keyboard mode and a best-effort empty input region.
- [ ] Run overlay tests and the full suite.
- [ ] Commit.

### Task 4: CLI, environment and docs

**Files:** Modify `src/voice_bridge/cli.py`, `flake.nix`, `README.md`.

- [ ] Add `voice-bridge overlay`, with a clear error when GTK bindings are missing.
- [ ] Add Linux GTK4/layer-shell build and runtime inputs to the dev shell and an optional `overlay` dependency group.
- [ ] Document build, launch, binds override and the Niri startup line.
- [ ] Run `uv run pytest -q` and a syntax import check of the overlay module; commit.

## Verification

- `uv run pytest -q` in the worktree.
- `uv run python -c "import voice_bridge.overlay"`.
- Host-only smoke on Niri: live state/tag, meter, offline state, focus not stolen.
