# voice-bridge

A local streaming voice layer for tagged dictation into Helix. During a voice-bridge session the daemon captures the microphone, runs **Nemotron Speech Streaming English 0.6B** through transcribe.cpp, types committed text as you speak, and inserts **prose**, **thought**, **comment** and numbered markers. Nemotron is cache-aware, so every chunk processes only new audio instead of re-encoding a long left window. Parakeet Unified remains available as a buffered mode. Handy stays installed for ordinary dictation outside a session.

No cloud service, no LLM, no spoken command mode.

## How it works

- **Continuous capture.** A session starts `pw-record` (16 kHz mono f32le) and a worker process that keeps the model loaded. Tag changes, paragraph ends and markers do not stop the microphone or reload the model.
- **Segments and barriers.** A tag change, `end-paragraph`, marker or session stop records a barrier at the current capture sample. Audio before it belongs to the old tag; audio after it belongs to the next segment. Capture continues while the old segment is finalised, so there is no gap.
- **Live typing.** The worker streams append-only `committed` text and volatile `tentative` text. With `live_typing = true` (default), the daemon types only committed extensions; tentative text is never typed. At the barrier it types the remaining final suffix, closes the wrapper and adds the separator. With `live_typing = false`, text is typed only as each segment ends.
- **Typing in insert mode.** The daemon types text and markers directly via `wtype` and does not send `Esc`, `Esc`, `i` first. Leave Helix in insert mode at the caret where dictation should go. Markers type `[Mn] `, then use `Esc`, `Ctrl-s`, `i` to save the jumplist position and return to insert mode.
- **Typing worker.** wtype calls run on a separate queue, so capture and STT callbacks never wait for text to be typed. Queued plain-text deltas are coalesced into one wtype call while preserving order around markers and segment boundaries.
- **Markers** are segment boundaries. The text spoken before the marker is finished and typed first, then `[M<n>] ` is typed and the spot is saved to Helix's jumplist; the marker is logged with that segment's text and tag. Recording continues under the same tag.
- **Handy is not involved in a session.** There is no transcription hook, no stop/restart timer and no empty-transcript fallback. If you previously installed `voice-bridge install-hook`, remove the file `~/.local/share/com.pais.handy/hooks/transcription` so idle Handy dictation stays untouched.
- **Tags** are sticky. Default `prose`; use `comment` or `thought` for later speech. A paragraph can mix tags.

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
- The Nix dev shell (or direnv) for Python, Rust/Cargo, CMake, libclang and Vulkan headers, plus `uv`.
- The **transcribe.cpp** Nemotron Speech Streaming English 0.6B GGUF, normally at `~/.local/share/com.pais.handy/models/nemotron-speech-streaming-en-0.6b-Q8_0.gguf`. Select it once in Handy's Models tab, or download `nemotron-speech-streaming-en-0.6b-Q8_0.gguf` (730 MB) from `handy-computer/nemotron-speech-streaming-en-0.6b-gguf`. Do **not** use NVIDIA's `nemotron-speech-streaming-en-0.6b.q8_0.gguf` (700 MB): that is a NeMo-Speech.cpp conversion with a different architecture and transcribe.cpp will report `unsupported architecture`. The Parakeet Unified English 0.6B GGUF is still supported for buffered mode.
- No Helix config changes.

## Setup

```sh
uv sync
cargo build --release --manifest-path native/stt-worker/Cargo.toml
# optional Vulkan backend instead of CPU:
# cargo build --release --manifest-path native/stt-worker/Cargo.toml --features vulkan
```

Point `stt_worker_bin` at `native/stt-worker/target/release/voice-bridge-stt-worker` (or install it on `PATH`). Add to `~/.config/voice-bridge/config.toml`:

```toml
stt_worker_bin = "/home/archie/empty/native/stt-worker/target/release/voice-bridge-stt-worker"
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

Parakeet Unified uses the buffered stream instead. Its geometry is a throughput trade-off: a small chunk re-encodes the 5.6 s left window many times per second. The default is Handy's safe 1040/1040 ms geometry; 560/560 is the mild step-up if the GPU has headroom:

```toml
stt_stream_mode = "buffered"
model_path = "~/.local/share/com.pais.handy/models/parakeet-unified-en-0.6b-Q8_0.gguf"
stt_left_ms = 5600
stt_chunk_ms = 1040
stt_right_ms = 1040
```

Then:

```sh
uv run voice-bridge serve   # creates $XDG_RUNTIME_DIR/voice-bridge.sock; preloads the worker
```

Niri binds (adjust the checkout path; `serve` must be running):

```kdl
binds {
    Mod+Alt+1 { spawn "/home/archie/empty/.venv/bin/voice-bridge" "tag" "prose"; }
    Mod+Alt+2 { spawn "/home/archie/empty/.venv/bin/voice-bridge" "tag" "comment"; }
    Mod+Alt+3 { spawn "/home/archie/empty/.venv/bin/voice-bridge" "tag" "thought"; }
    Mod+Alt+V { spawn "/home/archie/empty/.venv/bin/voice-bridge" "session-toggle"; }
    Mod+Alt+Return { spawn "/home/archie/empty/.venv/bin/voice-bridge" "end-paragraph"; }
    Mod+Alt+M { spawn "/home/archie/empty/.venv/bin/voice-bridge" "marker"; }
}
```

Cue tones (Hz): prose 660, comment 520, thought 440, marker 880, error 220. The current tag's tone also plays when a session starts.

## Floating overlay

The overlay opens a small, read-only panel in the bottom-right corner. It shows the session state and active tag, a live microphone-level meter, and the keybinds configured for display. The panel uses the Wayland layer shell, never takes keyboard focus, and passes pointer input through to the window below. It polls the daemon over the existing socket and shows `OFFLINE` when the daemon is not running.

The overlay needs GTK4 and gtk4-layer-shell. The Nix dev shell supplies their build and runtime inputs; install the Python bindings once inside it:

```sh
uv sync --extra overlay
uv run voice-bridge serve --overlay
```

`serve --overlay` launches the overlay as a child process with the same config and stops it when the daemon exits. If the overlay cannot start, dictation keeps running. You can still run `uv run voice-bridge overlay` separately. From Niri, start both with direnv so the GI typelibs are in the environment:

```kdl
spawn-at-startup "sh" "-c" "cd /home/archie/empty && direnv exec . .venv/bin/voice-bridge serve --overlay"
```

The overlay reads its keybinds from the Niri config (`$NIRI_CONFIG`, else `$XDG_CONFIG_HOME/niri/config.kdl`, following top-level `include` files). It picks out `spawn` / `spawn-sh` binds that run `voice-bridge` with `session-toggle`, `tag`, `end-paragraph` or `marker`, and labels them `talk`, the tag name, `paragraph` and `marker`. If no matching binds are found, it falls back to the six binds above.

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
voice-bridge tag {prose,comment,thought}
voice-bridge marker
voice-bridge status                # "<state> <tag>", e.g. "recording thought"
```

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
| `stt_worker_bin` | `native/stt-worker/target/release/voice-bridge-stt-worker` if built in this checkout, else `voice-bridge-stt-worker` on `PATH` |
| `model_path` | `$XDG_DATA_HOME/com.pais.handy/models/nemotron-speech-streaming-en-0.6b-Q8_0.gguf` |
| `stt_stream_mode` | `cache_aware` (`buffered` for Parakeet Unified) |
| `stt_att_right` | `6` (480 ms lookahead for cache-aware) |
| `stt_feed_ms` | `160` |
| `stt_backend` | `auto` (`vulkan` or `cpu` to force) |
| `stt_perf_log` | `false` |
| `stt_left_ms` / `stt_chunk_ms` / `stt_right_ms` | `5600` / `1040` / `1040` (buffered mode) |
| `live_typing` | `true` |
| `plugin_dir` | `$XDG_CONFIG_HOME/voice-bridge/plugins` |
| `plugins` | `[]` (ordered list of plugin names) |
| `editor` | `helix` |
| `hook_timeout_ms` | `2000` |
| `hooks` | `{}` (table of event name to command list) |
| `niri_config_path` | `$NIRI_CONFIG`, else `$XDG_CONFIG_HOME/niri/config.kdl` |
| `overlay_binds` | unset: read matching binds from Niri; explicit `{ keys, label }` tables override |

## Plugins and hooks

Plugins are in-process Python, loaded in the order listed by `plugins`. Each entry is resolved as `<plugin_dir>/<name>.py` if that file exists, otherwise as an importable module name; its `register(registry)` function is called with a `PluginRegistry` that has `registry.text(plugin)` and `registry.editor(name, plugin)`. A plugin that fails to import or register is logged and skipped. Built-in `helix` is registered as an editor plugin; `editor` selects the active one and an unknown name is an error at startup.

Text plugins implement the `TextPlugin` protocol: `feed(token) -> TextResult` and `flush() -> TextResult`, called on each word token and at segment final. `TextResult`, `Token`, `Action` and `SttToken` come from `voice_bridge.plugin_api`. `Token` has `text`, `segment`, `tag`, optional `t0_sample`/`t1_sample`; `Action` has `kind`, `text`, `count`, `command`, `args`. Return tokens with new `TextResult(tokens, actions)` to rewrite, split, drop, hold and later release, or add tokens. Plugin instances are process-lifetime: text and editor plugins are created once and keep their state across sessions. If a plugin raises, it is logged, disabled until the daemon restarts, and tokens pass through unchanged to later plugins. `live_typing = false` changes only when tokens are emitted: text plugins still run at segment final.

Example plugin in `~/.config/voice-bridge/plugins/upper.py` (with `plugins = ["upper"]`):

```python
from voice_bridge.plugin_api import Action, TextResult, Token


class Upper:
    def feed(self, token: Token) -> TextResult:
        rewritten = Token(
            token.text.upper(),
            token.segment,
            token.tag,
            token.t0_sample,
            token.t1_sample,
        )
        return TextResult(tokens=[rewritten])

    def flush(self) -> TextResult:
        return TextResult()


def register(registry) -> None:
    registry.text(Upper())
```

Editor plugins implement the `EditorPlugin` protocol: `insert(text, *, prepare)`, `delete(count)`, `marker(number)` and `command(name, args) -> bool`. The editor plugin owns output mechanics. The built-in `helix` plugin does `wtype` typing with Return for newlines, Backspace deletion, marker insertion (returns to normal, saves the spot to Helix's jumplist, re-enters insert), and the custom `jumplist` editor command.

Both text plugins and hooks return actions in the same vocabulary: `append` (while recording, format through the open segment's tag formatter and type; while idle, insert the raw unformatted text), `remove` (delete trailing typed output of the open segment), `replace` (remove then append), `trigger` (run a session command: `tag` with `args.name`; an unknown tag name is logged and ignored, `marker`, `end-paragraph`, `session-toggle`) and `command` (call the active editor plugin's `command`). Plugin actions apply in order with pending typing. In v1, editing is limited to trailing output of the open segment: closed segments, segment separators, closed tag wrappers and markers are edit barriers. Remove/replace that would cross them, or that is out of range or has no open segment, is logged and ignored; idle `append` is the exception and types immediately.

Hooks are one-shot subprocesses configured under `[hooks]`, with commands parsed by shell-style splitting and always run off the capture/STT threads. Events are `session_start`, `session_stop`, `segment_final`, `tag`, `marker`, `end_paragraph` and `session_toggle`; unknown event names are rejected when loading config. For example:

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

`data` carries `{"tag": ...}` for `session_start`/`session_stop`, `{"segment", "tag", "text", "marker", "next_tag"}` for `segment_final`, `{"name": ...}` for `tag`, `{"number": ...}` for `marker`, `{}` for `end_paragraph`, and `{"action": "start"|"stop"}` for `session_toggle`. The timeline lists events and tokens recorded so far, including the triggering event. A hook writes a JSON list of actions to stdout:

- `{"op": "append", "text": "..."}`
- `{"op": "remove", "count": 2}`
- `{"op": "replace", "count": 1, "text": "..."}`
- `{"op": "trigger", "command": "tag", "args": {"name": "thought"}}` (also `marker`, `end-paragraph`, `session-toggle`)
- `{"op": "command", "name": "jumplist", "args": {}}`

For example:

```json
[{"op": "append", "text": " [hooked]"}, {"op": "trigger", "command": "tag", "args": {"name": "comment"}}]
```

Each hook command runs in its own background thread. Hook actions are applied asynchronously when that thread finishes, so actions from concurrent hooks can apply out of event order, and triggers and edits run against the state and capture position at handling time rather than the event's `at_sample`. Non-zero exit, invalid JSON, or a run exceeding `hook_timeout_ms` is logged and ignored; the session continues. Stdout must be a JSON list, so print `[]` when there are no actions.

Audio plugins (denoise, VAD) are deferred to v2.

## Operating rules and caveats

- Start sessions with the voice-bridge talk key. Do not also press Handy's own hotkey during a session; both would record and type independently.
- The cache-aware live engine is English-only and has slightly lower accuracy than Parakeet Unified. Its text is the final text in Helix; it is not silently replaced by a later Parakeet pass.
- All typing targets the focused window. Keep Helix focused and leave the caret where text should go. Streaming typing follows the caret continuously, so moving it mid-utterance moves subsequent text too.
- Live typing is irreversible. Only the append-only committed prefix is typed. If the final segment text revises that prefix, the daemon does not repair Helix: it closes the tag wrapper, plays the error tone and logs the divergence. Keep `live_typing` off until you have checked this with your preset/backend.
- A tag key affects audio captured after the key. Boundaries fall on 80 ms capture frames, so ownership has at most that quantisation plus PipeWire latency.
- If the worker or capture process fails, the session stops, the open wrapper is closed and an error tone plays. Text already typed is kept; uncommitted speech in the failed segment is lost. The next session starts a fresh worker process (reloading the model), so fixing the model path or rebuilding does not require restarting `serve`.
- If you installed the old Handy transcription hook, remove it. `hook` and `install-hook` no longer exist.

## Manual smoke checklist

- `uv run voice-bridge serve` starts, preloads the worker, logs `stt worker ready`, and removes the socket on Ctrl-C. With `--overlay`, the panel opens with it and closes on exit.
- Session: talk key starts capture, speak and watch committed text appear when `live_typing = true`, then talk key ends the paragraph and goes idle.
- Mixed paragraph: prose → thought key → speak → `prose` key → speak → `end-paragraph` produces `prose *thought* prose` on one line with a blank line after, without stopping capture.
- Marker: while recording, `Mod+Alt+M` finishes prior text, types `[M1] `, saves the spot in Helix's jumplist (`Space j`), logs the segment text and continues under the same tag; while idle it writes `[M1] ` immediately.
- Cues for prose/comment/thought/marker/error are distinct. A worker/capture failure shows the error tone and returns to idle.
- Overlay: starts offline without the daemon, reconnects when it appears, follows recording/idle and tag changes, shows a moving input meter only while recording, and leaves keyboard focus and clicks with Helix.

## Development

```sh
uv run pytest                # unit tests; integration tests skip without hx on PATH
uv run pytest -m integration # real-Helix PTY fixtures for typography and markers
```

The native worker lives in `native/stt-worker/`. Its protocol is newline-delimited JSON: commands `begin`, `audio` (base64 f32le), `end`, `cancel`, `shutdown`; events `ready`, `update(committed, tentative)`, `final`, `error`.
