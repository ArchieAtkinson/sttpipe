# sttpipe

Disclosure: Code written by AI

Local streaming dictation for Wayland. sttpipe is a Rust daemon with a separate speech-to-text worker and Lua plugins. During a session it records the microphone, transcribes speech with Nemotron Speech Streaming English 0.6B via transcribe.cpp, and types committed text into the focused window (usually Helix in insert mode). Bundled plugins add markdown formatting, numbered markers with a log, cue tones, hooks, silence events, and optional spoken commands and pause detection.

Everything runs locally. There is no cloud service or LLM, and spoken commands are opt-in.

## Requirements

- Linux on Wayland with Niri (the overlay uses `wlr-layer-shell`), Helix in a terminal, PipeWire (`pw-record`, `pw-play`), and `wtype`.
- Rust/Cargo to build. The Nix dev shell (`nix develop` or direnv) provides CMake, libclang, Zig and Vulkan headers for optional worker backends; manual builds need the same inputs.
- The transcribe.cpp Nemotron model, normally at `~/.local/share/com.pais.handy/models/nemotron-speech-streaming-en-0.6b-Q8_0.gguf`. Download it from `handy-computer/nemotron-speech-streaming-en-0.6b-gguf` (730 MB). Do not use NVIDIA's `nemotron-speech-streaming-en-0.6b.q8_0.gguf` (700 MB); it is a NeMo-Speech.cpp conversion and transcribe.cpp rejects it with `unsupported architecture`. Parakeet Unified English 0.6B also works in buffered mode.
- No Helix config changes.

## Build and setup

```sh
cargo build --release -p sttpipe --manifest-path native/Cargo.toml
cargo build --release -p sttpipe-worker --manifest-path native/Cargo.toml
# optional Vulkan backend:
# cargo build --release -p sttpipe-worker --manifest-path native/Cargo.toml --features vulkan
```

Dev binaries land in `native/target/release/`; `just build`, `just worker` and `just worker-vulkan` wrap these commands. `nix build` provides `packages.<system>.sttpipe` (both binaries) and `packages.<system>.sttpipe-worker`. `just build-static-musl` produces the fully static x86_64 musl release binaries in `native/target/x86_64-unknown-linux-musl/release/`.

`sttpipe` finds the worker on `PATH`, beside its own executable, or at `native/target/release/sttpipe-worker`. Set `stt_worker_bin` to override. A minimal `~/.config/sttpipe/config.toml`:

```toml
# stt_worker_bin = "/path/to/sttpipe-worker"
# output_mode = "stream"  # "segment" types at segment end; "draft" holds text in the overlay
# capture_target = "alsa_input.usb-your-mic"
```

The default model is Nemotron's cache-aware stream: `stt_stream_mode = "cache_aware"`, `stt_att_right = 6` (480 ms lookahead), `stt_feed_ms = 160`, `stt_backend = "auto"`. The worker logs `worker model ready: ... (backend=..., arch=...)`; set `stt_perf_log = true` to log `stream perf:` lines while tuning.

For Parakeet Unified, set `stt_stream_mode = "buffered"` and `model_path = "~/.local/share/com.pais.handy/models/parakeet-unified-en-0.6b-Q8_0.gguf"`. The defaults are `stt_left_ms = 5600`, `stt_chunk_ms = 1040`, `stt_right_ms = 1040` (560/560 is faster with GPU headroom).

For a Nix/Home Manager setup with systemd user services, see [docs/installation.md](docs/installation.md).

## Quick start

```sh
native/target/release/sttpipe serve   # binds $XDG_RUNTIME_DIR/sttpipe.sock; preloads the worker
```

Add Niri binds (adjust the binary path; `serve` must be running). `session-toggle` and `tag` are built-in commands; `command end-paragraph` and `command marker` are supplied by the default `dictation` and `markdown` plugins:

```kdl
binds {
    Mod+Alt+1 { spawn "/path/to/sttpipe" "tag" "prose"; }
    Mod+Alt+2 { spawn "/path/to/sttpipe" "tag" "comment"; }
    Mod+Alt+3 { spawn "/path/to/sttpipe" "tag" "thought"; }
    Mod+Alt+V { spawn "/path/to/sttpipe" "session-toggle"; }
    Mod+Alt+Return { spawn "/path/to/sttpipe" "command" "end-paragraph"; }
    Mod+Alt+M { spawn "/path/to/sttpipe" "command" "marker"; }
}
```

Press the talk key to start capture, speak, and press it again to stop. While recording, tag changes, `end-paragraph`, `marker` and stop apply at the current capture sample, so audio before a boundary stays in the old segment and audio after it goes to the next one. Capture continues across boundaries.

To include the floating overlay:

```kdl
spawn-at-startup "sh" "-c" "cd /path/to/checkout && native/target/release/sttpipe serve --overlay"
```

## Default plugins

By default `plugins = ["dictation", "markdown", "helix", "hooks", "cues", "silence"]`, loaded in order. Each name resolves to `<plugin_dir>/<name>.lua` if present, otherwise to the bundled copy embedded in the binary. See [docs/api.md](docs/api.md#bundled-plugins) for the plugin contract and [docs/api.md](docs/api.md#plugin-settings) for settings and defaults.

Set `plugins = []` to disable all plugins. The daemon then produces plain untagged text with no default tag, formatters, typing, cues or hooks. If you override `plugins`, include `dictation` for the `prose` default tag and `end-paragraph`, and `helix` to type text.

### Tags and output formats

Tags are opaque non-empty names. The `dictation` plugin sets the starting tag to `prose` at daemon startup, and `sttpipe tag <name>` changes it, including while idle. A tag chosen while idle is kept when the next session starts; a tag left over from a finished session resets to `prose`. The `markdown` plugin wraps `thought` and `comment`; other tags, including `prose`, are plain text. A paragraph can mix tags, and empty segments produce no text.

| Tag | Formatted block | Inline segment | Paragraph-ending segment |
|---|---|---|---|
| prose | `body` | `body ` | `body⏎⏎` |
| thought | `*body*` (`*` escaped) | `*body* ` | `*body*⏎⏎` |
| comment | `<!-- body -->` (`--` → `- -`) | `<!-- body --> ` | `<!-- body -->⏎⏎` |

Example:

```markdown
I had an idea. *maybe move the opening.* <!-- check this fact. --> I'll continue.
```

### Streaming output and typing

The worker streams append-only `committed` text and volatile `tentative` text. With `output_mode = "stream"` (default), only committed extensions are typed; tentative text is never typed. At a segment boundary the final suffix is typed, the wrapper closed and the separator added. With `"segment"`, text is typed once at segment end. With `"draft"`, finalized text is held until accepted (see [Draft mode](#draft-mode)). The `helix` plugin types with `wtype` and does not send `Esc`, `Esc`, `i` first, so leave Helix in insert mode at the caret. Queued deltas are coalesced into one `wtype` call while preserving order around markers and boundaries. Each consumer plugin has its own worker, so capture and STT never wait for typing.

### Markers and the marker log

`command marker` asks `markdown` to allocate the next `[Mn]`, finish the current segment, type `[Mn] ` in Helix, then use `Esc`, `Ctrl-s`, `i` to save the jumplist position and return to insert mode. The previous segment's text and tag are logged to `markers_path` (default `$XDG_STATE_HOME/sttpipe/markers.md`). Numbers continue from the highest number in the file. Recording continues under the same tag. Empty segments log `(no utterance)`. Format: `- [M<n>] YYYY-MM-DD HH:MM:SS [tag] — text`.

### Cue tones

The `cues` plugin plays generated tones for tags, markers, paragraph breaks, errors and rejected commands. Default tones and trigger rules are in [docs/api.md](docs/api.md#plugin-settings). Define a tone with `[plugin_config.cues.tones] note = { freq = 600, duration_ms = 80 }`, then map it under `tag_cues`, `command_cues` or `event_cues`; for example `[plugin_config.cues.tag_cues] note = "note"`. Trigger maps merge with the defaults; unknown keys, unknown tone names or invalid values abort startup. By default `event_cues` maps both `error` and `command_error` to the error tone, so a rejected CLI or key-bound command makes a noise. `sttpipe command cue name=<tone>` plays any defined tone explicitly (for example `sttpipe output-mode draft || sttpipe command cue name=error`).

### Hooks

The `hooks` plugin runs one-shot subprocesses for events listed under `[hooks]`. See [docs/api.md](docs/api.md#hooks) for event JSON, action format and failure handling. Any non-empty event name works, including lifecycle and generic plugin events:

```toml
[hooks]
segment_final = ["~/bin/notify"]
command = ["~/bin/on-command --flag"]
silence_end = ["~/bin/after-silence"]
```

### Silence events

The `silence` plugin emits `silence_start`, `silence_tick` and `silence_end` while recording and publishes the `silence.speaking` display light. See [docs/api.md](docs/api.md#silence) for payloads. The opt-in `pause` plugin consumes these events. `plugin_config.silence.timeout_ms` (default 1000) and `tick_ms` (default 250) control the timeout and tick interval.

## Optional plugins

### Spoken commands

The `commands` plugin is an opt-in transformer that recognises fixed spoken commands in committed STT text. It holds the guard word until the next word arrives, drops command tokens from typed output, and raises the matching action. Add it before other transformers:

```toml
plugins = ["commands", "dictation", "markdown", "helix", "hooks", "cues", "silence"]
```

Spoken phrases use the guard `vex` (case and surrounding punctuation ignored). The full default vocabulary is in `plugins/commands.lua`; common examples are `vex mark`, `vex blank`, `vex prose`, `vex comment`, `vex thought`, `vex scratch that`, `vex delete last sentence`, `vex delete paragraph`, `vex delete everything`, `vex send draft` and `vex discard draft`.

The short one-syllable words are defaults; longer alternatives are aliases. The guard may appear anywhere; only `guard + phrase` is consumed. On a prefix mismatch the held tokens are released in order; segment end releases held tokens without triggering. Override `guard` and `phrases` under `[commands]`; phrases are lists of alternatives, unspecified keys keep their defaults, and ambiguous or empty lists and unknown keys abort startup.

Commands match when their final word is committed by streaming STT, roughly 0.5–1 s after speech. The action applies at the current capture sample, so a boundary can land after you have started the next words. Tokens committed after the command in the old segment are held and released into the next segment, so speech after `vex mark` or `vex blank` is typed after the marker or break. If a tag command names the active tag, no boundary is created and following text is not held. Timeline tokens and hook payloads record raw STT tokens; typed text, segment text and the marker log use transformed text.

### Pause

Add `"pause"` to `plugins` after `silence`, and configure it under `[plugin_config.pause]`: `pause_ms` (default 1500), `action` (`paragraph`, `marker`, `tag`, `stop` or `none`; default `paragraph`), `tag` (required for `action = "tag"`), and `emit_marker` (default false, emits a generic `silence` event with `{ duration_ms }` before acting).

It consumes `silence_tick` events and performs one action per silence stretch once `pause_ms` passes: `paragraph` runs `command end-paragraph`, `marker` runs `command marker`, `tag` sets the tag, `stop` toggles the session off, and `none` does nothing. It requires at least one new STT token since the session started or its previous action, so an empty or noise-only pause does not add paragraphs, and it never acts on `silence_end` or while idle. Actions apply asynchronously, so a boundary can land slightly after speech resumes.

## Floating overlay

The overlay is a separate read-only client, not part of the daemon. It opens a small always-on-top panel at the top center of the output (layer-shell, no keyboard focus, pointer input passes through), polls the daemon every 80 ms, and shows `OFF` when the daemon is down or unreachable. It uses tiny-skia/fontdue with embedded Inter fonts, with no GTK stack. Dictation works without it.

```sh
native/target/release/sttpipe serve --overlay   # launches overlay as a child and stops it with the daemon
native/target/release/sttpipe overlay           # standalone panel
```

If the overlay cannot start, `serve --overlay` logs it and dictation keeps running.

The panel renders the items in `overlay_items`, in order. Default: `["state", "tag", "silence.speaking"]`.

- `state`: a recording dot plus `REC`, `IDLE`, or `OFF` (offline/unreachable).
- `tag`: the active tag, omitted when none is active.
- `draft`: the draft notepad card (finalized text, corrected in-progress text, tentative tail in three shades). It expands when recording starts and collapses when the draft is cleared or the session goes idle empty. Shown automatically when `output_mode = "draft"`; listing it in `overlay_items` is redundant but still accepted.
- `<plugin>.<item>`: a plugin display item. The default `silence.speaking` light is lit after committed tokens arrive and dim when tokens time out; it is omitted outside recording. Missing items are skipped.

Unknown item names are skipped and logged once at startup. There is no stylesheet, script module, click handling or free-form bar configuration. Plugin display types are in [docs/api.md](docs/api.md#display-items).

### Draft mode

With `output_mode = "draft"`, tokens still pass through transformers, tags and boundaries while you speak, but formatted output is held in a draft buffer until accepted. The draft card is enabled automatically in this mode: the panel keeps its pill and shows a wider draft box below with finalized text, corrected committed text and the tentative tail. At segment end the final-pass text is used; the daemon logs `draft final pass: segment N streamed=... final=... changed=...`.

Draft mode can be switched on and off on a running daemon with `sttpipe output-mode draft` and `sttpipe output-mode stream` (see [CLI](#cli)). The toggle is refused while a session is recording; the overlay card follows the daemon status, so it appears and disappears with the mode even when `draft` is not listed in `overlay_items`.

Draft commands work through `sttpipe command <name>`:

- `draft.accept` types the draft through normal output consumers and clears it; stopping with `session-toggle` does the same.
- `draft.discard` drops the draft, including active in-progress segment text.
- `draft.delete_word`, `draft.delete_sentence`, `draft.delete_char`, `draft.delete_paragraph`, `draft.delete_segment` and `draft.delete_all` (optional `count=N`, default 1) delete from the end of the visible draft. `delete_all` empties everything without stopping the session.
- `draft.undo` restores the draft before the last edit.

Stopping while recording writes out what remains in the draft and clears it. Marker commands (`vex mark`, `command marker`) are held in the draft as `[Mn] ` while `markdown` allocates numbers and writes the marker log; in draft mode no `type_marker` action or jumplist step is sent to Helix.

## CLI

```
sttpipe [--config PATH] <command>

serve [--overlay]                 # run the daemon; --overlay also launches the overlay child
overlay                           # run the standalone status panel
session-toggle                    # start capture / stop, finish the last segment, go idle
tag <name>                        # set any non-empty tag (default tag is prose via dictation)
output-mode <mode>                # switch output mode live: stream, segment or draft
command <name> [key=value ...]    # run a plugin command; values are strings
status                            # print "<state> <tag>", e.g. "recording thought"
```

`--config PATH` (or `--config=PATH`) must come before the subcommand. `command <name>` accepts optional `key=value` arguments that become the command's `args` object. With the default plugins, `command end-paragraph` and `command marker` are the common binds. There are no CLI aliases for those commands, and unknown subcommands are rejected. The socket protocol is in [docs/protocol.md](docs/protocol.md).

`output-mode <mode>` (or `command output_mode mode=<mode>`) switches `output_mode` on the running daemon without a restart. It is refused while a session is recording, so the mode never changes under a segment mid-flight; stop first. The change is process-scoped and is not written back to `config.toml`, so it resets to the configured value on the next `serve`. A rejected command emits a `command_error` event, which the default `cues` config maps to the error tone.

## Configuration

`~/.config/sttpipe/config.toml` (all keys optional; `~` expands to `$HOME`):

| Key | Default | Notes |
|---|---|---|
| `socket_path` | `$XDG_RUNTIME_DIR/sttpipe.sock` (else `/tmp/sttpipe-<uid>.sock`) | Unix socket for CLI, overlay and other clients. Mode `0600`. |
| `wtype_bin` | `wtype` | Used by `helix`. |
| `key_delay_ms` | `25` | Delay between `wtype` steps. |
| `player_cmd` | `["pw-play"]` | Command prefix for cue tones. |
| `cue_dir` | `$XDG_CACHE_HOME/sttpipe/cues` | Generated WAV cache for cues. |
| `markers_path` | `$XDG_STATE_HOME/sttpipe/markers.md` | Marker log written by `markdown`. |
| `capture_bin` | `pw-record` | Capture process. |
| `capture_target` | unset | PipeWire source; empty/unset uses the default source. |
| `stt_worker_bin` | `sttpipe-worker` from `PATH`, executable dir, or `native/target/release/sttpipe-worker` | STT worker binary. |
| `model_path` | `$XDG_DATA_HOME/com.pais.handy/models/nemotron-speech-streaming-en-0.6b-Q8_0.gguf` | STT model GGUF. |
| `stt_stream_mode` | `cache_aware` | `cache_aware` or `buffered`. |
| `stt_att_right` | `6` | Lookahead frames for cache-aware (6 = 480 ms). |
| `stt_feed_ms` | `160` | Audio batching before feeding the worker. |
| `stt_backend` | `auto` | `auto`, `vulkan` or `cpu`. |
| `stt_perf_log` | `false` | Log `stream perf:` lines. |
| `stt_left_ms` / `stt_chunk_ms` / `stt_right_ms` | `5600` / `1040` / `1040` | Buffered-mode geometry. |
| `output_mode` | `"stream"` | `"stream"` types committed text as segments grow; `"segment"` types at segment end; `"draft"` holds text until accepted. Can be switched live with `sttpipe output-mode <mode>` while idle. |
| `overlay_items` | `["state", "tag", "silence.speaking"]` | Ordered overlay display items. The `draft` card is driven by `output_mode` and shown even when not listed. |
| `plugin_dir` | `$XDG_CONFIG_HOME/sttpipe/plugins` | User plugin override directory. |
| `plugins` | `["dictation", "markdown", "helix", "hooks", "cues", "silence"]` | Ordered plugin list; `plugins = []` disables all. |
| `hook_timeout_ms` | `2000` | Timeout for each hook command. |
| `hooks` | `{}` | Event name to list of command strings. |
| `commands` | `{}` | Optional `guard` and `phrases` overrides for `commands`. |
| `plugin_config` | `{}` | Per-plugin settings; sections for unloaded plugins are ignored. |

`live_typing` and `stream_output` were replaced by `output_mode`; a config that sets either is rejected at startup with a migration error.

Per-plugin settings live under `[plugin_config.<plugin>]` and are validated by each loaded plugin. The bundled sections are `cues` (`tones`, `tag_cues`, `command_cues`, `event_cues`), `silence` (`timeout_ms`, `tick_ms`) and `pause` (`pause_ms`, `action`, `tag`, `emit_marker`). Unknown keys in a loaded plugin's section abort startup. `hooks` and `commands` are top-level tables, not `plugin_config` sections.

## Troubleshooting

- **Daemon status.** `sttpipe serve` logs to stderr; `sttpipe status` prints state and tag over the socket. Check `socket_path` and that `serve` is running.
- **Worker or model errors.** Look for `worker model ready: ...` at startup. A wrong model path or GGUF conversion causes a worker error and an error event/tone. `config.toml` is loaded once at `serve` startup; restart after changing it or rebuilding.
- **No text is typed.** Check that `helix` is in `plugins`, `wtype` is available (`wtype_bin`), Helix is focused in insert mode, and `output_mode` is not `"draft"` (switch back with `sttpipe output-mode stream`). A `wtype` failure ends the session with a plugin error.
- **Streaming text is irreversible.** With `output_mode = "stream"`, only the append-only committed prefix is typed. If final text revises that prefix, sttpipe does not repair Helix: it logs the divergence, emits an `stt-final` error event and plays the error tone. Use `"segment"` if your backend revises final text, or `"draft"` to review before typing.
- **Focused window and timing.** All typing targets the focused window; moving the caret mid-utterance moves subsequent text too. Do not use another dictation tool during a session. Boundaries land on 80 ms capture frames, so a sentence already in flight may cross a late key.
- **Failure isolation.** A plugin error disables only that plugin (or role VM) and drops its state and items; capture, STT and other plugins continue. A capture, worker or `vb.fail` failure stops the session, closes the open wrapper, keeps typed text, logs an error, emits the error event and plays the error tone. Nothing is captured or typed while idle.
- **Overlay, cues and hooks.** The overlay needs layer-shell and shows `OFF` when the daemon is down; run `sttpipe overlay` to see startup errors. Ensure `player_cmd` exists and `cue_dir` is writable for cues; a rejected command emits a `command_error` event and plays the error tone, and `sttpipe command cue name=error` plays it on demand. For hooks and spoken commands, check `plugins`, exact event names, hook JSON output and `hook_timeout_ms`; spoken commands need an exact guard+phrase match.

## Releases

Pushing a tag `vX.Y.Z` matching `[workspace.package] version` in `native/Cargo.toml` publishes a GitHub Release with:

- `sttpipe-vX.Y.Z-x86_64-unknown-linux-musl.tar.gz`: static CPU-only `bin/sttpipe` and `bin/sttpipe-worker`, bundled `plugins/*.lua`, README, docs and both license files.
- `SHA256SUMS`.

```sh
sha256sum -c SHA256SUMS
tar xzf sttpipe-vX.Y.Z-x86_64-unknown-linux-musl.tar.gz
install -Dm755 sttpipe-vX.Y.Z-x86_64-unknown-linux-musl/bin/sttpipe ~/.local/bin/sttpipe
install -Dm755 sttpipe-vX.Y.Z-x86_64-unknown-linux-musl/bin/sttpipe-worker ~/.local/bin/sttpipe-worker
```

The release binaries require only PipeWire, `wtype` and Wayland at runtime. Bundled plugins are embedded in the binary; the tarball's `plugins/` directory is there if you want to customise them. Nix users can build with `nix build .#sttpipe` (`x86_64-linux` and `aarch64-linux`).

To cut a release, bump `[workspace.package] version` in `native/Cargo.toml`, refresh `native/Cargo.lock`, commit, then tag `vX.Y.Z` and push the commit and tag. The release `verify` job fails if the tag, workspace version and lockfile disagree. CI runs `just ci`, the static musl build inside `nix develop`, and `nix flake check --no-build`; `just release-check vX.Y.Z` verifies a tag locally.

## Development and docs

```sh
cargo test --manifest-path native/Cargo.toml            # Rust unit and plugin tests
cargo build --release -p sttpipe --manifest-path native/Cargo.toml
.venv/bin/pytest tests/integration -m integration       # real-Helix PTY test; skips without hx
```

Set `STTPIPE_BIN` to test another build. Install the test-only Python dependencies with `python3 -m venv .venv && .venv/bin/pip install pytest pexpect`; there is no Python project file. `just test`, `just test-integration`, `just check`, `just ci` and `just release-check` wrap common commands.

- [docs/architecture.md](docs/architecture.md): layers, crate map, data flow and extension surfaces.
- [docs/api.md](docs/api.md): Lua plugin API v2, actions, events, commands, display items, jobs and failure semantics.
- [docs/protocol.md](docs/protocol.md): Unix socket protocol v2.
- [docs/design.md](docs/design.md): design principles.
- [docs/installation.md](docs/installation.md): Home Manager and systemd setup.

The worker lives in `native/sttpipe-worker/`. Its protocol is newline-delimited JSON: commands `begin`, `audio` (base64 f32le), `end`, `cancel`, `shutdown`; events `ready`, `update(committed, tentative)`, `final`, `error`.

## License

MIT OR Apache-2.0, at your option. See `LICENSE-MIT` and `LICENSE-APACHE`.
