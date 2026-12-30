# Minimal core, plugin commands and formatters — design

## Intent

Keep the core to live speech-to-text: capture, streaming STT, segments, opaque tags, events and the output ledger. Formatting, markers, editor integration, cues and hooks belong in Lua plugins. Users can define custom commands invoked with `voice-bridge command <name>` and bind them in Niri themselves.

## Goals

- Core accepts any non-empty tag name, default `"prose"`; no fixed tag enum.
- Core performs only plain whitespace trimming/holdback by default.
- A default `markdown` plugin adds `comment` and `thought` wrapping and the `marker` command plus marker log.
- `voice-bridge command <name> [key=value ...]` dispatches a command to plugin `on_command`.
- Disabling all plugins leaves plain live dictation.

## Non-goals

- Auto-generating or editing Niri key bindings.
- Moving capture, STT, segmenting, tag state, timeline or the output ledger into plugins.
- Changing the marker log format or Helix typing behavior.

## Architecture

Core keeps opaque tag strings, segments and boundaries. Formatting is a new synchronous Lua plugin role:

```lua
format = function(tag, raw, final) return formatted_or_nil end
```

It is a pure function of the raw segment text, so core can diff formatted output for live typing and remove/replace. Plugins are tried in config order; nil falls through to core's plain formatter (trim leading/trailing whitespace, hold trailing whitespace while not final).

Core adds a generic `boundary` action for plugins:

```lua
{ op = "boundary", paragraph_end = false, next_tag = "optional", after = { ...actions... } }
```

It ends the current segment at the current sample; `after` actions run after the segment's final text and separator are emitted. The markdown plugin's `marker` command allocates/logs marker numbers, returns a non-paragraph boundary whose `after` action sends `type_marker` to the Helix plugin.

Core dispatches `voice-bridge command <name>` by emitting a `command` event and sending the command to plugin `on_command`. `tag`, `end-paragraph` and `session-toggle` stay core session commands. `voice-bridge marker` remains a CLI alias for `command marker`; the marker logic lives only in the plugin.

## Plugins

- `markdown.lua` — formatter for `comment` (`<!-- body -->`, `--` -> `- -`) and `thought` (`*body*`, `*` escaped); `marker` command, numbering and `markers.md` log. Returns nil for other tags.
- `helix.lua` — types output; `on_command("type_marker", args)` types `[Mn] ` plus jumplist steps; `on_command("marker")` is a silent no-op because markdown owns it.
- `cues.lua` — plays tag cues from configured/default tag names; plays the marker cue on the `command` event with `name == "marker"` (and keeps handling legacy `marker` events).
- `hooks.lua` — generic; accepts the new `command` hook event.

## Compatibility

- Marker log format stays `- [M<n>] YYYY-MM-DD HH:MM:SS [tag] — text` with `(no utterance)` for empty segments.
- Existing Helix typing, coalescing and `wtype` failure behavior stay unchanged.
- Overlay accepts any non-empty tag and recognizes `command <name>` binds; `command marker` labels as `marker`.
