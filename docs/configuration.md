# Configuration

Config lives at `~/.config/sttpipe/config.toml`. All keys are optional (`~` expands to `$HOME`):

```toml
# stt_worker_bin = "/path/to/sttpipe-worker"
# output_mode = "stream"  # "segment" types at segment end; "draft" holds text in the overlay
# capture_target = "alsa_input.usb-your-mic"
```

The file is read once at `serve` startup. Restart after changing it.

## Keys

| Key | Default | Notes |
|---|---|---|
| `socket_path` | `$XDG_RUNTIME_DIR/sttpipe.sock` (else `/tmp/sttpipe-<uid>.sock`) | Unix socket for CLI, overlay and other clients. Mode `0600`. |
| `wtype_bin` | `wtype` | Typing binary used by `helix`. |
| `key_delay_ms` | `25` | Delay between typing steps. |
| `focus` | `{ provider = "none" }` | Context provider: `none`, `niri`, `command` (with `query = [...]`), or a plugin name. |
| `input` | `{ backend = "wtype" }` | Default input backend: `wtype`, `zellij`, `command` (with `text`/`key` command lists), or a plugin name. |
| `route` | `[]` | Array of `{ when = { field = "substring" }, backend, session?, pane?, match? }`. `session` defaults to `"auto"`. |
| `player_cmd` | `["pw-play"]` | Command prefix for cue tones. |
| `cue_dir` | `$XDG_CACHE_HOME/sttpipe/cues` | Generated WAV cache for cues. |
| `markers_path` | `$XDG_STATE_HOME/sttpipe/markers.md` | Marker log written by `markdown`. |
| `capture_bin` | `pw-record` | Capture process. |
| `capture_target` | unset | PipeWire source; empty or unset uses the default source. |
| `stt_worker_bin` | `sttpipe-worker` from `PATH`, executable dir, or `native/target/release/sttpipe-worker` | STT worker binary. |
| `model_path` | `$XDG_CONFIG_HOME/sttpipe/models/nemotron-speech-streaming-en-0.6b-Q8_0.gguf` | STT model GGUF. |
| `stt_stream_mode` | `cache_aware` | `cache_aware` or `buffered`. |
| `stt_att_right` | `6` | Lookahead frames for cache-aware (6 = 480 ms). |
| `stt_feed_ms` | `160` | Audio batching before feeding the worker. |
| `stt_backend` | `auto` | `auto`, `vulkan` or `cpu`. |
| `stt_perf_log` | `false` | Log `stream perf:` lines. |
| `stt_left_ms` / `stt_chunk_ms` / `stt_right_ms` | `5600` / `1040` / `1040` | Buffered-mode geometry. |
| `output_mode` | `"stream"` | `stream` types committed text as it arrives; `segment` types at segment end; `draft` holds text until accepted. Switch live while idle with `sttpipe output-mode <mode>`. |
| `overlay_items` | `["state", "tag", "silence.speaking"]` | Ordered overlay items. The `draft` card is shown in draft mode even when not listed. |
| `plugin_dir` | `$XDG_CONFIG_HOME/sttpipe/plugins` | User plugin override directory. |
| `plugins` | `["dictation", "markdown", "helix", "hooks", "cues", "silence"]` | Ordered plugin list; `plugins = []` disables all. |
| `hook_timeout_ms` | `2000` | Timeout for each hook command. |
| `leader_timeout_ms` | `2000` | Idle-cancel timeout for the `sttpipe leader` palette (reset on each key). The initial `keybinds` query uses a fixed 2 s timeout and the final dispatched command uses a fixed 15 s timeout. |
| `hooks` | `{}` | Event name to list of command strings. |
| `commands` | `{}` | Optional `guard` and `phrases` overrides for `commands`. |
| `plugin_config` | `{}` | Per-plugin settings; sections for unloaded plugins are ignored. |

`live_typing` and `stream_output` were replaced by `output_mode`; setting either is rejected at startup.

## Model tuning

The default is Nemotron's cache-aware stream: `stt_stream_mode = "cache_aware"`, `stt_att_right = 6`, `stt_feed_ms = 160`, `stt_backend = "auto"`. Set `stt_perf_log = true` to log timing lines.

For Parakeet Unified, use `stt_stream_mode = "buffered"` and set `model_path` to the Parakeet file. The buffered defaults are `stt_left_ms = 5600`, `stt_chunk_ms = 1040` and `stt_right_ms = 1040`.

## Per-plugin settings

Each plugin validates its own settings; unknown keys in a loaded plugin's section abort startup. See each plugin page for keys and examples.

| Plugin | Settings |
|---|---|
| [`cues`](plugins/cues.md) | `plugin_config.cues`: `tones`, `tag_cues`, `command_cues`, `event_cues`. |
| [`silence`](plugins/silence.md) | `plugin_config.silence`: `timeout_ms`, `tick_ms`. |
| [`pause`](plugins/pause.md) | `plugin_config.pause`: `pause_ms`, `action`, `tag`, `emit_marker`. |
| [`helix`](plugins/helix.md) | `plugin_config.helix`: `leave_mode`. |
| [`hooks`](plugins/hooks.md) | Top-level `[hooks]` table. |
| [`commands`](plugins/commands.md) | Top-level `[commands]` table. |
| [`markdown`](plugins/markdown.md) | Top-level `markers_path`. |
