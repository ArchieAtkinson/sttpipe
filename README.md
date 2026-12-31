# voice-bridge

A local streaming voice layer for tagged dictation into Helix, shipped as a single Rust binary with Lua plugins. During a voice-bridge session the daemon captures the microphone, runs **Nemotron Speech Streaming English 0.6B** through transcribe.cpp, types committed text as you speak, and inserts **prose**, **thought**, **comment** and numbered markers. Nemotron is cache-aware, so every chunk processes only new audio instead of re-encoding a long left window. Parakeet Unified remains available as a buffered mode.

No cloud service, no LLM, and no spoken command mode by default. The optional bundled `commands` plugin adds deterministic spoken commands such as "vex mark" and "vex blank" (see [Spoken commands](#spoken-commands)).

## How it works

- **Continuous capture.** A session starts `pw-record` (16 kHz mono f32le) and a worker process that keeps the model loaded. Tag changes, paragraph ends and markers do not stop the microphone or reload the model.
- **Segments and barriers.** A tag change, `end-paragraph`, marker or session stop records a barrier at the current capture sample. Audio before it belongs to the old tag; audio after it belongs to the next segment. Capture continues while the old segment is finalised, so there is no gap.
- **Live typing.** The worker streams append-only `committed` text and volatile `tentative` text. With `live_typing = true` (default), the daemon types only committed extensions; tentative text is never typed. At the barrier it types the remaining final suffix, closes the wrapper and adds the separator. With `live_typing = false`, text is typed only as each segment ends.
- **Neutral core, Lua plugins.** The core owns capture, STT, segments, opaque tag names, barriers, token timing, plain whitespace handling, the output ledger and the socket server; it knows nothing about markdown wrappers, markers, editors, `wtype`, hooks or cue tones. The bundled `markdown`, `helix`, `hooks` and `cues` plugins implement those adapters in Lua 5.4. With `plugins = []` dictation is plain text.
- **Typing in insert mode.** The `helix` plugin types text and markers directly via `wtype` and does not send `Esc`, `Esc`, `i` first. Leave Helix in insert mode at the caret where dictation should go. Markers type `[Mn] `, then use `Esc`, `Ctrl-s`, `i` to save the jumplist position and return to insert mode.
- **Typing worker.** Each consumer plugin has its own serial worker, so capture and STT callbacks never wait for typing. Queued plain-text deltas are coalesced into one `wtype` call while preserving order around markers and segment boundaries.
- **Markers** are segment boundaries. The text spoken before the marker is finished and typed first, then `[M<n>] ` is typed and the spot is saved to Helix's jumplist; the marker is logged with that segment's text and tag. Recording continues under the same tag.
- **Tags** are sticky opaque names. Default `prose`; `voice-bridge tag <name>` accepts any non-empty name. The bundled `markdown` plugin adds `comment` and `thought` wrappers; other tags are typed as plain text. A paragraph can mix tags.

### Output formats

| Tag | Formatted block | Inline segment | Paragraph-ending segment |
|---|---|---|---|
| prose | `body` | `body ` | `body⏎⏎` |
| thought | `*body*` (`*` escaped) | `*body* ` | `*body*⏎⏎` |
| comment | `<!-- body -->` (`--` → `- -`) | `<!-- body --> ` | `<!-- body -->⏎⏎` |

Example of one mixed paragraph:

```markdown
I had an idea. *maybe move the opening.* <!-- check this fact. --> I'll continue.
```

Empty segments produce no text; their marker still logs `(no utterance)`. Numbers persist in `$XDG_STATE_HOME/voice-bridge/markers.md` as `- [M3] 2026-12-30 12:34:56 [thought] — the utterance text`.

## Requirements

- Linux with Niri on Wayland, Helix in a terminal, PipeWire (`pw-record`, `pw-play`), `wtype`.
- The Nix dev shell (`nix develop` or direnv) supplies Rust/Cargo, CMake, libclang, and Vulkan headers for `stt-worker`. A manual setup needs those same build inputs.
- The **transcribe.cpp** Nemotron Speech Streaming English 0.6B GGUF, normally at `~/.local/share/com.pais.handy/models/nemotron-speech-streaming-en-0.6b-Q8_0.gguf`. Download `nemotron-speech-streaming-en-0.6b-Q8_0.gguf` (730 MB) from `handy-computer/nemotron-speech-streaming-en-0.6b-gguf` and place it there. Do **not** use NVIDIA's `nemotron-speech-streaming-en-0.6b.q8_0.gguf` (700 MB): that is a NeMo-Speech.cpp conversion with a different architecture and transcribe.cpp will report `unsupported architecture`. The Parakeet Unified English 0.6B GGUF is still supported for buffered mode.
- No Helix config changes.

## Build and setup

```sh
cargo build --release -p voice-bridge --manifest-path native/Cargo.toml
cargo build --release -p voice-bridge-stt-worker --manifest-path native/Cargo.toml
# optional Vulkan backend instead of CPU:
# cargo build --release -p voice-bridge-stt-worker --manifest-path native/Cargo.toml --features vulkan
```

The binary is at `native/target/release/voice-bridge` (or `nix build` exposes `packages.<system>.voice-bridge`, which installs both `voice-bridge` and `voice-bridge-stt-worker`; `packages.<system>.voice-bridge-stt-worker` exposes the worker alone). `voice-bridge` looks for the worker on `PATH`, next to its own executable, or at `native/target/release/voice-bridge-stt-worker`; point `stt_worker_bin` at it explicitly if needed. Add to `~/.config/voice-bridge/config.toml`:

```toml
stt_worker_bin = "/home/archie/empty/native/target/release/voice-bridge-stt-worker"
# live_typing defaults to true; set false to type only at segment boundaries
# live_typing = true
# optional: choose a PipeWire source instead of the default microphone
# capture_target = "alsa_input.usb-your-mic"
```

The default live model is Nemotron's cache-aware stream with 480 ms lookahead. Its settings are:

```toml
stt_stream_mode = "cache_aware"
stt_att_right = 6        # 6 -> 480 ms lookahead; 13 -> 1040 ms, 1 -> 80 ms
stt_feed_ms = 160        # batch audio before feeding the worker
stt_backend = "auto"     # or "vulkan" / "cpu"
model_path = "~/.local/share/com.pais.handy/models/nemotron-speech-streaming-en-0.6b-Q8_0.gguf"
```

The worker prints `worker model ready: ... (backend=..., arch=...)` to stderr. Set `stt_perf_log = true` to also log `stream perf:` lines once per second while tuning. Check that it reports `vulkan` when built with the Vulkan feature.

Parakeet Unified uses the buffered stream instead. Its geometry is a throughput trade-off: a small chunk re-encodes the 5.6 s left window many times per second. The default is the conservative 1040/1040 ms geometry; 560/560 is the mild step-up if the GPU has headroom:

```toml
stt_stream_mode = "buffered"
model_path = "~/.local/share/com.pais.handy/models/parakeet-unified-en-0.6b-Q8_0.gguf"
stt_left_ms = 5600
stt_chunk_ms = 1040
stt_right_ms = 1040
```

Then:

```sh
native/target/release/voice-bridge serve   # creates $XDG_RUNTIME_DIR/voice-bridge.sock; preloads the worker
```

Niri binds (adjust the checkout path; `serve` must be running):

```kdl
binds {
    Mod+Alt+1 { spawn "/home/archie/empty/native/target/release/voice-bridge" "tag" "prose"; }
    Mod+Alt+2 { spawn "/home/archie/empty/native/target/release/voice-bridge" "tag" "comment"; }
    Mod+Alt+3 { spawn "/home/archie/empty/native/target/release/voice-bridge" "tag" "thought"; }
    Mod+Alt+V { spawn "/home/archie/empty/native/target/release/voice-bridge" "session-toggle"; }
    Mod+Alt+Return { spawn "/home/archie/empty/native/target/release/voice-bridge" "end-paragraph"; }
    Mod+Alt+M { spawn "/home/archie/empty/native/target/release/voice-bridge" "command" "marker"; }
}
```

Cue tones (Hz): prose 660, comment 520, thought 440, marker 880, paragraph 740, error 220. The current tag's tone also plays when a session starts.

## Floating overlay

The overlay opens a small, read-only panel at the top center of the output. It shows the session state and active tag, a live microphone-level meter, and the keybinds configured for display in a horizontal row. It is a native Wayland layer-shell surface built with smithay-client-toolkit and software rendering (tiny-skia/fontdue), with no GTK stack. The panel never takes keyboard focus, and passes pointer input through to the window below. It polls the daemon over the existing socket and shows `OFFLINE` when the daemon is not running. Text is rendered with embedded Liberation Mono (SIL Open Font License 1.1, `native/voice-bridge/assets/LiberationMono-LICENSE.txt`).

```sh
native/target/release/voice-bridge serve --overlay
native/target/release/voice-bridge overlay
```

`serve --overlay` launches the overlay as a child process with the same config and stops it when the daemon exits. If the overlay cannot start, dictation keeps running. You can also run `voice-bridge overlay` separately. From Niri, start both:

```kdl
spawn-at-startup "sh" "-c" "cd /home/archie/empty && native/target/release/voice-bridge serve --overlay"
```

The overlay reads its keybinds from the Niri config (`$NIRI_CONFIG`, else `$XDG_CONFIG_HOME/niri/config.kdl`, following top-level `include` files). It picks out `spawn` / `spawn-sh` binds that run `voice-bridge` with `session-toggle`, `tag`, `end-paragraph`, `marker` or `command <name>`, and labels them `talk`, the tag name, `paragraph`, `marker` and the command name. If no matching binds are found, it falls back to the six binds above.

To override what the overlay displays, set `overlay_binds` explicitly in `~/.config/voice-bridge/config.toml`; an explicit list, including an empty one, replaces the Niri lookup:

```toml
overlay_binds = [
  { keys = "Mod+Alt+V", label = "talk" },
  { keys = "Mod+Alt+1", label = "prose" },
]
```

`status` includes `input_level` (0–1), the smoothed RMS level of the microphone signal. It measures amplitude, not detected speech, and is zero while idle.

## CLI

```
voice-bridge serve                 # add --overlay to launch the status panel alongside it
voice-bridge overlay               # standalone always-on-top status panel
voice-bridge session-toggle        # start capture / stop, finish the last segment, go idle
voice-bridge end-paragraph         # finish the segment with a blank line; continue in prose
voice-bridge tag <name>            # any non-empty tag; default prose
voice-bridge command <name> [key=value ...]
voice-bridge marker                # alias for: voice-bridge command marker
voice-bridge status                # "<state> <tag>", e.g. "recording thought"
```

Custom commands are defined by plugin `on_command` handlers; the bundled `markdown` plugin defines `marker`. Both `voice-bridge command <name>` and a plugin-issued `{ op = "command", name = ..., args = ... }` action emit a `command` event and are delivered to consumer `on_command` handlers. Key bindings are manual Niri binds to `voice-bridge command <name>`. All commands accept `--config PATH` before the subcommand. There is no `hook` or `install-hook` subcommand.

## Configuration

`~/.config/voice-bridge/config.toml` (all keys optional; `~` expanded):

| Key | Default |
|---|---|
| `socket_path` | `$XDG_RUNTIME_DIR/voice-bridge.sock` (else `/tmp/voice-bridge-<uid>.sock`) |
| `wtype_bin` | `wtype` |
| `key_delay_ms` | `25` |
| `player_cmd` | `["pw-play"]` |
| `cue_dir` | `$XDG_CACHE_HOME/voice-bridge/cues` |
| `markers_path` | `$XDG_STATE_HOME/voice-bridge/markers.md` |
| `capture_bin` | `pw-record` |
| `capture_target` | unset (PipeWire default source) |
| `stt_worker_bin` | `native/target/release/voice-bridge-stt-worker` if built there, else `voice-bridge-stt-worker` on `PATH` |
| `model_path` | `$XDG_DATA_HOME/com.pais.handy/models/nemotron-speech-streaming-en-0.6b-Q8_0.gguf` |
| `stt_stream_mode` | `cache_aware` (`buffered` for Parakeet Unified) |
| `stt_att_right` | `6` (480 ms lookahead for cache-aware) |
| `stt_feed_ms` | `160` |
| `stt_backend` | `auto` (`vulkan` or `cpu` to force) |
| `stt_perf_log` | `false` |
| `stt_left_ms` / `stt_chunk_ms` / `stt_right_ms` | `5600` / `1040` / `1040` (buffered mode) |
| `live_typing` | `true` |
| `plugin_dir` | `$XDG_CONFIG_HOME/voice-bridge/plugins` |
| `plugins` | `["markdown", "helix", "hooks", "cues"]` (ordered list; `plugins = []` disables all) |
| `hook_timeout_ms` | `2000` |
| `hooks` | `{}` (table of event name to command list) |
| `commands` | `{}` (optional spoken-command `guard` and `phrases` overrides; defaults in `commands.lua`) |
| `silence` | `{ threshold = 0.05, tick_ms = 250 }` (audio-level silence signal; see [Silence](#silence)) |
| `plugin_config` | `{}` (per-plugin settings table; see [Plugin settings](#plugin-settings)) |
| `niri_config_path` | `$NIRI_CONFIG`, else `$XDG_CONFIG_HOME/niri/config.kdl` |
| `overlay_binds` | unset: read matching binds from Niri; explicit `{ keys, label }` tables override |

The old `editor` key is ignored; `plugins` selects the active plugins, which is how the Helix integration is enabled or replaced.

## Plugin settings

Per-plugin settings live under `plugin_config.<plugin>` and are passed read-only to Lua as `vb.config.plugin_config.<plugin>`. Core does not interpret plugin keys; each loaded plugin validates its own table in `validate(config)` (raising aborts startup), and sections for plugins that are not loaded are ignored.

```toml
[plugin_config.cues]
tag_cues = { note = { freq = 600, duration_ms = 80 } }

[plugin_config.pause]
pause_ms = 1500
action = "paragraph" # paragraph | marker | tag | stop | none
tag = "prose"        # required when action = "tag"
emit_marker = false  # emit a silence marker event before the action
```

## Plugins and hooks

Plugins are Lua 5.4 files loaded in the order listed by `plugins`. Each entry resolves as `<plugin_dir>/<name>.lua` if that file exists, otherwise as a bundled plugin embedded in the binary from `plugins/<name>.lua` (`markdown`, `helix`, `hooks`, `cues`, `commands`, `pause`). A missing or broken plugin is logged and skipped; a plugin implementing `validate(config)` runs it at startup for every role VM it is loaded into, and a raised error aborts startup. Ordinary Lua errors during callbacks log and disable only that plugin; an invalid return, including a malformed action entry, does the same. Plugin instances are process-lifetime and keep their state across sessions. A plugin with several roles is loaded once per role in separate Lua VMs; those role VMs can exchange JSON messages with `vb.send(role, message)` and `on_message(from_role, message)`, and a plugin may declare `commands = { "name", ... }` to receive only those custom commands. The full API contract is in [docs/api.md](docs/api.md).

Each plugin is a Lua module returning a table with one or more roles:

- **Formatter**: `format(tag, raw, final_)` returns the formatted segment prefix, or `nil` to fall through to the next formatter and finally core's plain formatter (trim leading/trailing whitespace). It is a pure function of the segment's raw text; `final_` is true at the segment boundary, and its output for growing `raw` must extend the previously returned output. If it does not (for example because the plugin failed and was disabled), core never deletes already typed text: the segment degrades to appending remaining raw deltas and rejects further remove/replace edits. The bundled `markdown` plugin formats `comment` (`<!-- body -->`, `--` -> `- -`) and `thought` (`*body*`, `*` escaped) and returns `nil` for everything else.
- **Transformer**: `feed(token)` and `flush()` return `{ tokens = {...}, actions = {...} }`. Tokens have `text`, `segment`, `tag`, and optional `t0_sample`/`t1_sample`; returning a new table can rewrite, split, drop, hold, release or add tokens. `feed` runs per word token and `flush` at segment final (`live_typing = false` still runs transformers, only emission timing changes). If `feed` fails, the host makes a best-effort `flush` call to release tokens the plugin was holding, passes the current token through, and then disables the plugin.
- **Consumer**: `on_ops(ops)` receives an ordered batch of output ops; `on_event(event)` receives lifecycle/input events; `on_command(name, args)` receives custom command ops; `on_job(job, result)` receives async `spawn` completions; `on_message(from_role, message)` receives messages sent from another role of the same plugin. `on_ops`, `on_event`, `on_job`, `on_message` and `on_command` may return an action list. A consumer that declares `commands = { ... }` receives only the listed custom commands; an undeclared consumer receives every command and reports unsupported names itself. Each consumer has its own serial worker and pending queue, so a slow plugin blocks only itself. `on_message` also works on formatter and transformer VMs, where it runs at the start of the next `format`/`feed`/`flush` call and any return value is ignored.

`on_ops` op tables are `{ op = "append", segment = n|nil, text = "..." }`, `{ op = "replace", segment = n, count = n, text = "..." }` and `{ op = "command", name = "...", args = { ... } }`. `on_event` receives `{ event = "...", at_sample = n, at_ms = ..., state = "...", tag = "...", data = { ... }, timeline = { events = {...}, tokens = {...} } }`, with the same fields as the hook JSON payload below.

The host module `require("voice_bridge")` provides `api_version` (currently `1`), a `features` table, read-only `role` (`"formatter"`, `"transformer"` or `"consumer"`), read-only `config`, `json.encode` / `json.decode`, `log`, `paths.state_dir` / `paths.plugin_dir`, `sleep(seconds)`, `time()`, `command_argv(string)` (shell-style split plus `~` expansion), `run(argv, opts)` (blocking), `spawn(argv, opts)` (async, consumer role only, delivering `on_job` with `stdout`, `stderr`, `code`, `timed_out`, `error`), `status()` (read-only `{ state, tag, input_level }` snapshot), `timeline()` (the current `{ events, tokens }` payload), `send(role, message)` (queues a JSON-serializable message to another role VM of this plugin, returning `false` when its inbox is full), and `fail(message)` (fatal plugin failure: stop capture/STT, go idle, emit an error event, keep serving commands). `run`/`spawn` options are `stdin`, `timeout_ms` and `env`. `status` and `timeline` are safe to call from formatter and transformer callbacks.

Example transformer in `~/.config/voice-bridge/plugins/upper.lua` (with `plugins = ["markdown", "helix", "hooks", "cues", "upper"]`):

```lua
return {
  feed = function(token)
    return {
      tokens = {
        { text = string.upper(token.text), segment = token.segment, tag = token.tag,
          t0_sample = token.t0_sample, t1_sample = token.t1_sample },
      },
    }
  end,
  flush = function()
    return {}
  end,
}
```

The bundled `helix.lua` is a consumer: it turns `append` ops into `wtype` text/Return steps, `replace` ops into BackSpace deletion plus retyped text, and answers `jumplist` and `type_marker` (`[Mn] ` plus `Escape`, `Ctrl-s`, `i`). The bundled `markdown.lua` is a formatter and consumer: it formats `comment`/`thought` and implements the `marker` command (numbering, `markers.md` log, and a non-paragraph `boundary` whose `after` action asks Helix to type the marker). The other action vocabulary is shared by transformers, consumers and hooks: `append` (while recording, format through the open segment's tag formatter and type; while idle, insert raw unformatted text), `remove` (delete trailing typed output of the open segment), `replace` (remove then append), `trigger` (run a session command: `tag` with `args.name`; an empty tag name is logged and ignored, `end-paragraph`, `session-toggle`), `command` (forwarded to consumers; `helix` handles `jumplist` and `type_marker`) and `boundary` (`paragraph_end = bool`, optional `next_tag`, optional `after` action list applied after the segment closes, its final text and separator are emitted, and the next segment or idle state is installed; `marker` uses this to end the segment and insert the marker) and `silence` (`{ op = "silence", duration_ms = n? }`, a non-typing marker that emits a `silence` event into the timeline, consumers and hooks). Plugin actions apply in order with pending typing. Editing is limited to trailing output of the open segment: closed segments, segment separators, closed tag wrappers and boundaries are edit barriers. Remove/replace that would cross them, or that is out of range or has no open segment, is logged and ignored; idle `append` is the exception and types immediately.

The bundled `cues.lua` consumes events and plays the cue tones with `player_cmd`; tag cues can be overridden under `[plugin_config.cues]` with `tag_cues = { note = { freq = 600, duration_ms = 80 } }`. It plays the marker tone on a `command` message named `marker` (and still accepts a legacy `marker` event), and plays the paragraph tone on `end_paragraph`. The bundled `hooks.lua` consumes events and runs hook commands. Hooks are one-shot subprocesses configured under `[hooks]`, with commands parsed by shell-style splitting and always run off the capture/STT threads. Events are `session_start`, `session_stop`, `segment_final`, `tag`, `marker`, `command`, `end_paragraph`, `session_toggle`, `error`, `silence`, `silence_start`, `silence_tick` and `silence_end`; unknown event names are rejected at startup. For example:

```toml
[hooks]
segment_final = ["~/bin/notify"]
marker = ["~/bin/marker-script --flag"]
```

Each hook receives one JSON object on stdin with `event`, `at_sample`, `at_ms` (at 16 kHz samples, so `at_sample / 16`), `state`, `tag`, `data` (event-specific fields) and `timeline`:

```json
{
  "event": "tag",
  "at_sample": 8000,
  "at_ms": 500.0,
  "state": "recording",
  "tag": "thought",
  "data": {"name": "thought"},
  "timeline": {
    "events": [
      {"name": "tag", "at_sample": 8000, "at_ms": 500.0, "data": {"name": "thought"}}
    ],
    "tokens": [
      {"text": "hello ", "segment": 0, "tag": "prose", "t0_sample": 4000, "t1_sample": 6000, "t0_ms": 250.0, "t1_ms": 375.0}
    ]
  }
}
```

`data` carries `{"tag": ...}` for `session_start`/`session_stop`, `{"segment", "tag", "text", "next_tag"}` for `segment_final`, `{"name": ...}` for `tag`, `{"name": ..., "args": {...}}` for `command`, `{"message": ..., "source": ...}` for `error`, `{}` for `end_paragraph`, `{"action": "start"|"stop"}` for `session_toggle`, `{}` for `silence_start`, `{"silent_ms": ...}` for `silence_tick`, `{"silent_ms": ..., "reason": "speech"|"session_stop"}` for `silence_end`, and optional `{"duration_ms": ...}` for a plugin-emitted `silence` marker. The timeline lists events and tokens recorded so far, including the triggering event. A hook writes a JSON list of actions to stdout:

- `{"op": "append", "text": "..."}`
- `{"op": "remove", "count": 2}`
- `{"op": "replace", "count": 1, "text": "..."}`
- `{"op": "trigger", "command": "tag", "args": {"name": "thought"}}` (also `end-paragraph`, `session-toggle`)
- `{"op": "command", "name": "jumplist", "args": {}}`
- `{"op": "boundary", "paragraph_end": false, "after": [{"op": "command", "name": "type_marker", "args": {"number": 1}}]}`
- `{"op": "silence", "duration_ms": 120}` (`duration_ms` optional)

For example:

```json
[{"op": "append", "text": " [hooked]"}, {"op": "trigger", "command": "tag", "args": {"name": "comment"}}]
```

Each hook command runs in its own background process. Hook actions are applied asynchronously when that command finishes, so actions from concurrent hooks can apply out of event order, and triggers and edits run against the state and capture position at handling time rather than the event's `at_sample`. Non-zero exit, invalid JSON, or a run exceeding `hook_timeout_ms` is logged and ignored; the session continues. Stdout must be a JSON list, so print `[]` when there are no actions.

Audio plugins (denoise, VAD) are deferred to v2.

## Spoken commands

The bundled `commands` plugin is an opt-in transformer that recognises deterministic spoken commands in committed STT text. It holds the guard word until the next word arrives, drops the command tokens from typed output, and returns an existing action. Enable it with:

```toml
plugins = ["commands", "markdown", "helix", "hooks", "cues"]
```

Keep `commands` before any transformer that rewrites words.

Default vocabulary (case and surrounding punctuation ignored):

| Spoken tokens | Action |
|---|---|
| `vex mark` / `vex marker` | runs the `marker` custom command; `markdown` allocates `[Mn]`, logs it and Helix types it |
| `vex blank` / `vex paragraph` / `vex para` | `end-paragraph` (blank line, back to prose) |
| `vex norm` / `vex text` / `vex prose` / `vex pros` | `tag prose` |
| `vex note` / `vex comment` | `tag comment` |
| `vex thought` / `vex think` | `tag thought` |

The short one-syllable words are the defaults; the longer alternatives are kept as aliases so `prose`/`pros`, `marker`, `paragraph` and `comment` still work.

The guard word may appear anywhere; only `guard + phrase` is consumed. Ordinary sentences pass through unchanged ("Put a new paragraph over there."). The guard is held until the next token; on a phrase mismatch all held tokens are released in order. `flush` (segment end) releases held tokens without triggering.

```toml
[commands]
guard = "vex"

[commands.phrases]
marker = ["mark", "marker"]
paragraph = ["blank", "paragraph", "para"]
prose = ["norm", "text", "prose", "pros"]
comment = ["note", "comment"]
thought = ["thought", "think"]
```

Phrases are lists of alternatives; multi-word phrases are allowed (for example `paragraph = ["new paragraph"]`), and unspecified keys keep their defaults. One command phrase may not be a prefix of another; ambiguous phrases, an empty guard, empty phrase lists and unknown keys abort startup through the plugin's `validate(config)`.

**Boundary timing and held words.** A spoken command is recognised when its final word is committed by streaming STT, roughly 0.5-1 s after speech. The resulting action applies at the current capture sample, not retroactively at the token timestamp, so the boundary can land after you have already started the next words. Tokens committed after the command in the old segment are held by the plugin and released into the next segment once it starts (or when that segment finishes, if you stop talking). So text spoken after `vex mark`, `vex blank` or `vex think` is typed after the marker, after the paragraph break or under the new tag. `vex mark` is routed through the `markdown` consumer worker, so its boundary is asynchronous; the held tokens also keep later words from racing ahead of it. No pause is required; the cue tone is the confirmation. If a tag command names the tag already active, no boundary is created and following text is not held. Sample-accurate triggers would still need a core change (token-timestamp boundaries plus audio lookback) and are not implemented.

Caveats: timeline events and hooks still record the raw STT tokens in the segment they arrived in, and marker log text comes from the raw `segment_final` text, so spoken command words (and words moved into the next segment) remain in those records even though typed text is placed differently. The parser's `command` action does not emit the `command` lifecycle event; the cue is the acknowledgement.

## Pause plugin

The bundled `pause` plugin is opt-in (`plugins = ["markdown", "helix", "hooks", "cues", "pause"]`). It watches `silence_tick` events and, once `plugin_config.pause.pause_ms` of silence passes, performs one configured action per silence stretch:

- `paragraph` (default): `trigger end-paragraph`
- `marker`: `command marker` (handled by `markdown`)
- `tag`: `trigger tag` with `plugin_config.pause.tag`
- `stop`: `trigger session-toggle` (auto-stop)
- `none`: no trigger

With `emit_marker = true` it first emits `{ op = "silence", duration_ms = silent_ms }` so the pause is recorded in the timeline and hooks. It requires at least one new STT token since the session started or since its previous action, so an empty session or noise-only pause does not extend/close paragraphs; it never acts on `silence_end` or while idle. Actions apply asynchronously, so a pause boundary can land slightly after speech resumes, like other consumer actions.

## Silence

While a session is recording, core compares each captured frame's raw audio level (`frame_level`) against `silence.threshold` (0..1, default `0.05`) and emits timeline/plugin/hook events:

- `silence_start` with `data = {}` when the level first stays below the threshold.
- `silence_tick` every `silence.tick_ms` (default `250`) while silent, with `data = { silent_ms = ... }` (cumulative silence duration).
- `silence_end` when audio rises back above the threshold with `data = { silent_ms = ..., reason = "speech" }`, or when the session stops while still silent with `reason = "session_stop"`.

Silence is only detected during a recording session; nothing is captured or signalled while idle. Plugins can react with `on_event` (for example a threshold on `event.data.silent_ms`) and hooks can subscribe to the same event names. A plugin-emitted `{ op = "silence", duration_ms = n? }` action emits a separate `silence` marker event with the optional `duration_ms`; it does not pause or delay typing.

## Operating rules and caveats

- Start sessions with the voice-bridge talk key. Do not press another dictation tool's hotkey during a session; both would record and type independently.
- The cache-aware live engine is English-only and has slightly lower accuracy than Parakeet Unified. Its text is the final text in Helix; it is not silently replaced by a later Parakeet pass.
- All typing targets the focused window. Keep Helix focused and leave the caret where text should go. Streaming typing follows the caret continuously, so moving it mid-utterance moves subsequent text too.
- Live typing is irreversible. Only the append-only committed prefix is typed. If the final segment text revises that prefix, the daemon does not repair Helix: it closes the tag wrapper, plays the error tone and logs the divergence. Keep `live_typing` off until you have checked this with your preset/backend.
- A tag key affects audio captured after the key. Boundaries fall on 80 ms capture frames, so ownership has at most that quantisation plus PipeWire latency.
- If the worker or capture process fails, the session stops, the open wrapper is closed and an error tone plays. Text already typed is kept; uncommitted speech in the failed segment is lost. The next session starts a fresh worker process (reloading the model), so fixing the model path or rebuilding does not require restarting `serve`.

## Manual smoke checklist

- `native/target/release/voice-bridge serve` starts, preloads the worker, logs `stt worker ready`, and removes the socket on Ctrl-C. With `--overlay`, the panel opens with it and closes on exit.
- Session: talk key starts capture, speak and watch committed text appear when `live_typing = true`, then talk key ends the paragraph and goes idle.
- Mixed paragraph: prose → thought key → speak → `prose` key → speak → `end-paragraph` produces `prose *thought* prose` on one line with a blank line after, without stopping capture.
- Marker: while recording, `Mod+Alt+M` finishes prior text, types `[M1] `, saves the spot in Helix's jumplist (`Space j`), logs the segment text and continues under the same tag; while idle it writes `[M1] ` immediately.
- Spoken commands (with `commands` enabled): say `vex mark` (continue talking if you like) and hear the marker tone; already-started following words appear after `[Mn] `. Same for `vex blank` and `vex think`; ordinary sentences containing those words type unchanged.
- Cues for prose/comment/thought/marker/error are distinct. A worker/capture failure shows the error tone and returns to idle.
- Overlay: starts offline without the daemon, reconnects when it appears, follows recording/idle and tag changes, shows a moving input meter only while recording, and leaves keyboard focus and clicks with Helix.

## Development

```sh
cargo test --manifest-path native/Cargo.toml            # Rust unit and plugin tests
cargo build --release -p voice-bridge --manifest-path native/Cargo.toml
pytest tests/integration -m integration                 # real-Helix PTY test; skips without hx
```

The integration test drives the built `native/target/release/voice-bridge` binary with the bundled `helix.lua` plugin and a recording fake `wtype`; set `VOICE_BRIDGE_BIN` to test another build. Since the repository no longer ships a Python project file, install the test-only Python dependencies separately, for example `python -m venv .venv && .venv/bin/pip install pytest pexpect`, then run `.venv/bin/pytest tests/integration -m integration`.

The native worker lives in `native/stt-worker/`. Its protocol is newline-delimited JSON: commands `begin`, `audio` (base64 f32le), `end`, `cancel`, `shutdown`; events `ready`, `update(committed, tentative)`, `final`, `error`.
