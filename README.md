# voice-bridge

Local streaming dictation for Wayland, shipped as a Rust daemon (`voice-bridge`) with a separate STT worker and Lua plugins. During a session the daemon captures the microphone, runs **Nemotron Speech Streaming English 0.6B** through transcribe.cpp, and types committed text into the focused window (typically Helix in insert mode). The bundled plugins add tagged prose/thought/comment formatting, numbered markers with a marker log, cue tones, optional hooks, silence events, optional spoken commands and optional pause detection.

No cloud service, no LLM, and no spoken commands by default. Everything runs locally.

## Requirements

- Linux on Wayland with Niri (the overlay uses `wlr-layer-shell`), Helix in a terminal, PipeWire (`pw-record`, `pw-play`), and `wtype`.
- Rust/Cargo to build the binaries. The Nix dev shell (`nix develop` or direnv) also supplies CMake, libclang, and Vulkan headers for the STT worker. A manual setup needs those same build inputs.
- The **transcribe.cpp** Nemotron Speech Streaming English 0.6B GGUF, normally at `~/.local/share/com.pais.handy/models/nemotron-speech-streaming-en-0.6b-Q8_0.gguf`. Download `nemotron-speech-streaming-en-0.6b-Q8_0.gguf` (730 MB) from `handy-computer/nemotron-speech-streaming-en-0.6b-gguf` and place it there. Do **not** use NVIDIA's `nemotron-speech-streaming-en-0.6b.q8_0.gguf` (700 MB): that is a NeMo-Speech.cpp conversion with a different architecture and transcribe.cpp reports `unsupported architecture`. Parakeet Unified English 0.6B is also supported in buffered mode.
- No Helix config changes.

## Build and setup

```sh
cargo build --release -p voice-bridge --manifest-path native/Cargo.toml
cargo build --release -p voice-bridge-stt-worker --manifest-path native/Cargo.toml
# optional Vulkan backend instead of CPU:
# cargo build --release -p voice-bridge-stt-worker --manifest-path native/Cargo.toml --features vulkan
```

The binaries are at `native/target/release/voice-bridge` and `native/target/release/voice-bridge-stt-worker` (`just build`, `just worker`, `just worker-vulkan` wrap these). `nix build` exposes `packages.<system>.voice-bridge`, which installs both binaries, and `packages.<system>.voice-bridge-stt-worker` for the worker alone.

`voice-bridge` looks for the worker on `PATH`, next to its own executable, or at `native/target/release/voice-bridge-stt-worker`; point `stt_worker_bin` at it explicitly if needed. A minimal `~/.config/voice-bridge/config.toml`:

```toml
# optional: set only if the worker is not found automatically
# stt_worker_bin = "/path/to/voice-bridge-stt-worker"
# output_mode = "stream" (default), "segment" (type at segment end), or "draft" (hold in the notepad overlay)
# output_mode = "stream"
# optional: choose a PipeWire source instead of the default microphone
# capture_target = "alsa_input.usb-your-mic"
```

The default live model is Nemotron's cache-aware stream with 480 ms lookahead:

```toml
stt_stream_mode = "cache_aware"
stt_att_right = 6        # 6 -> 480 ms lookahead; 13 -> 1040 ms, 1 -> 80 ms
stt_feed_ms = 160        # batch audio before feeding the worker
stt_backend = "auto"     # or "vulkan" / "cpu"
model_path = "~/.local/share/com.pais.handy/models/nemotron-speech-streaming-en-0.6b-Q8_0.gguf"
```

The worker prints `worker model ready: ... (backend=..., arch=...)` to stderr. Set `stt_perf_log = true` to log `stream perf:` lines once per second while tuning. Check that it reports `vulkan` when built with the Vulkan feature.

Parakeet Unified uses the buffered stream. Its geometry is a throughput trade-off: a small chunk re-encodes the 5.6 s left window many times per second. The defaults are the conservative 1040/1040 ms geometry; 560/560 is the mild step-up if the GPU has headroom:

```toml
stt_stream_mode = "buffered"
model_path = "~/.local/share/com.pais.handy/models/parakeet-unified-en-0.6b-Q8_0.gguf"
stt_left_ms = 5600
stt_chunk_ms = 1040
stt_right_ms = 1040
```

For a declarative Nix/Home Manager setup that installs the package and runs the daemon and overlay as systemd user services, see [docs/installation.md](docs/installation.md): it covers the flake module (`inputs.voice-bridge.homeModules.default`), managed `settings`, runtime requirements and the Niri fallback.

## Quick start

```sh
native/target/release/voice-bridge serve   # binds $XDG_RUNTIME_DIR/voice-bridge.sock; preloads the worker
```

Add Niri binds (adjust the binary path; `serve` must be running). `session-toggle` and `tag` are built-in commands; `command end-paragraph` and `command marker` are plugin commands supplied by the default `dictation` and `markdown` plugins:

```kdl
binds {
    Mod+Alt+1 { spawn "/path/to/voice-bridge" "tag" "prose"; }
    Mod+Alt+2 { spawn "/path/to/voice-bridge" "tag" "comment"; }
    Mod+Alt+3 { spawn "/path/to/voice-bridge" "tag" "thought"; }
    Mod+Alt+V { spawn "/path/to/voice-bridge" "session-toggle"; }
    Mod+Alt+Return { spawn "/path/to/voice-bridge" "command" "end-paragraph"; }
    Mod+Alt+M { spawn "/path/to/voice-bridge" "command" "marker"; }
}
```

Press the talk key to start capture, speak, and press it again to stop. While recording, the active tag is sticky: tag changes, `command end-paragraph`, `command marker` and stop each record a boundary at the current capture sample, so audio before the boundary belongs to the old segment and audio after it to the next one. Capture continues across boundaries, so there is no gap.

To show the floating overlay as well:

```kdl
spawn-at-startup "sh" "-c" "cd /path/to/checkout && native/target/release/voice-bridge serve --overlay"
```

## Default plugins

By default `plugins = ["dictation", "markdown", "helix", "hooks", "cues", "silence"]`, loaded in order. Each name resolves to `<plugin_dir>/<name>.lua` if that file exists, otherwise to the bundled plugin embedded in the binary. A plugin that is missing or fails to load is logged and skipped; a plugin whose `validate(config)` raises an error aborts startup. The opt-in plugins `commands` and `pause` are not enabled by default. See [docs/api.md](docs/api.md) for the plugin contract.

| Plugin | What it does |
|---|---|
| `dictation` | Sets the starting tag to `prose` at session start unless a tag was explicitly chosen while idle, and returns to `prose` after stop or an idle error; defines the `end-paragraph` command (paragraph break, continue in `prose`). |
| `markdown` | Formats `thought` as `*body*` (escaping `*`) and `comment` as `<!-- body -->` (escaping `--` as `- -`); defines the `marker` command. |
| `helix` | Types output through `wtype`, coalescing consecutive text into one invocation; handles markers and jumplist saves. |
| `hooks` | Runs configured subprocesses for configured events. |
| `cues` | Plays generated cue tones for tags, markers, paragraph breaks and errors. |
| `silence` | Watches input audio level, emits generic `silence_start` / `silence_tick` / `silence_end` events and publishes the `silence.speaking` speech light for the overlay. |

Set `plugins = []` to disable every plugin: the toolkit still produces plain untagged text with no default tag, formatters, typing, cues or hooks. If you override `plugins`, include `dictation` if you want the default `prose` tag and `end-paragraph`, and include `helix` if you want text typed.

### Tags and output formats

Tags are opaque non-empty names. With the default plugins the `dictation` plugin sets the starting tag to `prose` at daemon startup, so it is visible before the first session; `voice-bridge tag <name>` changes it, including while idle. A tag chosen while idle is kept when the next session starts; a tag left over from a finished session is reset to `prose`. The bundled `markdown` plugin adds wrappers for `thought` and `comment`; other tags (including `prose`) are typed as plain text. A paragraph can mix tags. Empty segments produce no text.

| Tag | Formatted block | Inline segment | Paragraph-ending segment |
|---|---|---|---|
| prose | `body` | `body ` | `body⏎⏎` |
| thought | `*body*` (`*` escaped) | `*body* ` | `*body*⏎⏎` |
| comment | `<!-- body -->` (`--` → `- -`) | `<!-- body --> ` | `<!-- body -->⏎⏎` |

Example of one mixed paragraph:

```markdown
I had an idea. *maybe move the opening.* <!-- check this fact. --> I'll continue.
```

### Streaming output and typing

The STT worker streams append-only `committed` text and volatile `tentative` text. With `output_mode = "stream"` (default), only committed extensions are typed as text grows; tentative text is never typed. At a segment boundary the remaining final suffix is typed, the wrapper is closed and the separator is added. With `output_mode = "segment"`, text is typed only when each segment ends; formatters and transformers still run. With `output_mode = "draft"`, finalized text is held in a draft buffer instead of being typed until you accept it (see [Draft mode](#draft-mode)). The `helix` plugin types with `wtype` and does not send `Esc`, `Esc`, `i` first: leave Helix in insert mode at the caret where dictation should go. Queued text deltas are coalesced into one `wtype` call while preserving order around markers and boundaries. Each consumer plugin has its own serial worker, so capture and STT never wait for typing.

### Markers and the marker log

`command marker` asks the `markdown` plugin to allocate the next `[Mn]`, finish the current segment, and ask Helix to type `[Mn] `, then use `Esc`, `Ctrl-s`, `i` to save the jumplist position and return to insert mode. The previous segment's text and tag are logged to `markers_path` (default `$XDG_STATE_HOME/voice-bridge/markers.md`). Numbers persist from the highest number already in the file. Recording continues under the same tag. Empty segments log `(no utterance)`. The log format is `- [M<n>] YYYY-MM-DD HH:MM:SS [tag] — text`.

### Cue tones

The `cues` plugin generates WAV files in `cue_dir` and plays them with `player_cmd`. Default tones (Hz, duration ms): prose 660/90, comment 520/90, thought 440/120, marker 880/60, paragraph 740/100, error 220/220. The current tag's tone plays on session start for the default tags, tag changes play the new tag's tone when one is defined, `command marker` plays the marker tone, `command end-paragraph` plays the paragraph tone while recording, and errors play the error tone. Override tag cues per tag:

```toml
[plugin_config.cues]
tag_cues = { note = { freq = 600, duration_ms = 80 } }
```

Unknown keys or invalid cue values abort startup.

### Hooks

The `hooks` plugin runs one-shot subprocesses for events listed under `[hooks]`. Command strings are split shell-style (no shell execution) with `~` expansion, and run off the capture/STT threads. Any non-empty event name is accepted, including lifecycle events (`session_start`, `session_toggle`, `session_stop`, `segment_final`, `tag`, `command`, `error`) and generic plugin events such as `silence_start`, `silence_tick`, `silence_end`, or a plugin's own named events:

```toml
[hooks]
segment_final = ["~/bin/notify"]
command = ["~/bin/on-command --flag"]
silence_end = ["~/bin/after-silence"]
```

Each hook receives one JSON event object on stdin (see [docs/api.md](docs/api.md) for the fields and timeline shape) and must print a JSON list of actions on stdout, for example `[]` or `[{"op":"append","text":" [hooked]"}]`. Non-zero exit, invalid JSON/actions, a spawn error, or a run exceeding `hook_timeout_ms` is logged and ignored; the session continues. Actions from concurrent hooks can apply asynchronously and out of event order.

### Silence events

The default `silence` plugin watches core audio levels while recording and emits generic timeline/plugin/hook events:

- `silence_start` with `data = {}` when the level first stays below the threshold.
- `silence_tick` every `tick_ms` while silent, with cumulative `data = { silent_ms = ... }`.
- `silence_end` when audio rises above the threshold with `data = { silent_ms = ..., reason = "speech" }`, or when the session stops while silent with `reason = "session_stop"`.

Silence is only detected during a recording session, and a silence stretch continues across tag changes and boundaries. Configure the threshold (`0 < threshold <= 1`) and tick interval under `[plugin_config.silence]`:

```toml
[plugin_config.silence]
threshold = 0.05
tick_ms = 250
```

A plugin or hook can react to these events; the `pause` plugin is the bundled consumer. While recording, the plugin also publishes the `silence.speaking` display item: a `light` driven by its own adaptive speech detector (a tracked noise floor, a smoothed level envelope and hysteresis, independent of the silence-event `threshold`). It is lit green when speech rises above the noise floor ("talking", debounced and with hysteresis so brief spikes and silence do not flicker it), dim when quiet ("silent"), and removed when recording stops. Without the `silence` plugin loaded there are no silence events and no speech light.

## Optional plugins

### Spoken commands

The bundled `commands` plugin is an opt-in transformer that recognises deterministic spoken commands in committed STT text. It holds the guard word until the next word arrives, drops command tokens from typed output, and raises the matching command action. Add it to the plugin list, placing it before any other transformer that rewrites words:

```toml
plugins = ["commands", "dictation", "markdown", "helix", "hooks", "cues", "silence"]
```

Default vocabulary (case and surrounding punctuation ignored):

| Spoken tokens | Effect |
|---|---|
| `vex mark` / `vex marker` | runs the `marker` command; `markdown` allocates `[Mn]`, logs it and Helix types it |
| `vex blank` / `vex paragraph` / `vex para` | runs the `end-paragraph` command (blank line, back to prose) |
| `vex norm` / `vex text` / `vex prose` / `vex pros` | sets tag to `prose` |
| `vex note` / `vex comment` | sets tag to `comment` |
| `vex thought` / `vex think` | sets tag to `thought` |
| `vex scratch that` / `vex delete last word` / `vex delete word` | `draft.delete_word` (plus `delete last two/three words` count variants) |
| `vex delete last sentence` / `vex delete last two/three sentences` | `draft.delete_sentence` |
| `vex delete character` | `draft.delete_char` |
| `vex delete last paragraph` / `vex delete paragraph` | `draft.delete_paragraph` |
| `vex delete last segment` / `vex delete last utterance` | `draft.delete_segment` |
| `vex delete everything` / `vex clear draft` / `vex wipe draft` | `draft.delete_all` |
| `vex undo last` / `vex undo draft` | `draft.undo` |
| `vex send draft` / `vex send it` / `vex accept draft` | `draft.accept` |
| `vex discard draft` / `vex drop draft` | `draft.discard` |

The short one-syllable words are the defaults; longer alternatives remain aliases. The guard may appear anywhere; only `guard + phrase` is consumed. Ordinary sentences pass through unchanged. On a prefix mismatch the held tokens are released in order; segment end (`flush`) releases held tokens without triggering. Override the guard or phrase lists under `[commands]`:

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

Phrases are lists of alternatives; multi-word phrases are allowed (`paragraph = ["new paragraph"]`), and unspecified keys keep their defaults. One command phrase may not be a prefix of another; ambiguous phrases, an empty guard, empty phrase lists and unknown keys abort startup through `validate(config)`.

Spoken commands are recognised when their final word is committed by streaming STT, roughly 0.5-1 s after speech. The resulting action applies at the current capture sample rather than retroactively at the token timestamp, so a boundary can land after you have started the next words. Tokens committed after the command in the old segment are held and released into the next segment once it starts, so speech following `vex mark` or `vex blank` is typed after the marker or paragraph break. No pause is required; the cue tone is the confirmation. If a tag command names the tag already active, no boundary is created and following text is not held. Timeline tokens and hook payloads record the raw STT tokens (including command words), while typed text, segment text and the marker log use the transformed text.

### Pause

The bundled `pause` plugin is opt-in:

```toml
plugins = ["dictation", "markdown", "helix", "hooks", "cues", "silence", "pause"]

[plugin_config.pause]
pause_ms = 1500
action = "paragraph"  # paragraph | marker | tag | stop | none
tag = "prose"         # required when action = "tag"
emit_marker = false   # emit a generic `silence` event with { duration_ms } before acting
```

It consumes `silence_tick` events and once `pause_ms` of silence passes performs one configured action per silence stretch: `paragraph` runs `command end-paragraph`, `marker` runs `command marker`, `tag` sets the configured tag, `stop` toggles the session off, and `none` performs no action. With `emit_marker = true` it first records a generic `silence` event with `{ duration_ms }` (even for `none`). It requires at least one new STT token since the session started or since its previous action, so an empty session or noise-only pause does not add paragraphs; it never acts on `silence_end` or while idle. Actions apply asynchronously, so a pause boundary can land slightly after speech resumes.

## Floating overlay

The overlay is a separate, read-only client process, not part of the daemon. It opens a small always-on-top panel at the top center of the output (Wayland layer-shell, top anchor, no keyboard focus, pointer input passes through), polls the daemon over the socket every 80 ms, and shows `OFF` when the daemon is not running or unreachable. It renders one compact row and, when the `draft` item is selected, reserves an invisible transparent envelope for the draft card so expansion never resizes the surface; the envelope has an empty input region and still passes pointer input through. It uses software rendering (tiny-skia/fontdue) with embedded Inter SemiBold and Inter Regular (SIL Open Font License 1.1, `native/voice-bridge/assets/Inter-LICENSE.txt`), with no GTK stack. It does not need to be running for dictation to work.

```sh
native/target/release/voice-bridge serve --overlay   # launches overlay as a child and stops it with the daemon
native/target/release/voice-bridge overlay           # standalone panel
```

If the overlay cannot start, `serve --overlay` logs it and dictation keeps running.

The panel renders a fixed set of items chosen by `overlay_items` in order. Default: `["state", "tag", "silence.speaking"]`.

- `state`: a recording dot plus `REC` (recording), `IDLE`, or `OFF` (offline/unreachable).
- `tag`: the active tag (omitted when none is active).
- `draft`: the draft notepad card (finalized draft text, corrected in-progress text, and the tentative tail in three shades). It expands from under the pill when recording starts, even before text arrives, and collapses when the draft is cleared or the session goes idle empty. Only useful with `output_mode = "draft"`.
- `<plugin>.<item>`: a display item published by a plugin. The default `silence.speaking` is a light that is lit while you are talking and dim while silent; it is omitted outside recording. Missing or unpublished items are skipped.

Unknown item names are skipped and logged once at startup. There is no stylesheet, script module, click handling or free-form bar configuration in this pass.

```toml
overlay_items = ["state", "tag", "silence.speaking"]
```

For example, `overlay_items = ["state", "tag", "silence.speaking", "myplugin.status"]` adds a plugin item after the defaults. The available plugin display types are listed in [docs/api.md](docs/api.md#display-items).

### Draft mode

With `output_mode = "draft"`, tokens are processed live through the transformer/formatter pipeline (so spoken commands, tags and paragraph boundaries take effect as you speak), but formatted output is held in the toolkit's draft buffer instead of being typed into Helix. Add `"draft"` to `overlay_items` to show it; the panel keeps its compact pill and shows a separate wider draft box below it: finalized draft text, then the corrected committed text of the in-progress segment, then its tentative tail in a slightly dimmer shade. As the STT commits, the corrected committed text replaces the tentative tail and command words disappear from the preview; at segment end the final-pass text is used for the segment (for segments without transformer edits; final suffix corrections apply normally). The draft card unfurls from under the pill when recording starts, alongside the recording light and `REC`, and animates back into the pill when the draft is cleared or the session goes idle empty. The daemon logs `draft final pass: segment N streamed=... final=... changed=...` for each segment so the streamed vs final-pass text can be compared.

Draft commands work through `voice-bridge command <name>` (and are mapped to spoken phrases by the opt-in `commands` plugin):

- `draft.accept` — type the draft into the focused window immediately (through the normal output consumers, e.g. Helix) and clear it. Stopping a session with `session-toggle` does the same automatically.
- `draft.discard` — drop the draft (including the active in-progress segment text).
- `draft.delete_word`, `draft.delete_sentence`, `draft.delete_char`, `draft.delete_paragraph`, `draft.delete_segment`, `draft.delete_all` (optional `count=N`, default 1) — delete from the end of the visible draft, spanning the active in-progress segment and earlier finalized segments. `delete_all` (also the `clear draft` phrase) empties everything without stopping the session.
- `draft.undo` — restore the draft (finalized entries and active segment text) before the last edit.

Spoken phrases added by `commands` (in addition to `scratch that`, `delete last word`, `delete last sentence`, `delete character`, `send draft`, `discard draft`, `undo draft`): `delete last two / three words`, `delete last two / three sentences`, `delete last paragraph`, `delete last segment`, `delete everything` / `clear draft`. Count phrases pass `count=2` or `count=3` to the matching `draft.delete_*` command.

While recording, the draft is held and can be edited; `session-toggle` stop writes out whatever remains in the draft and clears it. Starting a session with an empty draft leaves nothing pending. Marker commands (`vex mark`, `command marker`) are held in the draft as `[Mn] ` at their position while `markdown` still allocates numbers and writes the marker log; in draft mode the `type_marker` action is not sent to Helix (no `[Mn] ` typing or jumplist step) and `helix` receives no marker insertion for it.

## CLI

```
voice-bridge [--config PATH] <command>

serve [--overlay]                 # run the daemon; --overlay also launches the overlay child
overlay                           # run the standalone status panel
session-toggle                    # start capture / stop, finish the last segment, go idle
tag <name>                        # set any non-empty tag (default tag is prose via dictation)
command <name> [key=value ...]    # run a plugin command; values are strings
status                            # print "<state> <tag>", e.g. "recording thought"
```

`--config PATH` (or `--config=PATH`) must come before the subcommand. `command <name>` accepts optional `key=value` arguments that become the command's `args` object. With the default plugins, `command end-paragraph` and `command marker` are the common binds; they are defined by plugins, so with `plugins = []` or without those plugins they have no handler. There are no `end-paragraph`, `marker`, `hook` or `install-hook` CLI aliases; unknown subcommands are rejected. The socket protocol is documented in [docs/protocol.md](docs/protocol.md).

## Configuration

`~/.config/voice-bridge/config.toml` (all keys optional; `~` expands to `$HOME`):

| Key | Default | Notes |
|---|---|---|
| `socket_path` | `$XDG_RUNTIME_DIR/voice-bridge.sock` (else `/tmp/voice-bridge-<uid>.sock`) | Unix socket for CLI, overlay and other clients. Created with mode `0600`. |
| `wtype_bin` | `wtype` | Used by the `helix` plugin. |
| `key_delay_ms` | `25` | Delay between `wtype` steps. |
| `player_cmd` | `["pw-play"]` | Command prefix for cue tones. |
| `cue_dir` | `$XDG_CACHE_HOME/voice-bridge/cues` | Generated WAV cache for cues. |
| `markers_path` | `$XDG_STATE_HOME/voice-bridge/markers.md` | Marker log written by `markdown`. |
| `capture_bin` | `pw-record` | Capture process. |
| `capture_target` | unset | PipeWire source; empty/unset uses the default source. |
| `stt_worker_bin` | `voice-bridge-stt-worker` resolved from `PATH`, executable dir, or `native/target/release/voice-bridge-stt-worker` | STT worker binary. |
| `model_path` | `$XDG_DATA_HOME/com.pais.handy/models/nemotron-speech-streaming-en-0.6b-Q8_0.gguf` | STT model GGUF. |
| `stt_stream_mode` | `cache_aware` | `cache_aware` or `buffered`. |
| `stt_att_right` | `6` | Lookahead frames for cache-aware (6 = 480 ms). |
| `stt_feed_ms` | `160` | Audio batching before feeding the worker. |
| `stt_backend` | `auto` | `auto`, `vulkan` or `cpu`. |
| `stt_perf_log` | `false` | Log `stream perf:` lines. |
| `stt_left_ms` / `stt_chunk_ms` / `stt_right_ms` | `5600` / `1040` / `1040` | Buffered-mode geometry. |
| `output_mode` | `"stream"` | `"stream"` emits committed text as segments grow; `"segment"` emits final text at segment end; `"draft"` holds final text in the draft buffer until accepted. |
| `overlay_items` | `["state", "tag", "silence.speaking"]` | Ordered overlay display items. |
| `plugin_dir` | `$XDG_CONFIG_HOME/voice-bridge/plugins` | User plugin override directory. |
| `plugins` | `["dictation", "markdown", "helix", "hooks", "cues", "silence"]` | Ordered plugin list; `plugins = []` disables all. |
| `hook_timeout_ms` | `2000` | Timeout for each hook command. |
| `hooks` | `{}` | Table of event name to list of command strings. |
| `commands` | `{}` | Optional `guard` and `phrases` overrides for the `commands` plugin. |
| `plugin_config` | `{}` | Per-plugin settings; sections for unloaded plugins are ignored. |

`live_typing` and `stream_output` were replaced by `output_mode`; a config that still sets either is rejected at startup with a migration error.

Per-plugin settings live under `[plugin_config.<plugin>]` and are validated by each loaded plugin. The bundled settings are `plugin_config.cues` (`tag_cues`), `plugin_config.silence` (`threshold`, `tick_ms`) and `plugin_config.pause` (`pause_ms`, `action`, `tag`, `emit_marker`). Unknown keys in a loaded plugin's section abort startup. `hooks` and `commands` are top-level tables for their plugins, not `plugin_config` sections.

## Troubleshooting and caveats

- **Daemon status.** `voice-bridge serve` logs to stderr; `voice-bridge status` prints the current state and tag over the socket. Check the configured `socket_path` and that `serve` is actually running.
- **Worker or model errors.** Look for `worker model ready: ...` on startup. Wrong model path or the wrong GGUF conversion produces a worker error and an error event/tone. `config.toml` (including `model_path`) is loaded once at `serve` startup; restart `serve` after changing it or after rebuilding. A healthy worker is reused across sessions and is restarted (reloading the model) only after a worker failure or stop timeout.
- **No text is typed.** Check that `helix` is in `plugins`, `wtype` is on `PATH` (or `wtype_bin`), Helix is focused in insert mode at the caret, and `output_mode` matches what you expect (`"draft"` holds text until `draft.accept`). A `wtype` failure calls `vb.fail`, which ends the session with a plugin error.
- **Streaming text is irreversible.** With `output_mode = "stream"`, only the append-only committed prefix is typed. If the final segment text revises that prefix, voice-bridge does not repair Helix: it keeps already typed text, logs the divergence, emits an `stt-final` error event and plays the error tone. Set `output_mode = "segment"` if your backend/preset revises final text; then the final text is typed once at segment end. Use `"draft"` to review or edit it before it is typed.
- **English-only and accuracy.** The cache-aware live engine is English-only and has slightly lower accuracy than Parakeet Unified. Its committed text is final in Helix; it is not replaced by a later Parakeet pass.
- **Focused window and caret.** All typing targets the focused window. Moving the caret mid-utterance moves subsequent text too. Do not press another dictation tool's hotkey during a session; both would record and type independently.
- **Boundary timing.** Tag changes and boundaries land on 80 ms capture frames, so audio ownership has up to that quantisation plus PipeWire latency. A sentence already in flight may cross a late key.
- **Failure isolation.** A Lua error, invalid return, invalid action or instruction-budget overrun disables only that plugin (or role VM) and drops its state/items; capture, STT and other plugins continue. A capture, worker or `vb.fail` failure stops the session, closes the open wrapper, keeps already typed text, logs an error, emits the error event and plays the error tone. Nothing is captured or typed while idle.
- **Overlay problems.** The overlay needs a Wayland compositor with layer-shell. It shows `OFF` when the daemon is down and reconnects on its next poll. If the panel does not open, run `voice-bridge overlay` directly to see the error; dictation still works without it. Unknown `overlay_items` names are skipped and logged.
- **Cues are silent.** Ensure `player_cmd` exists (default `pw-play`) and `cue_dir` is writable; generated WAVs are cached there.
- **Hooks or spoken commands not reacting.** Check `plugins` includes `hooks` / `commands`, the event name matches exactly, hook stdout is a JSON list, and the hook exits zero within `hook_timeout_ms`. Spoken commands need an exact guard+phrase phrase match and are applied only when the final word is committed. Misconfigured `commands` or plugin settings abort startup with a validation error.

## Releases

Pushing a tag `vX.Y.Z` whose version matches `[workspace.package] version` in `native/Cargo.toml` runs the release workflow and publishes a GitHub Release with:

- `voice-bridge-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz`: `bin/voice-bridge`, `bin/voice-bridge-stt-worker` (CPU worker), the bundled `plugins/*.lua`, README, docs, and both license files.
- `voice-bridge-stt-worker-vX.Y.Z-x86_64-unknown-linux-gnu-vulkan.tar.gz`: the Vulkan worker as `bin/voice-bridge-stt-worker`, plus README and license files; install it next to `voice-bridge` in place of the CPU worker, or point `stt_worker_bin` at it.
- `SHA256SUMS`.

```sh
sha256sum -c SHA256SUMS
tar xzf voice-bridge-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz
install -Dm755 voice-bridge-vX.Y.Z-x86_64-unknown-linux-gnu/bin/voice-bridge ~/.local/bin/voice-bridge
install -Dm755 voice-bridge-vX.Y.Z-x86_64-unknown-linux-gnu/bin/voice-bridge-stt-worker ~/.local/bin/voice-bridge-stt-worker
```

The release binaries are built on Ubuntu 24.04 x86_64 and require glibc 2.39 or newer, plus the runtime tools listed under Requirements (PipeWire, `wtype`, and Wayland). The bundled plugins are embedded in the binary; the tarball's `plugins/` directory is there if you want to copy them into `plugin_dir` to customise. Nix users can build the flake instead (`nix build .#voice-bridge`), which supports `x86_64-linux` and `aarch64-linux`.

To cut a release, bump `[workspace.package] version` in `native/Cargo.toml`, refresh `native/Cargo.lock`, commit both, then tag and push:

```sh
cargo metadata --manifest-path native/Cargo.toml --format-version 1 >/dev/null
git add native/Cargo.toml native/Cargo.lock
git commit -m "release: vX.Y.Z"
git tag -a vX.Y.Z -m "voice-bridge vX.Y.Z"
git push
git push origin vX.Y.Z
```

The release `verify` job fails if the tag, workspace version, and `native/Cargo.lock` disagree.

CI (`.github/workflows/ci.yml`) runs formatting, clippy, workspace tests, and `nix flake check --no-build` on pull requests and `main`. `just ci` runs the same Rust checks locally; `.venv/bin/pytest tests/integration -m integration` is local-only and not run in CI. `just release-check vX.Y.Z` verifies a tag against the workspace version before you push it.

## Development and docs

```sh
cargo test --manifest-path native/Cargo.toml            # Rust unit and plugin tests
cargo build --release -p voice-bridge --manifest-path native/Cargo.toml
.venv/bin/pytest tests/integration -m integration       # real-Helix PTY test; skips without hx
```

Set `VOICE_BRIDGE_BIN` to test another build for the integration test. Install the test-only Python dependencies separately (`python3 -m venv .venv && .venv/bin/pip install pytest pexpect`) since there is no Python project file. `just test`, `just test-integration`, `just check`, `just ci` and `just release-check` wrap the common commands.

- [docs/architecture.md](docs/architecture.md): layers, crate map, data flow and extension surfaces.
- [docs/api.md](docs/api.md): Lua plugin API v2, actions, events, commands, display items, jobs and failure semantics.
- [docs/protocol.md](docs/protocol.md): Unix socket protocol v2 (control, queries, subscriptions, limits).
- [docs/superpowers/specs/2026-12-31-toolkit-architecture-design.md](docs/superpowers/specs/2026-12-31-toolkit-architecture-design.md) and [docs/superpowers/plans/2026-12-31-toolkit-architecture.md](docs/superpowers/plans/2026-12-31-toolkit-architecture.md): architecture design and implementation plan.

The native worker lives in `native/stt-worker/`. Its protocol is newline-delimited JSON: commands `begin`, `audio` (base64 f32le), `end`, `cancel`, `shutdown`; events `ready`, `update(committed, tentative)`, `final`, `error`.

## License

Licensed under MIT OR Apache-2.0, at your option. See `LICENSE-MIT` and `LICENSE-APACHE`.
