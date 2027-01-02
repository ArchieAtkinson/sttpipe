# Input providers and Helix paste integration — design

## Intent

sttpipe types transcribed text by shelling out to `wtype` for every chunk, aimed at whatever the compositor has focused. For Helix this is fragile: it requires Helix to be both focused and in insert mode, models text as fast synthetic typing, needs per-chunk delays (`key_delay_ms`), and cannot tell which application is receiving text. The `helix.lua` plugin is the only consumer, and it is not actually Helix-specific — it is the generic "type into the focused window" path under a Helix name.

We want to (a) deliver committed dictation text to Helix reliably as a single bracketed paste through the terminal multiplexer, so it works regardless of compositor focus and Helix mode, and (b) make sttpipe focus/context-aware, so it knows which application and pane is the target and can route output by it. Both sides must be extensible: a future Neovim plugin, a Hyprland compositor, and a tmux terminal must each be addable without changing the core.

## Goals

- Committed dictation text reaches Helix as a bracketed paste to its pane (Zellij first), independent of compositor focus and Helix mode.
- sttpipe resolves the current context (focused window and pane) and can route output by it.
- Helix takes over typing when it is the selected target; `dictation` keeps the generic `wtype` path. Exactly one plugin types each output op.
- Editor integration, context provider, and input backend are three independent, config- or plugin-extensible axes.

## Non-goals

- No in-process Helix RPC (stock Helix has none; both relevant upstream PRs are unmerged drafts).
- No delivery of text to a non-focused window through the compositor (the protocols do not allow it).
- No Neovim integration in this change. The design only has to permit it.

## Anti-goals

- Hard-coding Niri or Zellij anywhere in the core Rust.
- Forcing every editor through the generic input backend. An editor with real IPC (for example Neovim over its msgpack socket) must be able to own its transport and use only the context service.
- Breaking the Lua plugin API v2 contract: the `typing` service keeps working for existing plugins.

## Constraints

- Rust with the existing toolchain; Lua 5.4 through `mlua`. Reuse the established patterns: provider setters in `native/sttpipe-plugin/src/host/mod.rs`, provider storage in `host/shared.rs`, service wiring in `native/sttpipe/src/cli/serve.rs:44-97`, and the capability list in `host/mod.rs:30-47`.
- Config keys are optional with defaults; a config that sets none of the new keys must reproduce today's behaviour (wtype into the focused window).
- The typing hot path must not block; consumer callbacks run on serial workers.
- Linux/Wayland first. The macOS path (`wtype_bin = "sttpipe-type"`) keeps working through the wtype backend, unchanged.
- No new runtime dependencies: talk to Niri through its `niri msg` CLI (the same subprocess style as `wtype`/`hooks`), not a new IPC crate.

## Approaches considered

1. **Keep `wtype`, add focus-gating only.** Add a focus service and suppress or allow typing by focused window. Small, but still keystrokes with delays and an insert-mode requirement, and it does not deliver "direct" integration. Rejected.
2. **Backend abstraction plus focus service, terminal support config-only.** Good behaviour, but a new compositor or terminal needs Rust. Rejected: fails the extensibility bar.
3. **Backend and context abstractions, each extensible by config preset, a `command` template, or a Lua-registered provider/backend; editor policy as plugins.** Chosen.

## Design

### Three independent axes

| Axis | Role | Extend by | Example swap |
|---|---|---|---|
| Editor integration (consumer/policy) | Builds steps, coalesces, edits, yields | a Lua plugin | `helix.lua` → a future `neovim.lua` |
| Context provider | Reports the focused window/pane | config preset, `command` template, or Lua-registered provider | Niri → Hyprland |
| Input backend | Sends text and keys | config preset, `command` template, or Lua-registered backend | Zellij → tmux |

`{neovim, Hyprland, tmux}` must be `{a Neovim policy plugin} + {a Hyprland context provider} + {a tmux input backend}`, with no core changes.

### Context and input services

- A `context` service returns a snapshot of the current context — at least `{ app_id, title, pid, kind }` where `kind` is a coarse label such as `"terminal"` or `"generic"` — and emits a change notification when focus changes. Providers: `none` (returns a fixed generic context, today's behaviour), `niri` (a preset over `niri msg`), and `command` (a configured query command with a field mapping).
- An `input` service sends `text(target, text)` and `key(target, key, mods)`. Backends: `wtype` (the current implementation, the default and universal fallback), `command` (configured text/key command templates), and `zellij` (bracketed paste and `send-keys` to a pane). The existing `typing` service becomes an alias of the `wtype` backend so v2 plugins are unaffected.

### Routing and takeover

- A route maps a context to a backend and target, from a `[[route]]` config list (`when` matchers plus `backend`, and optionally `session`/`pane`). A resolution helper turns `(context, routes)` into a concrete target descriptor `{ backend, session?, pane?, kind }`.
- Takeover is per output op: each typing plugin asks for the resolved target and acts only on the target it owns. Helix claims targets whose context matches its routes; `dictation` types everything else through `wtype`. Because a single context resolves to a single descriptor, exactly one plugin acts and text is never doubled. Automatic detection: a focused Zellij pane whose `pane_command`/`title` matches Helix (default `hx|helix`) is a Helix target.

### Zellij mechanics (verified)

- Resolve panes: `zellij --session S action list-panes --json --all` (fields include `id`, `is_plugin`, `is_focused`, `is_selectable`, `title`, `pane_command`, `pane_cwd`, `tab_id`).
- Send text: `zellij --session S action paste --pane-id terminal_N "…"` — bracketed paste, no focus change.
- Send keys: `zellij --session S action send-keys --pane-id terminal_N "Esc" "ctrl s" "i"` — for the marker/jumplist dance.
- Session resolution: the daemon is a systemd user service with no ambient Zellij session. Default to the sole session from `zellij list-sessions -s`; require an explicit session in config when several exist or when the route pins one.

### Config sketch

```toml
[focus]
provider = "niri"          # none | niri | command
# provider = "command"
# query = ["hyprctl", "activewindow", "-j"]

[input]
backend = "zellij"         # wtype | zellij | command
# backend = "command"
# text = ["my-send", "--"]
# key  = ["my-key"]

[[route]]
when  = { title = "hx" }   # matcher over context fields; falls through to default
backend = "zellij"
session = "dev"
```

### Backward compatibility

Defaults (`focus.provider = "none"`, `input.backend = "wtype"`) reproduce today's behaviour. `vb.typing.text`/`key` remain. New capabilities `context` and `input` are added to `CAPABILITIES`; the API version contract (see `v1-plugin-api-freeze.md`) governs whether this is a compatible v2 extension.

## Extension points and acceptance criteria

1. **Orthogonality.** An editor plugin resolves its target through the context service and sends through the input service, never hard-coding either. Context providers and input backends are mutually independent and hot-swappable.
2. **Editors may own their transport.** The input backend is optional for an editor with real IPC; the plugin API must allow an editor plugin to bypass `input` and talk to its own editor socket while still using `context` for focus.
3. **No core code names a compositor, terminal, or editor.** Every such name appears only in config presets, `command` templates, or Lua plugins.

## Left to the builder

- Exact Rust trait/function shapes for providers, backends, and the route resolver, and the threading model for the Niri event stream and pane cache.
- The concrete JSON config schema and validation/error messages.
- Whether `context` change notifications reach Lua as events or a callback registration, consistent with the existing timer/event machinery.
- Test strategy details, including fake `zellij`/`niri`/`wtype` scripts alongside the existing fake-wtype harness.
