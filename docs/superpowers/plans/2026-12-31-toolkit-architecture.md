# Toolkit Architecture Rewrite Implementation Plan

> **For agentic workers:** execute task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Split the application into a narrow native **core** (audio → live text), a native **toolkit** (dictation model, synchronisation, plugin host, transport), default Lua **plugins**, and standalone **clients** (CLI, overlay), so others can extend it through Lua plugins and the socket protocol.

**Architecture:** `voice-bridge-core` owns capture, streaming STT, token timing, sample clock, session lifecycle, raw audio level and errors only. A new `voice-bridge-toolkit` crate sits above it and owns segments, barriers, opaque audio tags, the output ledger, event timeline, command dispatch, plugin host and socket server. `voice-bridge` keeps the binary, CLI and overlay client. Bundled plugins supply every policy: default `prose` tag, paragraph reset and `end-paragraph` command, silence detection, markdown, Helix typing, cues, hooks, spoken commands, pause.

**Tech Stack:** Rust (workspace crates: `voice-bridge-core`, `voice-bridge-toolkit`, `voice-bridge`, `stt-worker`), mlua Lua 5.4, Lua plugins, Wayland overlay client (unchanged stack), Python integration test.

## Agreed Decisions

- Core + toolkit are the application. The core is not an embeddable library and has no public stability promise.
- Core does: audio capture, STT worker, committed/tentative tokens with `t0`/`t1` sample timestamps, sample clock, session state, raw audio level, errors. No tags, segments, formatting, ledger, plugins or views.
- Toolkit does everything a Lua plugin cannot do reliably: segments, barriers, opaque tag labelling of audio, output ledger/live diff/edit barriers, timeline and events, plugin host/roles/workers/jobs/messaging, generic commands, generic boundary, socket/CLI transport, config, display state for the overlay. Dictation is built in because its synchronisation matters.
- Tagging is an audio primitive: label the current capture position; a change at a sample starts a new stretch; a label is recorded in the timeline. The toolkit attaches no meaning, has no default tag and resets nothing. All reactions (formatting, cues, hooks, default `prose`, `prose` reset, `end-paragraph`) are plugins.
- Plugin contract is `api_version = 2` (breaking changes allowed). Sync formatter/transformer roles stay in-process Lua. The socket exposes control, queries and subscriptions (events, tokens, output ops); external async consumers come later.
- Output emission policy is a toolkit config setting named `stream_output` (was `live_typing`). Consumers are renderers, including read-only observers.
- Silence detection is a default plugin using core audio level and generic plugin-emitted timeline events. `pause` consumes those events.
- Plugin-emitted events are generic (named, sample-stamped); the special `silence` op/event and special `marker` lifecycle assumptions are removed.
- `end-paragraph` and `marker` leave the toolkit CLI. CLI verbs: `serve [--overlay]`, `overlay`, `session-toggle`, `tag <name>`, `command <name> [key=value ...]`, `status`. Toolkit keeps `session-toggle` and `tag` as commands; everything else is a plugin command.
- Overlay is a standalone client, not toolkit. It renders a fixed set of display items (state, tag, input level, keybind hints, plugin-published items); user config only selects which items to show and their order. No stylesheet, script modules or click handling in this pass.
- Docs are rewritten: README becomes the user guide; `docs/api.md` is the plugin contract; `docs/protocol.md` is the socket protocol; `docs/architecture.md` states the layers and crate map.

## Non-Goals

- Embeddable core library or public Rust API.
- HTTP/WebSocket bridge, external async consumer registration over the socket.
- Overlay styling, script modules, click handling, bars beyond the fixed item set.
- Audio plugins (denoise, VAD), sample-accurate spoken-command boundaries.
- Reimplementing capture/STT/segments/ledger inside plugins.

## Global Constraints

- Behavioural continuity for the default Helix dictation experience: markdown wrappers, marker log format `- [M<n>] YYYY-MM-DD HH:MM:SS [tag] — text` with `(no utterance)`, insert-mode typing and coalescing, edit-barrier safety.
- An error in one plugin disables only that plugin; dictation and typing keep working where safe.
- No blocking of capture/STT on plugin callbacks or socket clients.
- Keep the default bundled experience working in every phase; do not leave the tree broken between tasks.

## Review Focus

- Core must not regain dictation concepts during the move (no `Tag`, segment, ledger, command or event-policy types in `voice-bridge-core`).
- Tag labelling with no default: default plugins set `prose` at session start; behaviour matches today with defaults loaded and plain text with `plugins = []`.
- Output ledger invariants survive the crate split: prefix-monotonic formatters, no deletion of typed text, barriers on closed segments/separators/boundaries.
- Socket subscription backpressure never delays dictation.
- Generic events and plugin display items cannot deadlock or stall a plugin worker.
- Rewritten docs match the final CLI, config names and plugin API.

---

### Task 1: Baseline and design record

**Files:** `docs/superpowers/specs/2026-12-31-toolkit-architecture-design.md` (new), existing tests.

- [ ] Write the design doc from the Agreed Decisions above (layers, surfaces, event/command model, display items).
- [ ] Run baseline checks and record results: `cargo test --manifest-path native/Cargo.toml`; note any pre-existing failures.
- [ ] List existing tests that characterize behaviour to preserve (markdown, helix, markers, commands, pause, overlay, plugin host, hooks, cues).
- [ ] Add any missing characterization test for default `prose` behaviour and `end-paragraph` paragraph reset, so Task 6 can move them without behavioural drift.

### Task 2: Crate split skeleton

**Files:** `native/Cargo.toml`, new `native/voice-bridge-toolkit/` (`Cargo.toml`, `src/lib.rs`), `native/voice-bridge-core/`, `native/voice-bridge/`.

**Interfaces:** dependency direction `voice-bridge-core` ← `voice-bridge-toolkit` ← `voice-bridge` (binary, CLI, overlay). `config.rs` moves to toolkit as the shared config type; CLI and overlay import it from toolkit.

- [ ] Create `voice-bridge-toolkit`; move dictation/host modules out of `voice-bridge-core` and `voice-bridge`: `daemon.rs`, `formatting.rs`, `output.rs`, `timeline.rs`, `server.rs`, `config.rs`, and `plugin/` (host, loader, format, transform, dispatch).
- [ ] `voice-bridge-core` keeps `capture.rs`, `stt.rs`, `pipeline.rs`, `stream.rs`, `tokens.rs` and gains `engine.rs`.
- [ ] `voice-bridge` keeps `main.rs`, `cli.rs`, `overlay/`, and depends on toolkit.
- [ ] Update workspace members, binary manifest, and any `flake.nix`/`justfile` paths if affected.
- [ ] `cargo test --manifest-path native/Cargo.toml` passes with behaviour unchanged.

### Task 3: Narrow core engine

**Files:** `native/voice-bridge-core/src/engine.rs`, `lib.rs`, existing capture/stt/pipeline/tokens tests, new engine tests.

**Interfaces:**
- `CoreEngine` owns capture, STT worker lifecycle, preload/restart and the sample clock.
- Commands: `start_session()`, `stop_session()`, `session_state()`, `sample()`.
- Output event stream: `SessionState { state: Idle|Recording|Error, reason }`, `Tokens { committed, tentative, timings: Vec<(text, t0_sample, t1_sample)> }`, `Level { level, at_sample }`, `Error { message, source }`.
- No tag, segment, ledger, command, silence-threshold or plugin types in `voice-bridge-core`.

- [ ] Define the engine event/command types in `engine.rs` and adapt the existing capture/STT pipeline to emit them.
- [ ] Remove dictation policy from the engine path (no default tag, no segments, no formatting, no commands, no silence thresholds, no timeline recording).
- [ ] Ensure stopping a session finalizes STT and emits the final token update; worker/capture failure emits error + idle and restart rules stay as today.
- [ ] Add tests: session start/stop lifecycle, token timing in samples, level frames during recording and zero while idle, error on failed capture/worker, sample clock monotonic.
- [ ] `cargo test -p voice-bridge-core` passes.

### Task 4: Toolkit dictation model over the engine

**Files:** `native/voice-bridge-toolkit/src/dictation.rs` (from old `daemon.rs`), `formatting.rs`, `output.rs`, `timeline.rs`, `stream.rs`, `config.rs`.

**Interfaces:**
- Active tag is `Option<Tag>`; `tag(name)` labels the current sample (creating a stretch boundary on change, recording the tag event); empty active tag formats as plain text and serialises as no tag.
- `boundary { paragraph_end?, next_tag?, after? }` closes the current stretch at the current sample and applies after-actions; `paragraph_end` is metadata passed through, not a reset.
- Generic plugin event action records a named, sample-stamped event in the timeline; replaces the special `silence` op and marker-specific behaviour.
- `stream_output` config replaces `live_typing`; semantics identical (on = emit committed extensions as segments grow; off = emit at segment end; formatters run in both modes).
- Toolkit command dispatch: `session-toggle`, `tag`, and arbitrary `command <name>`; no built-in `end-paragraph`/`marker`.

- [ ] Drive segments, barriers, tag stretches and the output ledger from `CoreEngine` events.
- [ ] Implement the no-default/no-reset tag model and generic boundary/event primitives.
- [ ] Port output ledger, formatter chain, edit barriers and never-delete safety unchanged in behaviour; rename config key.
- [ ] Emit toolkit state/events with the agreed schema; empty tag is explicit in status/timeline.
- [ ] Tests: untagged plain output; label at sample creates boundary; change/no-change labels; `stream_output` on/off; edit barriers; generic boundary with after-actions; generic named event recorded at sample; plugin-free plain dictation.
- [ ] `cargo test -p voice-bridge-toolkit` passes.

### Task 5: Plugin host, Lua API and socket protocol v2

**Files:** `native/voice-bridge-toolkit/src/plugin/*`, `server.rs`, `display.rs` (new), `docs/protocol.md` (new), tests.

**Interfaces:**
- Lua host `voice_bridge.api_version = 2`; add generic event recording and display-item publishing; remove special `silence` op; boundary/command/event shapes match toolkit.
- Display items: plugins publish named items (text/value/badge/meter primitives, namespaced by plugin); toolkit stores and serves them; cleared on plugin disable/session rules as documented.
- Socket: newline-delimited JSON on the existing Unix socket; request/reply for `status`, `timeline`, `display`, `session-toggle`, `tag`, `command`; `subscribe` streams selected events/tokens/output ops until disconnect. Per-subscriber bounded queue; slow subscriber drops or is disconnected, never blocks dictation.
- Socket CLI verbs mirror the reduced CLI; unknown commands return `{ok:false,error}`.

- [ ] Refactor plugin action/event schema, bump `api_version`, update host module and validation.
- [ ] Add display state store and Lua publish API; wire it into status/display replies.
- [ ] Add subscribe handling in `server.rs` with bounded per-client queues and a test proving a stalled subscriber does not block a recording session.
- [ ] Update server tests and plugin host tests for the new protocol (control/query/subscribe).
- [ ] Write `docs/protocol.md` as part of this task or defer full prose to Task 8 (schema tests are the source of truth).

### Task 6: Default plugins and behavioural move

**Files:** `plugins/dictation.lua` (new working name), `plugins/silence.lua` (new), `plugins/{markdown,helix,cues,hooks,commands,pause}.lua`, plugin tests, `tests/integration/*`.

- [ ] `dictation` plugin: sets default `prose` on session start, defines `end-paragraph` command (paragraph boundary + resume `prose`), and any other former toolkit defaults. Must be in the default plugin list before formatters/consumers need the tag.
- [ ] `silence` plugin: consumes core level/status, applies `plugin_config.silence` threshold/tick, emits `silence_start`/`tick`/`end` generic events; default on; replaces core silence.
- [ ] `pause` plugin: consumes the silence plugin events, triggers via commands (`command end-paragraph`, etc.), emits generic silence marker when configured; stays opt-in.
- [ ] `commands` plugin: spoken `vex blank`/`paragraph` invokes `command end-paragraph`; tag/marker phrases invoke corresponding commands/actions; holding and guard semantics unchanged.
- [ ] `markdown`, `helix`, `cues`, `hooks`: update to api_version 2 and generic events/commands; remove legacy marker-event and legacy config compatibility; add selected display items where useful (e.g. cues active tone) without making them mandatory.
- [ ] Default plugin list/order updated; `plugins = []` produces plain untagged dictation with no `prose` tag.
- [ ] Port/update plugin tests and integration test; verify marker log format and Helix typing unchanged with defaults.

### Task 7: CLI, binds and overlay client

**Files:** `native/voice-bridge/src/{cli.rs,main.rs}`, `native/voice-bridge/src/overlay/*`, tests, README bind examples later.

- [ ] CLI: keep `serve [--overlay]`, `overlay`, `session-toggle`, `tag <name>`, `command <name> [key=value ...]`, `status`; remove `end-paragraph` and `marker` aliases; update socket dispatch accordingly.
- [ ] Overlay config selects display items in order (working name `overlay_items`), e.g. `["state", "tag", "level", "keybinds", "<plugin>.<item>"]`; defaults match today's panel.
- [ ] Overlay client fetches status + display state from toolkit and renders the selected fixed set; keep Niri keybind lookup as the source for the `keybinds` item, no styles/scripts/clicks.
- [ ] Update overlay model/render tests and CLI tests; ensure overlay still works offline/reconnects.

### Task 8: Documentation rewrite

**Files:** `README.md`, `docs/api.md`, `docs/protocol.md`, `docs/architecture.md` (new), config examples, Niri bind examples.

- [ ] README rewritten as a user guide: what the app does, install/build, quick start, default plugins, Niri binds using `command end-paragraph` / `command marker`, config reference, overlay item selection, links to docs.
- [ ] `docs/api.md` rewritten for api_version 2: roles/callbacks, actions/ops, events and generic events, commands, display items, plugin settings, message bus, failure semantics.
- [ ] `docs/protocol.md`: framing, requests/replies, subscribe streams, status/display fields, backpressure/disconnect rules.
- [ ] `docs/architecture.md`: core/toolkit/plugins/clients, the "native only what a plugin cannot do" rule, crate map, data flow.
- [ ] Remove outdated references to `live_typing`, default core tag, core silence, marker/end-paragraph core verbs and old overlay styling assumptions.

### Task 9: Full verification

- [ ] `cargo test --manifest-path native/Cargo.toml` passes.
- [ ] `cargo build --release -p voice-bridge --manifest-path native/Cargo.toml` and the worker build succeed; `nix build` if available.
- [ ] `.venv/bin/pytest tests/integration -m integration` passes (or skips only if `hx` missing).
- [ ] Run the manual smoke checklist: plain dictation with `plugins = []`; default Helix session with mixed tags, marker, `command end-paragraph`; spoken commands with `commands`; pause with `pause` + `silence`; overlay display item selection and plugin item; socket subscribe with a script client.
- [ ] Report commands run and any pre-existing failures separately.
