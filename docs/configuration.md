# Configuration

`~/.config/sttpipe/config.toml`, all keys optional (`~` expands to `$HOME`):

```toml
# stt_worker_bin = "/path/to/sttpipe-worker"
# output_mode = "stream"  # "segment" types at segment end; "draft" holds text in the overlay
# capture_target = "alsa_input.usb-your-mic"
```

The default model is Nemotron's cache-aware stream: `stt_stream_mode = "cache_aware"`, `stt_att_right = 6` (480 ms lookahead), `stt_feed_ms = 160`, `stt_backend = "auto"`. Set `stt_perf_log = true` to log `stream perf:` lines while tuning.

For Parakeet Unified, set `stt_stream_mode = "buffered"` and `model_path = "~/.local/share/com.pais.handy/models/parakeet-unified-en-0.6b-Q8_0.gguf"`. The defaults are `stt_left_ms = 5600`, `stt_chunk_ms = 1040`, `stt_right_ms = 1040` (560/560 is faster with GPU headroom).

| Key | Default | Notes |
|---|---|---|
| `socket_path` | `$XDG_RUNTIME_DIR/sttpipe.sock` (else `/tmp/sttpipe-<uid>.sock`) | Unix socket for CLI, overlay and other clients. Mode `0600`. |
| `wtype_bin` | `wtype` | Used by `helix`. |
| `key_delay_ms` | `25` | Delay between `wtype` steps. |
| `focus` | `{ provider = "none" }` | Context provider: `none`, `niri`, `command` (with `query = [...]`), or a registered plugin name. |
| `input` | `{ backend = "wtype" }` | Default input backend: `wtype`, `zellij`, `command` (with `text`/`key` command lists), or a registered plugin name. |
| `route` | `[]` | Array of `{ when = { field = "substring" }, backend, session?, pane?, match? }` mapping the current context to an input backend. `session` defaults to `"auto"`: the leading segment of the Zellij window title (`"<session> | …"`), else the single live session. |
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

`live_typing` and `stream_output` were replaced by `output_mode`; a config that sets either is rejected at startup with a migration error. `config.toml` is loaded once at `serve` startup, so restart after changing it or rebuilding.

## Per-plugin settings

Settings live under `[plugin_config.<plugin>]` and are validated by each loaded plugin. Unknown keys in a loaded plugin's section abort startup. The bundled sections are `cues` (`tones`, `tag_cues`, `command_cues`, `event_cues`), `silence` (`timeout_ms`, `tick_ms`) and `pause` (`pause_ms`, `action`, `tag`, `emit_marker`). `hooks` and `commands` are top-level tables, not `plugin_config` sections.

## Helix output

The `helix` plugin types committed text: generic targets (no matching `[[route]]`) go through the `wtype` path, while routed targets (for example a Zellij pane running Helix) receive a bracketed paste. On a routed target the paste is forced into insert mode before each batch so streamed chunks append in order. Set `[plugin_config.helix] leave_mode = "normal"` to send a trailing `Escape` and end the batch back in normal mode; the default `"insert"` leaves Helix in insert mode.

## Hooks

The `hooks` plugin runs one-shot subprocesses for events listed under `[hooks]`. Any non-empty event name works, including lifecycle and generic plugin events:

```toml
[hooks]
segment_final = ["~/bin/notify"]
command = ["~/bin/on-command --flag"]
silence_end = ["~/bin/after-silence"]
```

See [docs/api.md](api.md#hooks) for event JSON, action format and failure handling.

## Cue tones

The `cues` plugin plays generated tones for tags, markers, paragraph breaks, errors and rejected commands. Define a tone with `[plugin_config.cues.tones] note = { freq = 600, duration_ms = 80 }`, then map it under `tag_cues`, `command_cues` or `event_cues`; for example `[plugin_config.cues.tag_cues] note = "note"`. Trigger maps merge with the defaults; unknown keys, unknown tone names or invalid values abort startup. By default `event_cues` maps both `error` and `command_error` to the error tone, so a rejected CLI or key-bound command makes a noise. `sttpipe command cue name=<tone>` plays any defined tone explicitly (for example `sttpipe output-mode draft || sttpipe command cue name=error`). Default tones and trigger rules are in [docs/api.md](api.md#plugin-settings).

## Silence events

The `silence` plugin emits `silence_start`, `silence_tick` and `silence_end` while recording and publishes the `silence.speaking` display light. `plugin_config.silence.timeout_ms` (default 1000) and `tick_ms` (default 250) control the timeout and tick interval. Payloads are in [docs/api.md](api.md#silence).

## Spoken commands

The `commands` plugin is an opt-in transformer that recognises fixed spoken commands in committed STT text. It holds the guard word until the next word arrives, drops command tokens from typed output, and raises the matching action. Add it before other transformers:

```toml
plugins = ["commands", "dictation", "markdown", "helix", "hooks", "cues", "silence"]
```

Spoken phrases use the guard `vex` (case and surrounding punctuation ignored). The full default vocabulary is in `plugins/commands.lua`; common examples are `vex mark`, `vex blank`, `vex prose`, `vex comment`, `vex thought`, `vex bullet`, `vex numbered`, `vex quote`, `vex heading`, `vex scratch that`, `vex delete last sentence`, `vex delete paragraph`, `vex delete everything`, `vex send draft` and `vex discard draft`.

The short one-syllable words are defaults; longer alternatives are aliases. The guard may appear anywhere; only `guard + phrase` is consumed. On a prefix mismatch the held tokens are released in order; segment end releases held tokens without triggering. Override `guard` and `phrases` under `[commands]`; phrases are lists of alternatives, unspecified keys keep their defaults, and ambiguous or empty lists and unknown keys abort startup.

Commands match when their final word is committed by streaming STT, roughly 0.5–1 s after speech. The action applies at the current capture sample, so a boundary can land after you have started the next words. Tokens committed after the command in the old segment are held and released into the next segment, so speech after `vex mark` or `vex blank` is typed after the marker or break. If a tag command names the active tag, no boundary is created and following text is not held. Timeline tokens and hook payloads record raw STT tokens; typed text, segment text and the marker log use transformed text.

## Pause

Add `"pause"` to `plugins` after `silence`, and configure it under `[plugin_config.pause]`: `pause_ms` (default 1500), `action` (`paragraph`, `marker`, `tag`, `stop` or `none`; default `paragraph`), `tag` (required for `action = "tag"`), and `emit_marker` (default false, emits a generic `silence` event with `{ duration_ms }` before acting).

It consumes `silence_tick` events and performs one action per silence stretch once `pause_ms` passes: `paragraph` runs `command end-paragraph`, `marker` runs `command marker`, `tag` sets the tag, `stop` toggles the session off, and `none` does nothing. It requires at least one new STT token since the session started or its previous action, so an empty or noise-only pause does not add paragraphs, and it never acts on `silence_end` or while idle. Actions apply asynchronously, so a boundary can land slightly after speech resumes.
