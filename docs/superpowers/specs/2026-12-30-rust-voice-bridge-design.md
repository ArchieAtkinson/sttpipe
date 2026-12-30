# voice-bridge in Rust: neutral core and Lua plugins — design

Date: 2026-12-30

## Intent

Move voice-bridge off Python onto a single portable Linux binary, and reshape it as a streaming STT engine with a thin, neutral boundary between transcription and whatever consumes its output. The core owns capture, STT, segmenting, sample timing, token processing, formatting and the output ledger. It does not know what an editor is, or that shell scripts exist. Two extension roles exist: token transformers that shape text as they stream, and consumers that receive neutral output operations, session commands and lifecycle events. Helix typing, hook scripts and cue tones become bundled Lua plugins plugged into those roles. The plugin loader, registry and core API contain no editor- or script-specific concepts.

## Goals

- Portable across Linux distros: one binary plus the existing runtime externals (`pw-record`, `pw-play`, `wtype`, the model file). No Python, `uv`, venv, GTK or PyGObject at runtime.
- Identical behaviour to the current Python daemon for capture, streaming STT, segmenting, formatting, markers, typing, cues and hooks.
- Wire compatibility: daemon Unix-socket JSON, STT worker NDJSON, hook payloads and hook action JSON unchanged.
- Config compatibility in `config.toml`: all existing keys and defaults unchanged, except `editor` is removed in favour of the `plugins` list.
- Lua 5.4 plugins (vendored via mlua) in two roles: transformers and consumers. No built-in plugin code in the core.
- `helix`, `hooks` and `cues` ship as ordinary Lua plugins in the repo (`plugins/*.lua`), embedded in the binary as a fallback search path.
- Existing hook configuration and behaviour stay unchanged; only how hooks attach to the core changes.
- Self-contained overlay: SCTK layer-shell surface rendered in software, no GTK/GL.

## Non-goals

- New transcription features, tags, output formats or overlay visuals.
- Compatibility with Python plugin files (none exist in user config; the repo's only in-repo plugin is the Helix editor integration, now a Lua plugin).
- Async runtime; the daemon stays thread-based with blocking I/O.

## Anti-goals (failure even if it works)

- Any editor, wtype, shell, JSON-hook or typing-queue concept in `voice-bridge-core` (API, config schema or crate dependencies).
- Any bundled plugin reaching a privileged code path in the loader.
- A regression in typing order/coalescing, hook timeout/error handling, or segment barrier/formatting semantics.

## Constraints

- Cargo workspace under `native/`: existing `stt-worker` crate stays protocol-identical; new `voice-bridge-core` (library) and `voice-bridge` (binary: CLI, Lua host, bundled plugin embedding, overlay).
- Core depends only on crates that carry no product-domain concepts; the crate split is the enforcement.
- Python tree in `src/voice_bridge` is deleted after parity; `tests/integration/` pytest+pexpect tests stay (test-only Python) and drive the Rust binary against real Helix.
- Unit tests are ported module-by-module from the pytest suite; the pytest suite is the behavioural spec.

## Approaches considered

- **Stay in Python, lazy-import CLI**: fixes ~214 ms command startup cheaply but gives no portable binary and keeps the Python plugin system. Rejected.
- **Subprocess NDJSON plugins instead of Lua**: language-agnostic and crash-isolated, but per-token round-trips and daemon plumbing; Lua in-process chosen instead.
- **Lua for data path + config spawn hooks**: chosen plugin model; hooks already exist in the Python code as spawn hooks with JSON actions, so they port directly.
- **Overlay**: SCTK + software shm rendering chosen (pure Rust, no GL/GTK). egui adds a large dependency for a read-only panel; raylib/imgui cannot use layer-shell and would become an ordinary decorated window.
- **Built-in Rust plugins vs all Lua**: all plugins are Lua files; bundled plugins are embedded fallbacks, not privileged.
- **Per-plugin serial worker dispatch** chosen over a core typing queue, so core never models asynchronous typing.

## Design

### Core (`voice-bridge-core`)

Owns: capture (`pw-record` subprocess parsing), STT worker protocol (NDJSON commands `begin`, `audio`, `end`, `cancel`, `shutdown`; events `ready`, `update`, `final`, `error`), segments and barriers, sample timing, token timeline, transformer chain (same semantics as `TextPipeline`: ordered, `feed`/`flush`, disable-on-error, process-lifetime state), formatting (`IncrementalFormatter`, `format_block`), output ledger (`SegmentOutput` feed/finish/remove/replace with raw-origin tracking), marker log (`markers.md` format), status/state/tag, and the Unix socket server (`send_command` JSON protocol unchanged; socket mode 0600).

### Neutral stream vocabulary

Core emits, in order, at the sample where each thing happens:

- Output operations: `append { text }` (segment-scoped while a segment is open, else idle text), `replace { count, text }` (remove is `text = ""`), `marker { number }`, and `command { name, args }` — an adapter-defined command operation core forwards and never interprets.
- Session commands, from the socket or from transformer/consumer `trigger` actions: `tag`, `marker`, `end-paragraph`, `session-toggle`.
- Lifecycle events: `session_start`, `session_stop`, `segment_final`, `error { message, source }`, plus input events `tag`, `marker`, `end_paragraph`, `session_toggle`, with the existing fields (`at_sample`, `state`, `tag`, `data`, `timeline` snapshot) so hook payloads are unchanged. `error` is emitted on STT worker failure, capture failure, fatal plugin failure and a final-prefix revision; `cues.lua` plays the error tone on `error` (and the existing tones on `session_start`, tag change and `marker`, as today).

Actions accepted from transformers and consumers keep the existing vocabulary: `append`, `remove`, `replace`, `trigger`, `command`; they are applied under the daemon lock at the current sample. A `command` action is turned into a `command` op delivered to consumers; each consumer's `on_command(name, args)` returns handled or not (`helix` answers `jumplist`, everything else reports unsupported).

### Lua plugin host

- mlua with vendored Lua 5.4. Plugins are `.lua` files; names in `plugins` resolve as `<plugin_dir>/<name>.lua` first, then the bundled embedded `.lua` from the repo `plugins/` directory, else logged and skipped. `plugin_dir` default unchanged, `plugins` default `["helix", "hooks", "cues"]`.
- A plugin returns a table (or defines `register` equivalent) with optional fields for either role:
  - Transformer: `feed(token) -> { tokens = [...], actions = [...] }`, `flush() -> { tokens = [...], actions = [...] }`. Token fields: `text`, `segment`, `tag`, `t0_sample`, `t1_sample`.
  - Consumer: `on_ops(ops)` receives a batch of pending output ops in order; `on_event(event)` receives one lifecycle/input event; `on_command(name, args) -> boolean`.
- Each consumer plugin has its own serial worker thread and pending queue. Core enqueues ops/events/commands without blocking capture or STT; the worker drains the currently pending batch, preserving order. A slow consumer blocks only itself. Actions a consumer returns are forwarded to core and applied at the current sample.
- A Lua error in any callback is logged and disables that plugin for the daemon's lifetime (tokens pass through, consumer stops receiving); an instruction budget guards against infinite loops.
- Host module available to Lua (name to be fixed by the builder, e.g. `require("voice_bridge")`): read-only `config` view, `run(argv, opts)` / `spawn(argv, opts)` with timeout and stdin/stdout capture, `json.encode`/`decode`, `log`, `paths` (state dir), `sleep`, `time`.

### Bundled plugins (`plugins/*.lua`, embedded fallback)

- `helix.lua`: builds the same `wtype` steps (text, Return for newlines, keys with modifiers, marker `[Mn] ` plus Escape/Ctrl-s/i, BackSpace deletes), reads `wtype_bin` and `key_delay_ms`, coalesces adjacent text ops within each batch, does not model `prepare` (Helix is always in insert mode; current `HelixEditor` ignores it), answers `jumplist` command, reports typing failures through the generic plugin failure path.
- `hooks.lua`: reads `hooks` and `hook_timeout_ms`, matches event names, spawns configured commands with the JSON payload on stdin, parses the JSON action list from stdout, returns actions; timeout, non-zero exit and invalid JSON are logged as today.
- `cues.lua`: plays tones with `player_cmd` on tag change, marker, session start and error, using the existing cue mapping and tone files.

### Overlay

`voice-bridge overlay` stays a separate process and a socket client of the daemon. Rendered with smithay-client-toolkit layer-shell surface, shm buffer, tiny-skia shapes and fontdue text with an embedded font; read-only, no keyboard focus, empty input region. Niri keybind lookup is ported from `niri.py` including `overlay_binds` override. Pure render-state/model and keybind-selection logic are unit tested; visual check is manual under Niri. `serve --overlay` starts/stops the child as today.

### Packaging and migration

- Workspace: `native/stt-worker` unchanged; `native/voice-bridge-core`; `native/voice-bridge`.
- Flake exposes the Rust binary, drops Python runtime deps; README rewritten for Rust build, Lua plugins and removed `editor` key; Python `src/voice_bridge`, `pyproject.toml` and `uv.lock` removed once parity is reached.
- Port pytest unit modules to Rust tests in the owning module; keep `tests/integration/test_helix_markers.py` (adapted to invoke the Rust binary) green.
- Order: workspace + core logic/tests → Lua host + transformer API → bundled plugins → daemon/server/CLI parity → overlay → delete Python tree and update flake/README.
- Approximate size: 4,500–5,500 lines Rust plus tests; the daemon and its tests are the bulk.

## Resolved details

### Dispatch, concurrency and shutdown

Each consumer plugin has a serial worker thread with one ordered inbox of ops, events and commands. The worker batches consecutive pending output ops into one `on_ops(ops)` call; each event is delivered alone via `on_event(event)`; commands via `on_command(name, args)` returning boolean handled (false/nil logs "unsupported plugin command" from the consumer itself; core does not judge).

Actions returned by `on_ops`/`on_event` and by async job completions are queued to core and applied under the daemon lock at the current sample, as today.

The host `spawn(argv, opts)` is asynchronous: it starts a process and delivers its completion to the plugin's worker as `on_job(job, result)` where `result` has `stdout`, `stderr`, `code`, `timed_out`, `error`. `run()` is the blocking shorthand. `hooks.lua` starts one job per matching command, so hook commands for one or many events run concurrently and their actions may be applied out of order, matching current HookRunner behaviour. Shutdown waits for active hook jobs (bounded) and for queued typing before closing.

`host.fail(message)` marks a fatal plugin failure: core stops capture and STT, goes idle, logs it, emits `error` and keeps the server serving commands, matching today's `_fail`. `helix.lua` calls it when `wtype` fails. Ordinary Lua errors thrown from callbacks log and disable that plugin only; `hooks.lua` catches command failures internally and logs them without disabling itself, matching today.

### Lua API schema

Token table: `{ text, segment, tag, t0_sample, t1_sample }` (timestamps optional or nil).

`feed(token)` and `flush()` return `{ tokens = { ... }, actions = { ... } }`; fields optional, empty table means no output.

Action tables (same shapes for transformer and consumer returns): `{ op = "append", text = "..." }`, `{ op = "remove", count = n }`, `{ op = "replace", count = n, text = "..." }`, `{ op = "trigger", command = "tag"|"marker"|"end-paragraph"|"session-toggle", args = { ... } }`, `{ op = "command", name = "...", args = { ... } }`. Invalid action tables are logged and ignored.

Op tables passed to `on_ops`: `{ op = "append", segment = n|nil, text = "..." }`, `{ op = "replace", segment = n, count = n, text = "..." }`, `{ op = "marker", number = n }`, `{ op = "command", name = "...", args = { ... } }`.

Event table: `{ event = "...", at_sample = n, state = "...", tag = "...", data = { ... }, timeline = { events = { ... }, tokens = { ... } } }`, identical content to the current hook payload. `error` events carry `{ message = "...", source = "stt"|"capture"|"plugin"|"stt-final" }`.

Consumer callbacks: `on_ops(ops)` and `on_event(event)` may return an action list or nil; `on_command(name, args)` returns boolean; `on_job(job, result)` may return an action list or nil.

### Config, validation and plugin defaults

The binary parses and owns the full `config.toml`. Core receives only neutral settings (capture binary/target, socket path, model/STT settings, markers path, live typing, plugin log sink); plugin-specific keys (`wtype_bin`, `key_delay_ms`, `player_cmd`, `cue_dir`, `hooks`, `hook_timeout_ms`, `plugin_dir`, `plugins`, overlay keys) are read by plugins or the binary through the host's read-only config view.

A plugin may define `validate(config)`; it runs at startup after config load and a raised error aborts startup with the same message style as today's config validation. `hooks.lua` uses this to reject unknown hook event names.

`plugins` lists every plugin, bundled or user. Default when the key is absent: `["helix", "hooks", "cues"]`. An explicit list replaces the default, so `plugins = []` disables all; users with a custom list must include the bundled names they want.

Host provides `command_argv(string)` performing the current shell-style split plus `~` expansion of argv[0], used by `hooks.lua`; `run`/`spawn` take an argv list.

## Left to the builder

- Crate/module file layout and internal type names.
- Exact Lua host module name and any small ergonomic helpers beyond the listed capabilities.
- Embedded font choice (OFL-licensed, small) and exact layout metrics for the overlay.
- Whether release builds target gnu or musl (runtime externals are dynamic processes either way).
- Any behaviour-preserving details in the ported modules that the current tests do not pin down.
