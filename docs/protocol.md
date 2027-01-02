# sttpipe socket protocol (v2)

Wire reference for the local Unix socket, matching plugin API version 2. Control and query requests return one reply; `subscribe` streams events, tokens and output operations best-effort. Limits: 64 KiB request lines, 64 connections, a 256-message per-subscriber queue and a 250 ms subscriber write timeout.

## Transport and framing

The toolkit listens on the configured `socket_path` Unix stream socket, created with mode `0600`. The wire format is newline-delimited UTF-8 JSON: every request, reply and stream message is one JSON object followed by `\n`. Clients may send more than one request on a connection; ordinary requests are handled one at a time and replies arrive in request order. A connection used for `subscribe` becomes a one-way stream until either side disconnects.

Request lines are capped at 64 KiB including the newline. A longer or unterminated oversized line gets `{"ok":false,"error":"request line exceeds maximum size"}` and the connection is closed. The server also caps concurrent connections (64); connections over the cap are closed without a reply. Malformed JSON on a normal request line gets `{"ok":false,"error":"<parse error>"}` and the connection stays usable for following lines. Unknown commands receive `{"ok":false,"error":"unknown command: <name>"}`.

There are two error reply shapes. Protocol-level failures (malformed JSON, unknown command, invalid `subscribe` topics, command field validation before dispatch) return only `{"ok":false,"error":"..."}`. Daemon control failures (for example an empty tag, a closed daemon, or a failed session start) return a status-shaped error reply with `"ok":false`, `"error"`, and the current `state`, `tag`, `input_level` and `display` fields.

## Control and query requests

| Request | Fields | Reply |
|---|---|---|
| `status` | `{"cmd":"status"}` | Status reply (below). |
| `timeline` | `{"cmd":"timeline"}` | `{"ok":true,"events":[...],"tokens":[...]}`. Timeline events have `{name, at_sample, at_ms, data}` (no `type`, `state` or `tag`). Timeline tokens have `{text, segment, tag, t0_sample, t1_sample, t0_ms, t1_ms}` (no `type`). |
| `display` | `{"cmd":"display"}` | `{"ok":true,"items":{...}}`: plugin-published display items only. |
| `session-toggle` | `{"cmd":"session-toggle"}` | Status reply. |
| `tag` | `{"cmd":"tag","tag":"<name>"}` | Status reply. An empty tag is rejected with `ok:false` and `tag must not be empty`; it leaves any active session and the current tag unchanged. |
| `command` | `{"cmd":"command","name":"<name>","args":{...}}` | Status reply. `name` is required and non-empty; `args` is optional (`null` means `{}`, other non-objects are rejected). Toolkit commands are `session-toggle`, `tag` (`args.name`), `output_mode` (`args.mode`) and `draft.*`; other names go to plugins. |
| `keybinds` | `{"cmd":"keybinds"}` | `{"ok":true,"plugins":[{"plugin":"<name>","binds":[<node>...]}]}`: each plugin's declared keybind nodes, in load order. Plugins with no keybinds are omitted. Nodes use `{key, label?, command?, trigger?, args?, children?}`; see [api.md](api.md#keybind-declarations). |
| `subscribe` | `{"cmd":"subscribe","topics":["events","tokens","output","display"]}` | `{"ok":true,"topics":[...]}` acknowledgement, then stream messages. |

Example `keybinds` reply:

```json
{"ok":true,"plugins":[{"plugin":"markdown","binds":[{"key":"m","label":"marker","command":"marker"},{"key":"p","label":"paragraph","children":[{"key":"e","label":"end paragraph","command":"end-paragraph"}]}]}]}
```

`draft.*` commands are `draft.accept`, `draft.discard`, `draft.delete_word`, `draft.delete_sentence`, `draft.delete_char`, `draft.delete_paragraph`, `draft.delete_segment`, `draft.delete_all` and `draft.undo`; the delete commands take an optional positive `count`. Direct socket/CLI `session-toggle` is synchronous and waits for session-start event actions before replying. Plugin-triggered `session-toggle` actions use the daemon control queue (start asynchronous, stop synchronous), described in [api.md](api.md).

`output_mode` (`args.mode` is `"stream"`, `"segment"` or `"draft"`) switches the output mode on the running daemon. It is refused while a session is recording (`ok:false`, `cannot change output_mode while recording`), and a missing, non-string or invalid `mode` is rejected; the mode is unchanged on any rejection. A successful switch emits an `output_mode` event with `{mode}`. Every rejected toolkit command (`output_mode`, `tag`, `draft.*`) emits a `command_error` event with `{name, message}` so clients and the `cues` plugin can react; like `session-toggle` and `tag`, `output_mode` emits no generic `command` event or output op.

A status reply has:

```json
{
  "ok": true,
  "state": "recording",
  "tag": "prose",
  "input_level": 0.123,
  "output_mode": "stream",
  "display": {
    "myplugin.mode": {"type": "badge", "text": "prose"}
  }
}
```

In `output_mode = "draft"` status replies also include a `draft` object:

```json
"draft": {"text": "hello world\n\n", "preview": "and this is", "tentative": " a test"}
```

`text` is the formatted finalized draft text, `preview` is the formatted corrected committed text of the in-progress segment, and `tentative` is the remaining tentative tail (empty while idle or when nothing is drafting). The field is present whenever the current `output_mode` is `draft` (including after a live switch) and is not part of the display store. A `session-toggle` stop writes any pending draft as an append output op and clears it.

`state` is `"idle"` or `"recording"`. Capture, STT or plugin failures stop an active session and report `idle` with an `error` event; an `stt-final` text-divergence error emits the `error` event while the session stays `recording`. `tag` is the active opaque tag string or `null`, `input_level` is the smoothed input level (0–1, three decimals) and 0 while idle, `output_mode` is the current mode (`stream`, `segment` or `draft`), and `display` matches the `display` reply's `items`.

While the daemon holds an error from a failed or interrupted recording, successful status/query replies include a transient `"error": "<message>"` field. The plugin `status()` snapshot exposes the same field. It stays until the next recording starts, then clears; a daemon restart also clears it. Failed replies keep their own `error` message.

### Display items

Plugins publish named items through the Lua host (`sttpipe.display(name, item)`). The toolkit namespaces each key as `<plugin>.<name>`; plugin and item names are 1 to 64 ASCII letters, digits, `_` or `-` and cannot contain `.`. Publishing the same name replaces the item; publishing `nil` removes it. Only the owning plugin can write or clear its namespace. Invalid names and item shapes are rejected with a Lua error (which disables the calling plugin role if raised from a callback).

Supported item primitives (extra fields are rejected):

| `type` | Additional fields | Meaning |
|---|---|---|
| `text` | `text` (string) | Plain text line. |
| `value` | `value` (string, number or boolean) | Named numeric/text value. |
| `badge` | `text` (string) | Short status label. |
| `meter` | `value` (number in `0..=1`) | Bar meter value. |

Example: `{"type":"meter","value":0.5}`.

Lifecycle rules: plugin items are cleared for the owning plugin when that plugin role disables (callback error or action validation failure). All plugin items are also cleared on each session transition (start, stop, failure) before the corresponding lifecycle event is delivered, so a plugin may publish fresh items from its `session_start`, `session_stop` or `error` handler. Items are not persisted across daemon restarts. Plugin names are validated against the same identifier rules when plugins load, so an invalid plugin name fails loading instead of failing later at publish.

## Subscriptions

Request `{"cmd":"subscribe"}` for all streams, or pass `"topics"` containing any subset of `"events"`, `"tokens"`, `"output"` and `"display"`. Unknown topics are rejected with `{"ok":false,"error":"unknown subscribe topic: <topic>"}`. The acknowledgement lists the selected topics in canonical order:

```json
{"ok":true,"topics":["events","tokens","output","display"]}
```

After the acknowledgement the server sends selected messages as they occur until the client disconnects. Further request lines sent on that connection are read and ignored; there is no replay and no resubscribe on the same connection. Reconnect and re-query `status`/`timeline`/`display` for current state. A subscribe connection must stay open in both directions: the server detects disconnect by reading from its end, so a client that half-closes its write side (for example `shutdown(SHUT_WR)`) after sending `subscribe` is treated as disconnected and the subscription ends.

### Stream messages

Every stream message has a `"type"` field selecting its shape.

**Event** (`type: "event"`): a timeline event recorded at a sample. It deliberately omits the full `timeline` snapshot included in plugin callbacks; query `timeline` for the full record.

```json
{
  "type": "event",
  "name": "tag",
  "at_sample": 16000,
  "at_ms": 1000.0,
  "state": "recording",
  "tag": "thought",
  "data": {"name": "thought"}
}
```

`name`, `at_sample`, `at_ms` (`at_sample / 16`, 16 kHz samples), `state`, `tag` (`string` or `null`) and `data` (object) match the toolkit event. Plugin-emitted generic events use the same shape with the plugin-chosen name and data.

**Token** (`type: "token"`): an original STT token recorded in the timeline, with sample timings.

```json
{
  "type": "token",
  "text": "hi",
  "segment": 1,
  "tag": "thought",
  "t0_sample": 8000,
  "t1_sample": 16000,
  "t0_ms": 500.0,
  "t1_ms": 1000.0
}
```

`tag` and the sample/millisecond timing fields may be `null`.

**Output operation** (`type: "output"`): an emitted output operation, with the same `op` fields as the toolkit ledger:

```json
{"type":"output","op":"append","segment":0,"text":"hello"}
{"type":"output","op":"replace","segment":0,"count":2,"text":"lo"}
{"type":"output","op":"command","name":"marker","args":{}}
```

`append` omits `segment` when it is not associated with one. `replace` always has `segment`. `command` carries the plugin command name and argument object.

## Backpressure and slow clients

Subscription delivery is best-effort and must never delay dictation, capture, STT or plugin workers. A publish constructs one `Value` message, shares it by reference count (`Arc`) across selected subscribers, and takes the broadcaster's subscriber-list lock briefly plus each selected subscriber's queue lock briefly to enqueue a handle. It never performs socket I/O or waits on a client; JSON serialization and socket writes happen on the subscriber's own connection thread.

Each subscriber has a bounded outbound queue (default capacity 256 messages). Events, tokens and outputs are enqueued when selected by the subscriber's topics. If a subscriber's queue is full because it is not reading, the toolkit clears and drops that subscriber and closes its connection; publishing continues immediately for everyone else. A subscription socket write that stalls longer than 250 ms is also treated as a failed client and closed. There is no infinite buffering, no blocking write on publish, and no per-subscriber replay. The broadcaster never waits on a subscriber's socket or queue, so a slow or stalled client cannot delay dictation, capture, STT or plugin workers.

## Example session

```text
-> {"cmd":"status"}
<- {"ok":true,"state":"idle","tag":null,"input_level":0.0,"display":{}}
-> {"cmd":"subscribe","topics":["events","output"]}
<- {"ok":true,"topics":["events","output"]}
<- {"type":"event","name":"session_start","at_sample":0,"at_ms":0.0,"state":"recording","tag":"prose","data":{"tag":"prose"}}
<- {"type":"output","op":"append","segment":0,"text":"hello"}
<- {"type":"event","name":"tag","at_sample":16000,"at_ms":1000.0,"state":"recording","tag":"thought","data":{"name":"thought"}}
```
