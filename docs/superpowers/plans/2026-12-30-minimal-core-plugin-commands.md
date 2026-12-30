# Minimal Core Plugin Commands Implementation Plan

> **For agentic workers:** execute task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Move tag formatting and marker handling out of the Rust core into a default Lua plugin, and add generic plugin commands.

**Architecture:** Core uses opaque tag strings and a `Formatter` trait whose Lua implementation calls a plugin `format(tag, raw, final)` function. Core gains a generic `boundary` action and `voice-bridge command <name>` dispatch. A new `plugins/markdown.lua` owns comment/thought wrapping and the marker command/log.

**Tech Stack:** Rust (voice-bridge-core, voice-bridge), mlua Lua 5.4, Lua plugins.

**Spec:** `docs/superpowers/specs/2026-12-30-minimal-core-plugin-commands-design.md`

## Global Constraints

- Tag names are opaque non-empty strings; default `"prose"`.
- Marker log format: `- [M<n>] YYYY-MM-DD HH:MM:SS [tag] — text`; empty -> `(no utterance)`.
- Disabling plugins gives plain dictation.
- Manual Niri binds only; no config writing.

## Review Focus

- Removing/replacing text inside comment/thought wrappers must not corrupt output.
- `--` escaping across token/chunk boundaries in comments.
- Marker issued while stopping or idle.
- Unknown tags with no formatter fall back to plain text.
- Formatter Lua errors disable only the formatter and keep typing.

---

### Task 1: Core opaque tags and formatter hook

**Files:** `native/voice-bridge-core/src/formatting.rs`, `output.rs`, `stream.rs`, `tokens.rs`, `timeline.rs`, `daemon.rs`, `markers.rs` (delete), `lib.rs`.

**Interfaces:**
- `Tag(String)` newtype: `Tag::prose()`, `Tag::new(name)`, `as_str()`, serde transparent string.
- `trait Formatter: Send + Sync { fn format(&self, tag: &str, raw: &str, final_: bool) -> Option<String>; }`
- `PlainFormatter` implements it with plain whitespace holdback/trimming.
- `FormatterChain::new(Vec<Arc<dyn Formatter>>)` tries plugins then fallback.
- `SegmentOutput::new(tag: Tag, formatter: Arc<dyn Formatter>)`; pure format + prefix diff for feed/finish/remove/replace.

- [ ] Add formatting tests for pure `PlainFormatter` and a test comment/thought formatter.
- [ ] Refactor `SegmentOutput` to use `Formatter`; keep origin/remove tests passing.
- [ ] Replace `Tag` enum with opaque string type across core.
- [ ] Delete marker store from core (`MarkerStore`, `OutputOp::Marker`, `SessionCommand::Marker`); keep `markers_path` in plugin config only.
- [ ] Add `Action::Boundary { paragraph_end: bool, next_tag: Option<String>, after: Vec<Action> }`; apply in daemon; remove `marker_inner`/`write_marker`; segment_final data drops `marker`.
- [ ] Add `Daemon::command(name, args)` emitting `command` event and `OutputOp::Command`.
- [ ] `cargo test -p voice-bridge-core` passes.

### Task 2: Lua formatter role and dispatch plumbing

**Files:** `native/voice-bridge/src/plugin/loader.rs`, `transform.rs` (or new `format.rs`), `mod.rs`, `cli.rs`, `config.rs`.

**Interfaces:**
- `PluginRoles { transformer, consumer, formatter }`; loader splits multi-role plugins into one host per role.
- `LuaFormatter` implements core `Formatter`; errors log `formatter plugin <name> disabled: <err>` and return None.
- `build_plugins` returns transformers, formatters, consumers; `Daemon::new` receives `Arc<dyn Formatter>`.
- `embedded_source("markdown")` includes `plugins/markdown.lua`; default plugins `["markdown", "helix", "hooks", "cues"]`.

- [ ] Loader role detection and multi-role split tests.
- [ ] `LuaFormatter` calls `format(tag, raw, final)` with instruction budget; returns nil -> None.
- [ ] CLI: `Command::Custom { name, args }`; parse `command <name> [key=value ...]`; keep `marker` alias; `tag` accepts any non-empty name.
- [ ] Socket dispatch: `command` -> `daemon.command`; remove `marker` core dispatch (alias CLI maps to custom command).
- [ ] Config default plugins and hook event `command`.

### Task 3: markdown plugin

**Files:** `plugins/markdown.lua`, `native/voice-bridge/tests/markdown_plugin.rs`.

**Interfaces:**
- `format(tag, raw, final)` handles `comment` and `thought`; returns nil otherwise.
- `on_command("marker", args)` returns boundary action with `after = {{op="command", name="type_marker", args={number=n}}}` while recording; while idle logs and returns type_marker command directly.
- `on_event` tracks state/tag/stopping and logs marker on `segment_final`.

- [ ] Lua formatter matches pure comment/thought semantics (`--` holdback, `*` escaping, whitespace trimming).
- [ ] Marker numbering continues from `config.markers_path`; creates header and appends exact line format.
- [ ] Empty segment logs `(no utterance)`.
- [ ] Tests cover format, marker while recording/idle/empty/stopping, numbering continuation.

### Task 4: Bundled plugin updates

**Files:** `plugins/helix.lua`, `plugins/cues.lua`, `plugins/hooks.lua`, `native/voice-bridge/tests/{helix,cues,hooks}_plugin.rs`, `tests/integration/test_helix_markers.py`.

- [ ] helix: handle `type_marker` command (type `[Mn] ` + Escape/Ctrl-s/i), ignore `marker` command silently, remove marker op handling.
- [ ] cues: tag tones from `config.tag_cues` overrides/defaults; marker tone on `command` event `name == "marker"` (keep legacy marker event).
- [ ] hooks: allow `command` event.
- [ ] Update plugin and integration tests; remove marker op expectations.

### Task 5: Overlay, docs, verification

**Files:** `native/voice-bridge/src/overlay/model.rs`, `niri.rs`, `config.rs` defaults, `README.md`.

- [ ] Overlay accepts any non-empty tag; niri labels `command <name>` binds (`marker` for `command marker`); update tests.
- [ ] README documents `command <name>`, markdown plugin, default plugins, binds (`voice-bridge command marker`), plugin formatter API.
- [ ] Run `cargo test --manifest-path native/Cargo.toml` and report results.
