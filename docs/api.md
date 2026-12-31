# voice-bridge API contract

This document is the normative description of the plugin, hook, event and action surface. This document covers plugin API version `2` (`voice_bridge.api_version = 2`).

## Lua host module

`require("voice_bridge")` exposes:

| Name | Contract |
|---|---|
| `api_version` | Integer contract version (`2`). |
| `features` | Table of capability flags: `status`, `timeline`, `send`, `role`, `display` and `level` are `true`. |
| `role` | Read-only role name of the current VM: `"formatter"`, `"transformer"` or `"consumer"`; `nil` only for unsplit test loaders. Set before callbacks run. |
| `config` | Read-only deep proxy of the configuration JSON view, including `plugin_config`. |
| `json.encode` / `json.decode` | JSON conversion; `null` becomes `nil` in Lua. |
| `log(message)` | Writes a daemon log line. |
| `paths.state_dir` / `paths.plugin_dir` | Read-only configured paths. |
| `sleep(seconds)` | Cancellable blocking sleep; non-negative finite seconds. |
| `time()` | Unix epoch seconds as a float. |
| `command_argv(string)` | Shell-style argv split with leading `~` expansion. |
| `run(argv, opts)` | Blocking subprocess; returns `{ stdout, stderr, code, timed_out, error }`. Options: `stdin`, `timeout_ms`, `env`. |
| `spawn(argv, opts)` | Async subprocess, consumer role only (other configured roles raise a Lua error); completion arrives at `on_job(job, result)` with the same result fields plus `job = { id, argv }`. |
| `status()` | Read-only snapshot `{ state, tag, input_level }`; does not take the daemon lock and is safe from formatter/transformer callbacks. |
| `timeline()` | Current `{ events, tokens }` payload, same shape as `event.timeline`. |
| `send(role, message)` | Queue a JSON-serializable message to another role VM of the same plugin. Returns `true` when queued, `false` when the bounded inbox is full. Unknown role or non-serializable value raises a Lua error. |
| `fail(message)` | Fatal plugin failure: stop capture/STT, go idle, emit an `error` event, keep serving commands. |

## Roles and callbacks

A plugin returns a Lua table. Roles are detected from callback functions (`on_level` counts as a consumer callback); a plugin with several roles is loaded into one independent Lua VM per role. `validate(config)` runs at startup in every role VM and a raised error aborts startup.

| Role | Callbacks |
|---|---|
| Formatter | `format(tag, raw, final_)` returns a string prefix or `nil` to fall through. Must be pure and extend previous output as `raw` grows. |
| Transformer | `feed(token)` and `flush()` return `{ tokens = {...}, actions = {...} }`. `tokens` may rewrite, split, drop, hold, release or add tokens. |
| Consumer | `on_ops(ops)`, `on_event(event)`, `on_level(level, at_sample)`, `on_command(name, args)`, `on_job(job, result)`, `on_message(from_role, message)`. All except `on_ops`' return is optional; any may return an action list. `on_level` receives the raw audio level `0..1` and the 16 kHz frame-end sample while recording; it is only delivered to consumers that define the callback. |

`on_message` may be defined on any role. On a consumer it runs on the serial worker queue, serialized with the other consumer callbacks, and may return an action list. On formatter/transformer VMs it runs at the start of the next `format` / `feed` / `flush` call, in that VM, and its return value is ignored. An error disables only that role VM; queued messages are discarded.

### Command declarations

A consumer may return `commands = { "name", ... }`, a contiguous list of non-empty command names. A consumer that declares `commands` receives only those names in `on_command`; a consumer without a declaration keeps receiving every command. Malformed declarations fail plugin loading.

### Plugin settings

Per-plugin settings live in `config.plugin_config.<plugin>` (read from `[plugin_config.<plugin>]` in `config.toml`). `plugin_config` is always an object, empty by default; core passes it through read-only and does not interpret keys. Each loaded plugin validates its own namespace in `validate(config)` and raised errors abort startup; sections for unloaded plugins are ignored. Built-in settings:

- `plugin_config.cues`: `tag_cues = { <name> = { freq = <positive number>, duration_ms = <positive number> } }`; other keys rejected. The legacy top-level `tag_cues` key is not read.
- `plugin_config.silence`: `threshold` (`0 < threshold <= 1`, default `0.05`) and `tick_ms` (positive integer, default `250`); other keys rejected. The bundled `silence` plugin is enabled by default and emits generic `silence_start` (`data = {}`), `silence_tick` (`data = { silent_ms }`) and `silence_end` (`data = { silent_ms, reason }`, `reason = "speech" | "session_stop"`) events from `on_level`, stamped at the exact level sample.
- `plugin_config.pause`: `pause_ms` (positive integer, default `1500`), `action` (`paragraph` default, `marker`, `tag`, `stop`, `none`), `tag` (non-empty string, required for `action = "tag"`), `emit_marker` (boolean, default `false`); other keys rejected. The opt-in `pause` plugin consumes the silence plugin events and triggers at most once per silence stretch once `silent_ms >= pause_ms` and new STT tokens exist since the session start or its previous action, using event `state`/`timeline` data. It invokes `command end-paragraph`, `command marker`, `tag` or `session-toggle` commands and optionally emits a generic `silence` event with `{ duration_ms }`.

### Message bus

Messages are copies (serialized to JSON on send) and are fire-and-forget. Delivery is FIFO per sending-role to target-role pair; ordering between roles is not globally synchronized. Each message carries the sending callback's session generation; consumer actions returned by `on_message` from a stale generation are dropped like other plugin actions. Formatter and transformer callbacks refresh this from the toolkit's active session generation before invoking Lua, so producer `vb.send` messages from those roles also carry the current session. Each non-consumer inbox holds at most 64 messages and a full inbox makes `send` return `false`. The bus is per plugin and process-lifetime; messages queued when a plugin disables or the daemon shuts down are dropped.

## Events

Every event has `event` (name), `at_sample` (16 kHz samples), `at_ms` (`at_sample / 16`), `state`, `tag`, `data`, and `timeline` (`{ events, tokens }`).

| Event | `data` |
|---|---|
| `session_start` / `session_stop` | `{ tag }` |
| `session_toggle` | `{ action = "start" \| "stop" }` |
| `segment_final` | `{ segment, tag, text, next_tag }` |
| `tag` | `{ name }` |
| `command` | `{ name, args }` |
| `error` | `{ message, source }` where `source` is `stt`, `capture`, `plugin` or `stt-final` |

Plugins may record generic named events with `{ op = "event", name, data, at_sample? }`; the toolkit stamps them at `at_sample` when given, otherwise the current sample, and forwards them to plugins, hooks and subscribers. The bundled silence events (`silence_start`, `silence_tick`, `silence_end`) and the optional pause marker `silence` are plugin-emitted generic events. Hooks may subscribe to any non-empty event name, including lifecycle and plugin-emitted generic event names. Line-paced events are not replayed to a plugin that was loaded or disabled later.

## Actions

Plugins return actions as a Lua list of tables; hooks return a JSON list.

| Action | Fields | Effect |
|---|---|---|
| `append` | `text` | Types text through the open segment formatter while recording, or raw while idle. |
| `remove` | `count` | Deletes trailing typed output of the open segment, never crossing barriers. |
| `replace` | `count`, `text` | `remove` then `append`. |
| `trigger` | `command`, `args` | Runs a toolkit session command: `tag` (`args.name`) or `session-toggle`. |
| `command` | `name`, `args` | Forwards a custom/plugin command to consumers, emitting a `command` lifecycle event. Bundled commands include `marker` (markdown) and `end-paragraph` (dictation). |
| `boundary` | `paragraph_end` (bool), optional `next_tag`, optional `after` action list | Closes the segment, emits its final text/separator, installs the next tag or idle state, then applies `after`. |
| `event` | `name`, optional `data` object, optional `at_sample` non-negative integer | Records a generic named event at `at_sample` (or the current sample) for consumers, hooks, timeline and socket subscribers. |

Plugin-triggered `trigger` `session-toggle` actions capture the intended action and session generation under the daemon lock (`start` while idle, `stop` while recording) and serialize start commands through one control queue thread. Duplicate `session-toggle` actions returned by one callback coalesce into one captured start or stop. A plugin-triggered `start` is asynchronous: when the queued start runs, it is a no-op unless the session is still idle at the same session generation captured at scheduling time, so a direct CLI/socket `session-toggle`, plugin stop, duplicate action, or full user start/stop cycle that happened in the meantime cannot be toggled off or restarted by the stale queued start. Plugin-triggered `stop` runs synchronously on the returning worker because stopping does not wait for plugin workers, and it is also a no-op if the session generation changed. Direct CLI/socket `session-toggle` requests remain synchronous and wait for session-start actions before replying. Observable ordering: after a plugin-triggered start, poll `status` (or drain the plugin workers) before assuming the session is `recording`; tokens and levels observed during startup are deferred until session-start actions have applied. Daemon shutdown drops queued starts, and an in-flight background start checks that the daemon is closed before finishing startup.

Lua callback action lists accept all operations above. Hook JSON validates `append`, `remove`, `replace`, `trigger`, `command` and `event` (with optional `at_sample`).

## Output ops

Consumers receive `on_ops` batches containing:

- `{ op = "append", segment = n|nil, text = "..." }`
- `{ op = "replace", segment = n, count = n, text = "..." }`
- `{ op = "command", name = "...", args = { ... } }`

## Tokens

Tokens exchanged with transformers have `text`, `segment`, `tag`, and optional `t0_sample` / `t1_sample` (16 kHz samples). Tags are opaque non-empty strings; the toolkit sets no default tag. The bundled `dictation` plugin sets `prose` on session start, resets to `prose` after stop, and defines the `end-paragraph` command (paragraph boundary continuing in `prose`).

## Hooks

Hooks are configured under `[hooks]` as event name to command list; any non-empty event name is accepted so hooks can subscribe to generic plugin events. Each matching event runs each command as a one-shot subprocess with the event JSON on stdin and a timeout of `hook_timeout_ms`. Stdout must be a JSON list of actions; non-zero exit, invalid JSON, timeout or actions naming unsupported ops are logged and ignored. Concurrent hook completions may apply out of event order. Hook action `event` records a generic named event with optional `data` and `at_sample`; it does not delay typing.

## Silence

Silence detection is supplied by the default `silence` plugin, not by the toolkit or core. While recording, it consumes core audio levels through `on_level(level, at_sample)` and compares them with `plugin_config.silence.threshold` (`0 < threshold <= 1`, default `0.05`). A level below threshold starts a silence stretch with `silence_start` at the frame start sample; every `plugin_config.silence.tick_ms` (positive integer, default `250`) emits `silence_tick` with cumulative `silent_ms`; a frame at or above threshold emits `silence_end` at that frame's start sample with `reason = "speech"`. Stopping the session while silent emits `silence_end` at the capture sample with `reason = "session_stop"`. These are generic events with explicit `at_sample`, so they keep exact samples even though the plugin worker applies actions asynchronously. No silence events are emitted while idle, and silence stretches persist across tag changes and boundaries. Without the `silence` plugin loaded there are no silence events. Plugin actions returned from any consumer callback (`on_ops`, `on_event`, `on_level`, `on_command`, `on_job`, `on_message`) from a previous session generation are dropped after stop/idle, and generic events with an explicit `at_sample` older than the last recorded event are ignored so event timeline samples stay ordered.

## Compatibility

API version `2` is a breaking revision of the plugin contract; changes within version 2 must keep existing version 2 callbacks valid, and further breaking changes require a new `api_version`.
