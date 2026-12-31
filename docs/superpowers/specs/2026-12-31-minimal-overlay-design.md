# Minimal overlay with plugin light — design

Date: 2026-12-31

## Intent and why

The floating overlay is currently a wide two-row panel showing a live input meter and a row of Niri key hints. The user wants it as small as possible: a recording light with a short status, the active tag, and a way for plugins to surface state — starting with a speech/silence light from the bundled `silence` plugin.

## Goals

- Default panel is one compact row: recording dot + short status (`REC` / `IDLE` / `OFF`), the active tag when set, and the `silence` plugin's speech light when recording.
- Plugins can publish a colored indicator dot via a new `light` display primitive.
- The bundled `silence` plugin publishes a light that is lit while the input level is at or above its threshold ("talking") and dim while below ("silent"), and removes it outside recording.
- The panel sizes to its content instead of a fixed 320px minimum; row height and padding shrink.

## Non-goals

- Styling, colors configured per light, click handling, animation.
- Changing the plugin display store's namespacing or session-clearing rules.

## Approaches

Only one sensible approach: extend the existing plugin display-item mechanism with a `light` primitive and publish it from `silence`. Hardcoding speech state in the overlay would bypass the plugin system and duplicate threshold logic. Reusing `badge` text gives a word, not a light. Accepted.

## Design

- **Display primitive `light`:** `{"type":"light","on":true|false}`. Extra fields rejected; `on` must be boolean. The overlay renders it as an 8px dot, lit (green) when `on`, dim (grey) when off.
- **Default items:** `overlay_items = ["state", "tag", "silence.speaking"]`. Missing or unpublished plugin items are skipped, so the panel still works with `plugins = []`.
- **Status labels:** `REC` for recording, `IDLE` for idle, `OFF` for offline/unreachable. Dot colors unchanged.
- **Silence plugin:** publishes `vb.display("speaking", {type="light", on=...})`: off at `session_start`, on when a level sample is at or above `threshold`, off when below, and cleared (`nil`) on stop / idle. The existing silence events are unchanged.
- **Panel size:** no minimum width; width fits content with 8px side padding. Single row height 26px, inline gap 8px.
- **Removed built-ins:** `level` (live INPUT bar and smoothing) and `keybinds` (Niri-config parser, `niri.rs`, `niri_config_path` config field, `DEFAULT_OVERLAY_BINDS`). Existing configs naming them get them skipped as unknown items.
- **Kept:** configurable `overlay_items`, plugin display items, and the `text`, `value`, `badge`, `meter` primitives.
- **Docs:** `README.md`, `docs/architecture.md`, `docs/api.md` updated for the new default, `light` type, removed config fields, and silence plugin behavior.
