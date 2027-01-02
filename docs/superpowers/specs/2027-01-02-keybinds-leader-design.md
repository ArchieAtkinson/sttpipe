# Design: native keybind declarations and a leader-key palette

## Intent and why

Today the keybinds a user runs are hand-written compositor binds (for example Niri
KDL) that shell out to `sttpipe …` (see the README). As the number of plugin
commands grows, hand-maintaining N binds and remembering them is the pain. This
change makes sttpipe the source of truth: plugins declare their keybinds, and a
single compositor bind (`sttpipe leader`) raises a palette that lists the declared
keybinds and runs the chosen one — without giving up the existing direct binds.

## Goals

- Plugins declare keybinds through the v2 plugin API; the host aggregates them and
  exposes them over the socket.
- `sttpipe leader` shows a palette of all declared keybinds and runs the chosen one
  from a keyboard-grabbing surface of its own.
- The existing compositor-bound workflow keeps working unchanged.

## Non-goals (v1)

- No global key grab (not possible on native Wayland). The leader is launched by a
  compositor bind or a portal shortcut, like the other binds.
- No generation of Niri KDL (a single-source-of-truth emitter) — later.
- Only one level of navigation ships; the declaration format is tree-capable from
  day one so deeper navigation is additive.
- No macOS leader (Wayland `wlr-layer-shell` only); the macOS overlay path is
  untouched.

## Anti-goals (what would make this a failure)

- Making the persistent overlay a dependency of the leader. The overlay stays
  optional and read-only; the leader is its own process.
- Blocking or delaying dictation/capture while the leader is up.
- Breaking existing binds or the frozen v2 plugin contract.

## Constraints

- Wayland compositors own top-level binds. The leader surface uses layer-shell
  `KeyboardInteractivity::Exclusive` to receive the follow-up keys.
- The v2 API is additive only: a new declaration plus a `features` flag; every
  existing v2 plugin keeps loading.
- `sttpipe-overlay` stays pure (no Wayland, no Lua). The leader's Wayland code lives
  in the `sttpipe` binary; the palette layout/draw lives in `sttpipe-overlay`.

## Approaches considered

- **A — leader as a mode of the running overlay.** Rejected: it would require the
  overlay to be running and would couple their lifecycles, against the "overlay is
  optional and read-only" principle.
- **B — leader as its own transient surface/process (chosen).** Decoupled from the
  overlay, compositor-triggered like the other binds, and future-proof.
- **C — palette only, no keyboard grab.** Rejected: it is not a leader, only a
  cheat-sheet; the user still presses real compositor binds.
- **Data model — flat map vs tree.** Chosen middle: a tree-capable declaration
  format, with one navigation level shipped in v1.

## Design

### 1. `keybinds` declaration (plugin API v2, additive)

A plugin table may include `keybinds`, a contiguous list of nodes. A node:

| field | rule |
|---|---|
| `key` | non-empty string, one key name (`m`, `enter`, `space`, …) |
| `label` | optional display string; defaults to the command/trigger name |
| `command` | leaf: plugin command name, optional `args` object |
| `trigger` | leaf: toolkit command (`tag`, `session-toggle`, `output_mode`, `draft.*`), optional `args` |
| `children` | submenu: contiguous list of nodes |

Exactly one of `command`, `trigger`, `children` per node. A duplicate `key` within a
level, a malformed node, or an invalid name fails the plugin load (logged and
skipped), matching the existing `commands`/`events` declarations. A `keybinds = true`
flag is added to `features`.

```lua
keybinds = {
  { key = "m", label = "marker", command = "marker" },
  { key = "p", label = "paragraph", children = {
      { key = "e", label = "end paragraph", command = "end-paragraph" },
  }},
  { key = "s", label = "toggle dictation", trigger = "session-toggle" },
}
```

### 2. Host aggregation and exposure

The host collects each loaded plugin's tree at load (keyed by plugin name), validates
it, and serves it on a new query:

```
-> {"cmd":"keybinds"}
<- {"ok":true,"plugins":[{"plugin":"markdown","binds":[ …nodes… ]}, …]}
```

Each declared node is echoed declaratively (key, label, command/trigger/args, and
recursively `children`). The reply is static for the life of the daemon, so it is a
dedicated query rather than folded into the polled `status`.

### 3. `sttpipe leader` surface and interaction

New subcommand:

1. Connect to `socket_path` and query `keybinds`. Unreachable socket or no binds → a
   short message / `OFF` palette and a non-zero exit.
2. Create a layer surface (top-centre, same placement and fonts as the overlay),
   `KeyboardInteractivity::Exclusive`, a full-surface input region, and bind
   `wl_keyboard` (xkb keymap via smithay-client-toolkit).
3. Render the palette grouped by plugin.
4. On a keypress: match the top-level `key` across all plugins (single, unambiguous).
   A leaf dispatches and tears down. Escape, or an idle timeout (default ~2 s), tears
   down with no action. A `children` node in v1 is shown as a group header only.
5. Release the keyboard, destroy the surface, exit.

```
┌ leader ────────────────────────┐
│ markdown     m  marker         │
│              p  paragraph      │
│ dictation    …                 │
│ helix        j  jumplist       │
│ cues         c  cue            │
└────────────────────────────────┘
```

### 4. Palette rendering

New pure layout + draw functions in `sttpipe-overlay` (mirroring the existing
`layout`/`draw`), driving a small leader renderer in the `sttpipe` binary. Reuses
fonts and placement so the palette reads as the same panel.

### 5. Dispatch

Reuse the CLI transport. A `command` leaf becomes `{"cmd":"command","name":…,"args":…}`;
a `trigger` leaf becomes the toolkit request the CLI already builds (`tag`,
`session-toggle`, `output_mode`, `draft.*`). The leader never mutates session state
directly — it goes through the socket like any other client.

### 6. Config

A minimal `[leader]` section: `timeout_ms`, and possibly placement. Plugin
declarations need no config.

## What's left to the builder

- The exact key-name vocabulary (keysym → canonical name).
- Surface sizing/scrolling when the palette exceeds one screen.
- Behaviour on an unmatched key (ignore vs keep waiting vs close).
- Whether to also list the standard compositor binds (`Mod+1…3`) for reference.
- Config key names and defaults.

## Verification

- Loader tests: a valid `keybinds` tree loads; a malformed node or duplicate key
  fails that plugin's load.
- API fixture: the existing v2 contract fixture still loads (additive); a new fixture
  exercises `keybinds`.
- Protocol test: the `{"cmd":"keybinds"}` reply shape.
- Leader matching: pure unit tests (chord → action), like `layout_tests`.
- Palette layout snapshot tests in `sttpipe-overlay`.
- `args.rs` test for the `leader` subcommand.
