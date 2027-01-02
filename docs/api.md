# sttpipe plugin API v2

Normative contract for Lua plugins, plugin-emitted events, plugin settings, display items and hooks, covering plugin API version `2` (`sttpipe.api_version = 2`). Plugins are Lua 5.4 and run in-process under the plugin host, which owns roles, per-role VMs, serial worker queues, jobs, the per-plugin message bus and failure isolation.

## Lua host module

`require("sttpipe")` exposes:

| Name | Contract |
|---|---|
| `api_version` | Integer contract version (`2`). |
| `features` | Table of capability flags: `status`, `timeline`, `send`, `role`, `display`, `tick`, `token`, `tentative`, `events`, `requires` and `keybinds` are all `true`. |
| `role` | Read-only role name of the current VM: `"formatter"`, `"transformer"` or `"consumer"`; `nil` only for unsplit test loaders. Set before callbacks run. |
| `config` | Read-only deep proxy of the configuration JSON view, including `plugin_config`, `plugins`, `hooks` and `commands`. |
| `json.encode` / `json.decode` | JSON conversion; JSON `null` becomes `nil` in Lua and `nil` table fields are omitted on encode. |
| `log(message)` | Writes a daemon log line. |
| `paths.state_dir` / `paths.plugin_dir` | Read-only configured paths. |
| `sleep(seconds)` | Cancellable blocking sleep; non-negative finite seconds. |
| `time()` | Unix epoch seconds as a float. |
| `command_argv(string)` | Shell-style argv split with leading `~` expansion. |
| `run(argv, opts)` | Blocking subprocess; returns `{ stdout, stderr, code, timed_out, error }`. |
| `spawn(argv, opts)` | Async subprocess, consumer role only (other roles raise a Lua error). Returns the integer job id; completion arrives at `on_job(job, result)`. |
| `status()` | Read-only snapshot `{ state, tag, input_level, tentative, display }`, plus an optional `error` string while the daemon holds an error from a failure that has not been cleared by a new recording; does not take the daemon lock and is safe from formatter/transformer callbacks. |
| `timeline()` | Current `{ events, tokens }` payload, same shape as `event.timeline`. |
| `display(name, item)` | Publish or remove a display item in this plugin's namespace; returns `true`. See [Display items](#display-items). |
| `kv` | Service table: `get(key)`, `set(key, value)`, `delete(key)`, `list(prefix)`. Keys are namespaced strings: `plugin.<name>.…` is private to the plugin, `shared.…` is readable and writable by every plugin. Values are arbitrary JSON, persisted across daemon restarts. A `set` or successful `delete` under `shared.` emits a `kv_change` generic event. |
| `clipboard` | Service table: `get()` returns the clipboard text or `nil`; `set(text)` copies and returns whether it succeeded. Best-effort: `wl-paste`/`wl-copy` on Linux, `pbpaste`/`pbcopy` on macOS. |
| `notify(message)` | Sends a desktop notification and returns whether it succeeded. Best-effort: `notify-send` on Linux, `osascript` on macOS. |
| `timer` | Service table: `after(ms, name, data?)` schedules a one-shot generic event `name` (with optional object `data`) after `ms` milliseconds and returns whether it was scheduled. The event is emitted through the daemon like any other generic event. |
| `speech` | Service table: `speaking()` (true when a committed token arrived within the last second while recording), `last_activity_sample()`, `level()` (input level, `0..=1`) and `snapshot()` returning `{ speaking, recording, last_activity_sample, level }`. Available without the `silence` plugin. |
| `typing` | Service table: `text(text)` types text and `key(name, mods?)` presses a key with modifiers, using the configured `wtype_bin`. Each returns `{ ok = <boolean>, error = <string\|nil> }`. Lets a new output target type without depending on the `helix` plugin. |
| `context` | Service table: `snapshot()` returns the current context (`{ app_id, title, pid, kind }`; `kind` is `"generic"` without a provider), `provider()` returns the active provider name, and `register(name, { snapshot = fn })` installs a Lua-backed context provider. |
| `input` | Service table: `text(target, text)` and `key(target, name, mods?)` send through the backend named by `target.backend` (or the default backend), returning `{ ok = <boolean>, error = <string\|nil> }`. `register(name, { text = fn, key = fn })` installs a Lua-backed backend. |
| `target()` | Resolves the current context and `[[route]]` list into `{ backend, kind, session?, pane? }`. `kind` is `"target"` when a route matched (an editor-specific target a plugin owns) and `"generic"` otherwise. |
| `send(role, message)` | Queue a JSON-serializable message to another role VM of the same plugin. Returns `true` when queued, `false` when the target inbox is full. Unknown role or non-serializable value raises a Lua error. |
| `fail(message)` | Fatal plugin failure: stop capture/STT, go idle, emit an `error` event with source `plugin`, and keep serving commands. |

`run` and `spawn` options (`opts` may be omitted or `nil`): `stdin` (string), `timeout_ms` (non-negative integer) and `env` (table of string keys to string values). The result fields are `stdout` (string), `stderr` (string), `code` (integer or `nil`), `timed_out` (boolean) and `error` (string or `nil`). For `spawn`, `job` is `{ id, argv }`.

## Roles and callbacks

A plugin's Lua module returns a table. Roles are detected from callbacks (`on_tick` and `on_token` count as consumer callbacks); a plugin with several roles gets one independent Lua VM per role. `validate(config)` runs at startup in every role VM and a raised error aborts startup. Plugin names must be 1..=64 ASCII letters, digits, `_` or `-`; an invalid name fails loading.

| Role | Callbacks |
|---|---|
| Formatter | `format(tag, raw, final_)` returns a string prefix or `nil` to fall through to the next formatter and finally the plain fallback (trimmed text). `tag` is the active tag string or `""` when no tag is active. Must be pure and extend previously returned output as `raw` grows. |
| Transformer | `feed(token)` and `flush()` return `{ tokens = {...}, actions = {...} }`. Tokens may rewrite, split, drop, hold, release or add tokens. `feed` receives each word token; `flush` runs at segment final. |
| Consumer | `on_ops(ops)`, `on_event(event)`, `on_tick(at_sample)`, `on_token(token, at_sample)`, `on_tentative(text, at_sample)`, `on_command(name, args)`, `on_job(job, result)`, `on_message(from_role, message)`. |

Consumer callback details:

- `on_ops(ops)` receives an ordered batch of output ops (see [Output ops](#output-ops)). It is only invoked for non-empty batches of `append`/`replace` ops; `command` ops are delivered through `on_command`.
- `on_event(event)` receives lifecycle and generic events (see [Events](#events)).
- `on_tick(at_sample)` receives a sample-clock tick once per audio frame (16 kHz) while a session is recording and not stopping, with the frame-end sample. It is only delivered to consumers that define the callback.
- `on_token(token, at_sample)` receives each committed token when it is processed, in every output mode, with `at_sample` the capture sample at processing time. `token` has `{ text, segment, tag, t0_sample, t1_sample }`. It is only delivered to consumers that define the callback.
- `on_tentative(text, at_sample)` receives the volatile, non-monotonic tentative (uncommitted) STT tail while a session is recording, with `at_sample` the capture sample at processing time. It is only delivered to consumers that define the callback, and never to formatters or transformers, which must stay prefix-monotonic. The same value is exposed as `status().tentative`.
- `on_command(name, args)` receives plugin commands routed to this consumer; see [Commands](#commands).
- `on_job(job, result)` receives `spawn` completions.
- `on_message(from_role, message)` receives messages sent from another role of the same plugin.

A consumer may return an action list from `on_ops`, `on_event`, `on_tick`, `on_token`, `on_job` and `on_message`; `nil` means no actions. `on_command` may return an action list or `true`/`false`/`nil`; non-table returns there are ignored. Other malformed returns or action lists raise a plugin error and disable it. Actions belong to the session generation active when the callback ran and are dropped if it changed. Actions from `on_job` use the spawn-time session, and consumer `on_message` actions use the sending callback's session.

`on_message` may also be defined on formatter and transformer VMs. There it runs at the start of the next `format` / `feed` / `flush` call in that VM, and its return value is ignored. A formatter or transformer without `on_message` still drains/discards messages. An error disables only that role VM; queued messages are discarded.

Each consumer has its own serial worker and queue, so a slow consumer blocks only itself, not capture, STT or other plugins. Each callback runs with a per-callback Lua instruction budget (5,000,000 instructions); exceeding it raises a Lua error.

### Command declarations

A plugin table may include `commands = { "name", ... }`, a contiguous list of non-empty command names. It applies to consumer dispatch: a consumer that declares `commands` receives only those names in `on_command`; a consumer without a declaration receives every plugin command. Malformed declarations fail plugin loading (the plugin is logged and skipped).

### Event declarations

A plugin table may include `events = { "name", ... }`, a contiguous list of non-empty event names. It applies to consumer dispatch: a consumer that declares `events` receives only those event names in `on_event`; a consumer without a declaration receives every event. Malformed declarations fail plugin loading (the plugin is logged and skipped).

### Keybind declarations

A plugin table may include `keybinds = { ... }`, a contiguous list of node tables. The host exposes the declarations through the `keybinds` socket query, and the `sttpipe leader` client renders and dispatches them. Malformed declarations fail plugin loading (the plugin is logged and skipped).

| Field | Contract |
|---|---|
| `key` | Required non-empty string. Declared key values are normalized by the leader: lowercase ASCII letters/digits and `enter`, `space` and `tab` are matched (`Return` normalizes to `enter`); `escape` is reserved and cannot be bound. Other key names are ignored by the leader. |
| `label` | Optional string. Defaults to the command or trigger name for a leaf, or the key for a group. |
| `command` | Non-empty plugin command name. Mutually exclusive with `trigger` and `children`. |
| `trigger` | Non-empty trigger name. Toolkit triggers (`session-toggle`, `tag`, `output_mode` or `draft.*`) run directly without a plugin `command` event; a `trigger` not in the toolkit set is forwarded as a plugin `command`. Mutually exclusive with `command` and `children`. |
| `children` | Contiguous list of child node tables (a group/submenu). Mutually exclusive with `command`, `trigger` and `args`. |
| `args` | Optional Lua table that serializes to a JSON object, passed with `command` or `trigger`. Arrays, scalars and other non-object values are rejected, and `args` is not allowed on a group node. |

Every node must have exactly one of `command`, `trigger` or `children`. Duplicate keys within one node list fail loading, as does `children` nested more than 16 levels deep or a cyclic `children` table. When different plugins declare the same key, the leader keeps the first binding and logs the duplicate.

### Capability requirements

A plugin table may include `requires = { "name", ... }`, a contiguous list of non-empty capability names. Each name must be a host feature flag (`status`, `timeline`, `send`, `role`, `display`, `tick`, `token`, `tentative`, `events`, `requires`, `keybinds`) or a daemon service (`kv`, `clipboard`, `notify`, `timer`, `speech`, `typing`, `context`, `input`). Every name is checked at load against the capability set the daemon advertises: an unknown name fails plugin loading (the plugin is logged and skipped), so a capability from a newer or older daemon fails loudly instead of running inert. The daemon wires every service above, so a `requires` entry names a real capability in normal operation. A missing `requires` means no requirement.

### Plugin settings

Per-plugin settings live in `config.plugin_config.<plugin>` (read from `[plugin_config.<plugin>]` in `config.toml`). `plugin_config` is always an object, empty by default; the toolkit passes it through read-only and does not interpret keys. Each loaded plugin validates its own namespace in `validate(config)`; a raised error aborts startup. Sections for plugins that are not loaded are ignored. The bundled plugins document these namespaces:

- `plugin_config.cues`: `tones = { <tone> = { freq = <positive number>, duration_ms = <positive number> } }` overrides or adds to the built-in tones; `tag_cues = { <tag> = <tone> }`, `command_cues = { <command> = <tone> }` and `event_cues = { <event> = <tone> }` map trigger names to tone names, merging with the built-in maps; other keys rejected, and a trigger naming an unknown tone aborts startup. Default tones (Hz, duration ms): prose 660/90, comment 520/90, thought 440/120, marker 880/60, paragraph 740/100, error 220/220. Default `tag_cues` maps prose, comment and thought to their tones; `command_cues` maps `marker` and `end-paragraph` to the marker and paragraph tones; `event_cues` maps `error` and `command_error` to the error tone. A cue plays on session start and tag changes for a mapped tag (while not idle), on any mapped command, and on any mapped event. The plugin also handles the `cue` command: `on_command("cue", { name })` plays the named tone when it is defined and does nothing for an unknown name. Generated WAVs are cached in `cue_dir` by tone name and played with `player_cmd`.
- `plugin_config.silence`: `timeout_ms` (positive integer, default `1000`) and `tick_ms` (positive integer, default `250`); other keys rejected. The bundled `silence` plugin is enabled by default and emits generic `silence_start` (`data = {}`), `silence_tick` (`data = { silent_ms }`) and `silence_end` (`data = { silent_ms, reason }`, `reason = "speech" | "session_stop"`) events from `on_tick` and `on_token`, stamped at the exact tick or token sample.
- `plugin_config.pause`: `pause_ms` (positive integer, default `1500`), `action` (`paragraph` default, `marker`, `tag`, `stop`, `none`), `tag` (non-empty string, required for `action = "tag"`), `emit_marker` (boolean, default `false`); other keys rejected. The opt-in `pause` plugin consumes the silence plugin events and acts at most once per silence stretch once `silent_ms >= pause_ms` and new STT tokens exist since the session start or its previous action. It invokes `command end-paragraph`, `command marker`, `tag` or `session-toggle` and optionally emits a generic `silence` event with `{ duration_ms }`.

The bundled `hooks` and `commands` plugins use top-level `[hooks]` and `[commands]` configuration tables rather than `plugin_config`; see their entries below and the [README](../README.md).

### Bundled plugins

By default `plugins = ["dictation", "markdown", "helix", "hooks", "cues", "silence"]`, loaded in order. The opt-in plugins `commands` and `pause` are not enabled by default.

| Plugin | What it does |
|---|---|
| [`dictation`](plugins/dictation.md) | Sets the starting tag to `prose` (session start, unless a tag was explicitly chosen while idle) and restores it after stop or an idle error; defines the `end-paragraph` command (paragraph boundary, continue in `prose`). |
| [`markdown`](plugins/markdown.md) | Formats `thought` as `*body*` (escaping `*`), `comment` as `<!-- body -->` (escaping `--` as `- -`), and the block tags `bullet` (`- `), `numbered` (`1. `), `quote` (`> ` per line) and `heading` (`## `); defines the `marker` command and the block commands `bullet`, `numbered`, `quote` and `heading`. |
| [`helix`](plugins/helix.md) | Types output through the `typing` service (which wraps `wtype`), coalescing consecutive text into one invocation; handles markers and jumplist saves. |
| [`hooks`](plugins/hooks.md) | Runs configured subprocesses for configured events (see [Hooks](#hooks)). |
| [`cues`](plugins/cues.md) | Plays generated cue tones for tags, markers, paragraph breaks and errors. |
| [`silence`](plugins/silence.md) | Watches the gap between committed tokens via the `speech` service's last-activity sample, emits generic `silence_start` / `silence_tick` / `silence_end` events and publishes the `silence.speaking` speech light (see [Silence](#silence)). |
| [`commands`](plugins/commands.md) (opt-in) | Transformer that recognises deterministic spoken commands; see [commands](plugins/commands.md). |
| [`pause`](plugins/pause.md) (opt-in) | Consumer of silence events that performs one configured action per silence stretch; see [pause](plugins/pause.md). |

### Display items

Plugins publish named items with `vb.display(name, item)` and remove them with `vb.display(name, nil)`. Keys are namespaced as `<plugin>.<name>`. Plugin and item names must each be 1..=64 ASCII letters, digits, `_` or `-` and must not contain `.`. Publishing the same name replaces it; only the owning plugin can write its namespace. Invalid names or items raise a Lua error.

| `type` | Required additional fields | Meaning |
|---|---|---|
| `text` | `text` (string) | Plain text line. |
| `value` | `value` (string, number or boolean) | Named numeric/text value. |
| `badge` | `text` (string) | Short status label. |
| `meter` | `value` (finite number in `0..=1`) | Bar meter value. |
| `light` | `on` (boolean) | Indicator dot, lit when `on` is true and dim when false. |

Extra fields are rejected. The bundled `silence` plugin publishes `silence.speaking` as a `light` while recording: `on` when a committed token arrives, `false` when token silence times out, cleared when recording stops. A role disabling clears its plugin's items. All plugin items clear on each session transition (start, stop, failure) before the lifecycle event, so a plugin may publish fresh items from its handler. Items do not persist across daemon restarts. See [protocol.md](protocol.md) for the socket shape.

### Message bus, jobs and spawn

`vb.send(role, message)` sends a JSON-serialized copy to another role VM of the same plugin (including itself). Delivery is asynchronous and fire-and-forget; messages are FIFO per sending-to-target role pair, with no global ordering between pairs. Non-consumer inboxes hold at most 64 messages; a full inbox makes `send` return `false`. Consumer messages go through the serial worker queue. Messages carry the sender callback's session generation; stale actions are dropped. Formatter and transformer callbacks refresh the generation before invoking Lua. The bus is per plugin and process-lifetime; queued messages are dropped when a plugin disables or the daemon shuts down.

`vb.run(argv, opts)` executes synchronously and returns its result table. `vb.spawn(argv, opts)` is available only on consumer VMs, starts a background process, returns its job id, and later queues `on_job(job, result)` on that consumer's serial worker. Jobs continue across callbacks; shutdown cancels them after the drain window. A process is killed on timeout and reports `timed_out = true`.

## Commands

Commands are named operations with a JSON object argument map. Control arrives from the CLI/socket (`{"cmd":"command","name":...,"args":...}`), from plugin actions (`{ op = "command", ... }`), or from hooks. The toolkit handles three built-in commands itself as part of the session model:

- `session-toggle`: start capture or stop the session. No `command` event or output command op is emitted.
- `tag`: set the active tag to non-empty `args.name` (missing or empty `name` is rejected). No `command` event or output command op is emitted.
- `output_mode`: switch the output mode to `args.mode` (`stream`, `segment` or `draft`). A missing, non-string or invalid `mode` is rejected, and it is refused while a session is recording (`cannot change output_mode while recording`). No `command` event or output command op is emitted; a switch emits an `output_mode` event with `{ mode }`.

Every rejected built-in command (`tag`, `output_mode`, `draft.*`) emits a `command_error` event with `{ name, message }` in addition to its failure reply, so clients and the bundled `cues` plugin can react. Rejections never change session or mode state.

Every other command name is a plugin command. It emits a `command` lifecycle event with `{ name, args }` at the current sample, emits an output command op (visible to socket `output` subscribers), and is delivered to consumer `on_command(name, args)` handlers that accept it (per their `commands` declaration). An unknown name still emits the event/op; with no handler it does nothing else. Bundled plugin commands include `marker` (`markdown`), `bullet`, `numbered`, `quote` and `heading` (`markdown`), `end-paragraph` (`dictation`), `jumplist` and `type_marker` (`helix`) and `cue` (`cues`, plays `args.name` as a tone); the `cues` plugin receives every plugin command and plays a cue for names mapped in `plugin_config.cues.command_cues`.

The `trigger` action is different: it runs a toolkit session command directly (`tag`, `session-toggle`, `output_mode` or `draft.*`) without a `command` event/op. An empty `tag` name, an unknown `trigger` command or a rejected command (for example `output_mode` while recording) is logged and ignored.

## Events

Every event delivered to plugins has `event` (name), `at_sample` (16 kHz samples), `at_ms` (`at_sample / 16`), `state` (`"idle"` or `"recording"`), `tag` (active tag or `nil`), `data` (object), and `timeline` (`{ events, tokens }` for the full timeline including the triggering event).

Toolkit lifecycle events. `startup` is delivered once after plugins load and the daemon is ready, with state `idle` and the current tag; consumer plugins can return actions from it (the bundled `dictation` plugin uses it to set its default `prose` tag).

| Event | `data` |
|---|---|
| `startup` | `{}` |
| `session_start` / `session_stop` | `{ tag }` |
| `session_toggle` | `{ action = "start" \| "stop" }` |
| `segment_final` | `{ segment, tag, text, paragraph_end, next_tag }` |
| `tag` | `{ name }` |
| `command` | `{ name, args }` |
| `output_mode` | `{ mode }` where `mode` is `stream`, `segment` or `draft` |
| `command_error` | `{ name, message }` for a rejected built-in command |
| `error` | `{ message, source }` where `source` is `stt`, `capture`, `plugin` or `stt-final` |

Plugin-emitted events are generic and named by the plugin with `{ op = "event", name, data?, at_sample? }`. `name` must be a non-empty string, `data` is an object (default `{}`), and `at_sample` is an optional non-negative integer. With `at_sample`, the event is recorded at that sample (and ignored with a log line if the session is idle or the sample is older than the last recorded event, so timeline samples stay ordered). Without it, the event is stamped at the current capture sample. Generic events are recorded in the timeline and forwarded to consumers, hooks and socket subscribers like lifecycle events. The bundled silence events (`silence_start`, `silence_tick`, `silence_end`) and the optional pause marker `silence` are plugin-emitted generic events. The `kv` service emits `kv_change` with `{ key, value, deleted }` when a `shared.` key is written or deleted; a consumer receives it through `events = { "kv_change" }`.

The `timeline` payload has `{ events, tokens }`:

- Timeline events: `{ name, at_sample, at_ms, data }`.
- Timeline tokens: `{ text, segment, tag, t0_sample, t1_sample, t0_ms, t1_ms }`; `tag` and timing fields may be `nil` in Lua (`null` in JSON).

Events are delivered live; there is no replay to a plugin that is loaded or disabled later. Hooks may subscribe to any non-empty event name, including lifecycle and generic plugin event names.

## Actions

Plugins return actions as a Lua list of tables; hooks return a JSON list. Every action table has a string `op`.

| Action | Fields | Effect |
|---|---|---|
| `append` | `text` (string) | While recording, formats through the open segment's tag formatter and emits it; while idle, emits raw unformatted text. Ignored with a log line when recording with no open segment. |
| `remove` | `count` (non-negative integer) | Deletes trailing typed output of the open segment, never crossing an edit barrier. |
| `replace` | `count`, `text` | `remove` then `append` in the open segment. |
| `trigger` | `command` (string), `args` (object, default `{}`) | Runs a toolkit session command directly: `tag` (`args.name`), `session-toggle`, `output_mode` (`args.mode`) or `draft.*` (`args.count` where applicable). Unknown names, empty tags and rejections (for example `output_mode` while recording) are logged and ignored. |
| `command` | `name` (string), `args` (object, default `{}`) | Forwards a plugin command, emitting a `command` event and output command op and delivering it to consumers' `on_command`. |
| `boundary` | `paragraph_end` (bool, default `false`), optional `next_tag` (string), optional `after` (action list) | While recording, closes the current segment at the current sample. Its final formatted text and separator (paragraph break when `paragraph_end`, else inline space) are emitted, then the segment is logged/finalised, the next segment (current or `next_tag`) is installed, and `after` actions are applied. Ignored with a log line when not recording/stopping or `next_tag` is empty. A plugin `boundary` never stops the session or enters idle; idle is reached through `session-toggle`/stop. |
| `event` | `name` (non-empty string), optional `data` (object), optional `at_sample` (non-negative integer) | Records a generic named event at `at_sample` or the current sample; see [Events](#events). |

Plugin actions apply in order with pending typing. Editing (`remove`/`replace`) is limited to trailing output of the open segment: closed segments, segment separators, closed tag wrappers and boundaries are edit barriers. Remove/replace that would cross a barrier, is out of range, or has no open segment is logged and ignored. Idle `append` is the exception and types immediately.

Plugin-triggered `trigger` `session-toggle` actions capture the intended action and session generation under the daemon lock (`start` while idle, `stop` while recording) and serialize start commands through one control queue thread. Duplicate `session-toggle` actions returned by one callback coalesce into one captured start or stop. A plugin-triggered `start` is asynchronous: when the queued start runs, it is a no-op unless the session is still idle at the same session generation captured at scheduling time, so a direct CLI/socket `session-toggle`, plugin stop, duplicate action, or full user start/stop cycle cannot be toggled off or restarted by the stale queued start. Plugin-triggered `stop` runs synchronously on the returning worker because stopping does not wait for plugin workers, and it is a no-op if the session generation changed. Direct CLI/socket `session-toggle` requests remain synchronous and wait for session-start event actions before replying. After a plugin-triggered start, poll `status` (or drain the plugin workers) before assuming the session is `recording`; tokens and ticks observed during startup are deferred until session-start actions have applied. Daemon shutdown drops queued starts, and an in-flight background start checks that the daemon is closed before finishing startup.

## Output ops

The toolkit's output stream (the ledger) has three operation shapes:

- `{ op = "append", segment = n|nil, text = "..." }`
- `{ op = "replace", segment = n, count = n, text = "..." }`
- `{ op = "command", name = "...", args = { ... } }`

Consumers receive `append` and `replace` batches through `on_ops`. `command` operations are delivered to matching consumers through `on_command(name, args)` instead of `on_ops`. Socket subscribers on the `output` topic receive all three shapes with an added `"type": "output"`.

The toolkit's output ledger keeps formatter output prefix-monotonic and never deletes typed text. If a formatter stops extending what was already typed (for example after the formatter is disabled), the segment degrades to appending remaining raw deltas and rejects further remove/replace edits; closed segments and boundaries are barriers.

## Tokens

Tokens exchanged with transformers have `text` (string), `segment` (non-negative integer), `tag` (non-empty string or `nil`), and optional `t0_sample` / `t1_sample` (16 kHz integer samples). Invalid token fields from a transformer disable that transformer. Tags are opaque non-empty strings; the toolkit sets no default tag. The bundled `dictation` plugin sets `prose` on session start unless a tag was explicitly selected while idle before the session, returns to `prose` after stop or an idle error, and defines the `end-paragraph` command (paragraph boundary continuing in `prose`); the toolkit itself resets nothing.

## Hooks

Hooks are configured under `[hooks]` as event name to command list; any non-empty event name is accepted, so hooks can subscribe to lifecycle and generic plugin events. The bundled `hooks` plugin is a consumer that, for each matching event, splits each command shell-style (no shell execution, with `~` expansion) and runs it as a one-shot subprocess with the event JSON on stdin and a timeout of `hook_timeout_ms`. The event JSON uses `event`, `at_sample`, `at_ms`, `state`, `tag`, `data`, `timeline` (matching the plugin event, with null-valued fields omitted). Stdout must be a JSON list of actions; non-zero exit, invalid JSON, timeout, spawn error or actions naming unsupported ops are logged and ignored. Concurrent hook completions may apply out of event order.

Hook JSON validates these action ops: `append`, `remove`, `replace`, `trigger`, `command` and `event` (including optional `at_sample` for `event`). Hooks do not accept `boundary`. Stale hook actions are dropped by session generation like other plugin actions.

## Silence

Silence detection is supplied by the default `silence` plugin, not by the toolkit or core. It reads the last-activity sample from the `speech` service and advances on `on_tick(at_sample)`. While recording, when `plugin_config.silence.timeout_ms` (positive integer, default `1000`) of samples pass without a token, a silence stretch starts with `silence_start` at the tick sample. Every `plugin_config.silence.tick_ms` (positive integer, default `250`) while silent emits `silence_tick` with cumulative `silent_ms`; a committed token ends the stretch with `silence_end` at the token sample and `reason = "speech"`. Stopping the session while silent emits `silence_end` at the stop sample with `reason = "session_stop"`. These are generic events with explicit `at_sample`, so they keep exact samples even though the plugin worker applies actions asynchronously. No silence events are emitted while idle, and silence stretches persist across tag changes and boundaries. Without the `silence` plugin loaded there are no silence events.

## Failure semantics

- **Loading:** a missing, unreadable, non-compiling plugin, invalid role/table shape, invalid name, malformed `commands` declaration or other load error is logged as `plugin <name> failed: ...` and that plugin is skipped. A `validate(config)` error aborts daemon startup as `plugin <name> validate failed: ...`.
- **Callback errors:** a Lua error, exceeded instruction budget, or invalid return value (wrong token/action types, unknown action op, invalid formatter string, invalid display item) disables only the affected plugin role VM (for a multi-role plugin, only that role VM). Its queued work/messages are dropped and its display items are cleared. Capture, STT, output and other plugins continue where safe.
- **Formatting failures:** a formatter that returns invalid data or raises is disabled; the formatter chain falls through to later formatters and the plain fallback. If an already-emitting formatter stops extending its prefix, the open segment degrades to appending remaining raw deltas and refuses further edits; already typed text is never deleted.
- **Transformer failures:** on a `feed` error or invalid result the host makes a best-effort `flush` to release held tokens, passes the current token through unchanged, then disables the transformer. A `flush` error disables it without passing tokens through. Other transformers continue from whatever tokens remain.
- **Consumer failures:** a callback error or invalid action disables that consumer; work already queued is discarded. Actions already applied stand.
- **Hooks and jobs:** hook process failures, invalid hook output and timeouts are logged and ignored; the session continues. `on_job` errors disable the consumer like other callback errors.
- **Stale work:** plugin actions returned from a previous session generation after stop/idle/failure are dropped (`on_job` uses the job's spawn-time session and consumer `on_message` uses the sender callback's session). Generic events with explicit `at_sample` older than the last recorded event are ignored to keep timeline samples ordered; explicit-sample events while idle are ignored.
- **Fatal `vb.fail`:** stops capture/STT, finalises the open segment, goes idle, increments the session generation, emits an `error` event with source `plugin`, and keeps serving commands. The next session starts fresh.
- **Non-blocking:** capture, STT and typing never wait on slow plugin callbacks or socket clients. Formatter and transformer callbacks run on the dictation path and should not block; consumer callbacks run on their own serial workers.

Callback action lists from Lua accept all [actions](#actions) above. Hook action JSON accepts the subset listed under [Hooks](#hooks).

## Compatibility

API version `2` is a breaking revision of the plugin contract. Within version `2`, only additive changes are made: a new callback, host function, service, action op, event, display item type, `features` flag or declaration keeps every existing version `2` plugin valid. A breaking change — altering an existing callback signature or return shape, an existing action, event or display field, or the meaning of an existing name — requires a new `api_version`.

Check `sttpipe.api_version` and `sttpipe.features` if a plugin depends on optional surfaces, and list anything you require in `requires` so a missing capability fails at load rather than silently doing nothing. The frozen version `2` surface is covered by a contract-fixture test in the loader suite: a plugin that uses every version `2` declaration and callback must keep loading.
