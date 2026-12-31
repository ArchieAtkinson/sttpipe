# voice-bridge socket protocol (v2)

This is the wire reference for the toolkit's local Unix socket. It matches plugin API version 2: control and query requests return one reply, and `subscribe` turns a connection into a best-effort stream of events, tokens and output operations.

## Transport and framing

The toolkit listens on the configured `socket_path` Unix stream socket, created with mode `0600`. The wire format is newline-delimited UTF-8 JSON: every request, reply and stream message is one JSON object followed by `\n`. Clients may send more than one request on a connection; ordinary requests are handled one at a time and replies arrive in request order. A connection used for `subscribe` becomes a one-way stream until either side disconnects.

Malformed JSON lines receive `{"ok":false,"error":"<parse error>"}`. Unknown commands receive `{"ok":false,"error":"unknown command: <name>"}`. A failed command or query replies with `"ok": false` and an `"error"` string. Error replies do not include `state` or other status fields unless a command failed after building a status reply.

## Control and query requests

| Request | Fields | Reply |
|---|---|---|
| `status` | `{"cmd":"status"}` | Status reply (below). |
| `timeline` | `{"cmd":"timeline"}` | `{"ok":true,"events":[...],"tokens":[...]}` using the same shapes as the event/token stream messages. |
| `display` | `{"cmd":"display"}` | `{"ok":true,"items":{...}}`: plugin-published display items only. |
| `session-toggle` | `{"cmd":"session-toggle"}` | Status reply. |
| `tag` | `{"cmd":"tag","tag":"<name>"}` | Status reply. An empty tag is rejected. |
| `command` | `{"cmd":"command","name":"<name>","args":{...}}` | Status reply. `name` is required and non-empty; `args` is optional and must be an object when present. Toolkit commands include `session-toggle` and `tag` (`args.name`); all other names are forwarded to plugins. |
| `subscribe` | `{"cmd":"subscribe","topics":["events","tokens","output"]}` | `{"ok":true,"topics":[...]}` acknowledgement, then stream messages. |

A status reply has:

```json
{
  "ok": true,
  "state": "recording",
  "tag": "prose",
  "input_level": 0.123,
  "display": {
    "cues.active": {"type": "badge", "text": "prose"}
  }
}
```

`state` is `"idle"` or `"recording"`. `tag` is the active opaque tag string or `null` when no tag is active. `input_level` is the current raw input level rounded to three decimals (0 while idle). `display` is the same map as the `display` reply's `items`.

### Display items

Plugins publish named items through the Lua host (`voice_bridge.display(name, item)`). The toolkit namespaces each key as `<plugin>.<name>`; plugin and item names are 1 to 64 ASCII letters, digits, `_` or `-` and cannot contain `.`. Publishing the same name replaces the item; publishing `nil` removes it. Only the owning plugin can write or clear its namespace.

Supported item primitives:

| `type` | Additional fields | Meaning |
|---|---|---|
| `text` | `text` (string) | Plain text line. |
| `value` | `value` (string, number or boolean) | Named numeric/text value. |
| `badge` | `text` (string) | Short status label. |
| `meter` | `value` (number in `0..=1`) | Bar meter value. |

Example: `{"type":"meter","value":0.5}`.

Lifecycle rules: plugin items are cleared for the owning plugin when that plugin role disables (callback error or action validation failure). All plugin items are also cleared on each session transition (start, stop, failure) before the corresponding lifecycle event is delivered, so a plugin may publish fresh items from its `session_start`, `session_stop` or `error` handler. Items are not persisted across daemon restarts.

## Subscriptions

Request `{"cmd":"subscribe"}` for all streams, or pass `"topics"` containing any subset of `"events"`, `"tokens"` and `"output"`. Unknown topics are rejected with `{"ok":false,"error":"unknown subscribe topic: <topic>"}`. The acknowledgement lists the selected topics in canonical order:

```json
{"ok":true,"topics":["events","tokens","output"]}
```

After the acknowledgement the server sends selected messages as they occur until the client disconnects. There is no replay and no resubscribe on the same connection; reconnect and re-query `status`/`timeline`/`display` for current state.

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

Subscription delivery is best-effort and must never delay dictation, capture, STT or plugin workers. Publishing takes only the subscriber's queue lock briefly and never performs socket I/O on the dictation path.

Each subscriber has a bounded outbound queue (default capacity 256 messages). Events, tokens and outputs are copied into the queue when selected by the subscriber's topics. If a subscriber's queue is full because it is not reading, the toolkit clears and drops that subscriber and closes its connection; publishing continues immediately for everyone else. A subscription socket write that stalls longer than 250 ms is also treated as a failed client and closed. There is no infinite buffering, no blocking write on publish, and no per-subscriber replay.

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
