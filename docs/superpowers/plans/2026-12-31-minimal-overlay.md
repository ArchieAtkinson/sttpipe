# Minimal Overlay Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Shrink the floating overlay to a single compact row (recording light + `REC`/`IDLE`/`OFF` + tag + plugin speech light) and add a `light` plugin display primitive published by the `silence` plugin.

**Architecture:** Extend `DisplayPrimitive` in the toolkit with `Light(bool)`; have the bundled `silence` Lua plugin publish `silence.speaking` from its existing level handling; delete the built-in `level` and `keybinds` overlay items and their support code (Niri parser, config field, meter smoothing); render the light as a dot in the overlay.

**Tech Stack:** Rust (workspace `native/`), Lua 5.4 plugins, tiny-skia/fontdue overlay renderer.

**Spec:** `docs/superpowers/specs/2026-12-31-minimal-overlay-design.md`

## Global Constraints

- Default `overlay_items = ["state", "tag", "silence.speaking"]`.
- Status labels: `REC`, `IDLE`, `OFF`.
- `light` display item requires exactly `{"type":"light","on":<bool>}`; extra fields rejected.
- Missing/unpublished plugin items are skipped without error.
- No `niri_config_path`, `DEFAULT_OVERLAY_BINDS`, `cluster`/`keybinds`/`level` built-in items.

## Review Focus

- Config files still containing `niri_config_path` or `overlay_items` entries `level`/`keybinds`: `niri_config_path` is ignored as unknown top-level key (current behavior for unknown keys), `level`/`keybinds` are skipped as unknown items.
- Malformed `light` item from a plugin (missing `on`, non-boolean, extra field) should fail the publish (Lua error) and not corrupt other display items.
- Silence plugin state transitions: start talking, become silent, resume, stop; light must match and disappear outside recording.
- Overlay offline: shows `OFF` with recording dot and no speech light, narrow panel.
- Panel resizes dynamically when tag/speech light appear/disappear (width recomputed each snapshot change).

---

### Task 1: `light` display primitive

**Files:**
- Modify: `native/voice-bridge-toolkit/src/display.rs`
- Test: same file (`#[cfg(test)]`)

**Interfaces:**
- Produces: `DisplayPrimitive::Light(bool)`, `DisplayPrimitive::parse` / `to_value` support `{"type":"light","on":bool}`.

- [ ] Add `Light(bool)` variant, parse/format, roundtrip and invalid-input tests; run `cargo test -p voice-bridge-toolkit display`.
- [ ] Commit.

### Task 2: Silence plugin publishes speech light

**Files:**
- Modify: `plugins/silence.lua`
- Test: `native/voice-bridge/tests/silence_plugin.rs`

**Interfaces:**
- Consumes: `vb.display` and `DisplayPrimitive::Light` from Task 1.
- Produces: display item `silence.speaking` with `{type="light", on=<bool>}`.

- [ ] Extend test `Harness` with an `Arc<DisplayStore>` set on `plugin.host`; add test that `session_start` sets `silence.speaking` to off, level above threshold turns it on, below turns it off, stop clears it; run `cargo test -p voice-bridge silence`.
- [ ] Commit.

### Task 3: Overlay model, renderer, config cleanup

**Files:**
- Modify: `native/voice-bridge/src/overlay/model.rs`, `render.rs`, `mod.rs`
- Delete: `native/voice-bridge/src/overlay/niri.rs`
- Modify: `native/voice-bridge-toolkit/src/config.rs`
- Tests: same files

**Interfaces:**
- Consumes: `DisplayPrimitive::Light`.
- Produces: `OverlayItem { State, Tag, Plugin(String) }`; `InlineItem` includes `Plugin` rendering for `Light`; state text `REC`/`IDLE`/`OFF`; defaults `["state","tag","silence.speaking"]`; compact dimensions.

- [ ] Update model tests/build_panel and renderer; delete keybinds/level code and niri module; update config defaults/fields/tests; run `cargo test -p voice-bridge -p voice-bridge-toolkit`.
- [ ] Commit.

### Task 4: Docs

**Files:**
- Modify: `README.md`, `docs/architecture.md`, `docs/api.md`

- [ ] Update default overlay items, item descriptions, light primitive table, silence plugin note, remove `niri_config_path`/`keybinds` docs.
- [ ] Commit.
