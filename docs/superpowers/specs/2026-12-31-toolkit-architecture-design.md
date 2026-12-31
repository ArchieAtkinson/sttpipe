# voice-bridge toolkit architecture — design

Status: agreed decisions recorded in the toolkit architecture rewrite plan, 2026-12-31. Normative for the rewrite; implementation sequence and task details live in `docs/superpowers/plans/2026-12-31-toolkit-architecture.md`.

## Intent and why

voice-bridge should be reusable infrastructure for tagged dictation, not one program with dictation policy wired through it. Today core knows about tags, segments, markers, formatting, the output ledger, plugin roles, commands, silence and the overlay view. That makes every new policy a native change and leaves no stable surface for external tooling.

The rewrite separates responsibilities along what can be built reliably outside the process. A narrow native **core** turns audio into live text samples and errors. A native **toolkit** owns the stateful dictation model and extension host that Lua cannot implement reliably. Bundled **Lua plugins** supply every policy choice. Standalone **clients** drive the toolkit and observe it over the socket.

The default Helix dictation experience must not change for users, and the bundled defaults must keep working in every implementation phase.

## Goals

- Core handles audio capture, the STT worker, committed/tentative tokens with `t0`/`t1` sample timestamps, the sample clock, session state, raw audio level and errors. Core has no tags, segments, formatting, output ledger, plugins or views.
- Toolkit sits above core and owns segments, barriers, opaque tag labelling of audio, the output ledger and live diff/edit barriers, the event timeline, command dispatch, the plugin host (roles, workers, jobs and messaging), the socket server, CLI transport, configuration and display state for the overlay. Dictation stays built in because its synchronisation is core to the product.
- Tag labelling is an audio primitive. The toolkit labels the current capture position; a change at a sample starts a new stretch and records the label in the timeline. The toolkit attaches no meaning to a tag, sets no default tag and resets nothing. Formatting, cues, hooks, the default `prose` tag, the `prose` reset and `end-paragraph` are all plugins.
- Every policy that is not required for synchronisation moves to a bundled plugin: default `prose` tag, paragraph reset and `end-paragraph` command, silence detection, markdown formatting, Helix typing, cue tones, hooks, spoken commands and pause.
- Plugins use Lua API version 2, where breaking contract changes are allowed. Sync formatter and transformer roles stay in-process Lua.
- The socket exposes control, queries and subscriptions for events, tokens and output ops. External asynchronous consumers are out of scope for this pass.
- Output emission policy is a toolkit setting named `stream_output` (replacing `live_typing`). Renderers, including read-only observers, are its consumers.
- Silence detection is a default plugin built from core's audio level and generic plugin-emitted timeline events. The `pause` plugin consumes those events.
- Plugin-emitted events are generic: named and sample-stamped. Special `silence` operations/events and special `marker` lifecycle assumptions are removed from the toolkit.
- CLI verbs are `serve [--overlay]`, `overlay`, `session-toggle`, `tag <name>`, `command <name> [key=value ...]` and `status`. `session-toggle` and `tag` remain toolkit commands; `end-paragraph` and `marker` leave the CLI and become plugin commands.
- The overlay is a standalone client, not part of the toolkit. It renders a fixed set of display items: state, tag, input level, keybind hints and plugin-published items. User configuration only selects items and their order.
- Documentation is rewritten to match the final CLI, configuration and extension surfaces.

## Non-goals

- An embeddable core library or a public Rust API.
- An HTTP or WebSocket bridge, or external async consumer registration over the socket.
- Overlay styling, script modules, click handling, or bars beyond the fixed item set.
- Audio plugins such as denoise or VAD, or sample-accurate spoken-command boundaries.
- Reimplementing capture, STT, segments or the output ledger inside plugins.

## Constraints

- Behavioural continuity for the default Helix dictation experience: markdown wrappers, marker log format `- [M<n>] YYYY-MM-DD HH:MM:SS [tag] — text` with `(no utterance)`, insert-mode typing and coalescing, and edit-barrier safety.
- An error in one plugin disables only that plugin; dictation and typing keep working where safe.
- Plugin callbacks and socket clients never block capture or STT.
- The default bundled experience keeps working in every phase; no task leaves the tree broken.

## Architecture and layers

```
pw-record / capture ─→ voice-bridge-core ─→ tokens, clock, level, session, errors
                                             │
                       voice-bridge-toolkit ─┘
                       segments, barriers, opaque tags, output ledger, timeline,
                       commands, plugin host, socket server, config, display state
                              │                         │
                    bundled Lua plugins        clients: CLI, overlay
                    (policy, formatting,       (control, queries, subscriptions)
                     typing, cues, hooks…)
```

| Crate | Responsibility |
|---|---|
| `voice-bridge-core` | Capture, STT worker, token stream with sample timestamps, base sample clock, session lifecycle, raw audio level, errors. Not an embeddable library; no external stability guarantee. |
| `voice-bridge-toolkit` | Dictation model and extension host: segments, barriers, opaque tag labels, output ledger and edit barriers, timeline and events, generic commands and boundary, plugin host, socket server, configuration, display state. |
| `voice-bridge` | Binary, CLI transport and overlay client. |
| `stt-worker` | STT process protocol around transcribe.cpp, unchanged in role. |

The toolkit may depend on core; core must not depend on toolkit concepts. Core must not regain `Tag`, segment, ledger, command or event-policy types during the move.

## Tag and audio model

A tag is an opaque non-empty label attached to a stretch of captured audio. Labelling is a toolkit primitive: the label applies from the current capture sample onward, and the change is recorded at that sample in the timeline. The toolkit has no default tag and no reset rule.

Audio is divided into segments by barriers recorded at the number of captured samples at the moment a command applies. A segment carries the tag active for its audio. What a barrier does — inline separation, paragraph separation, the next tag, actions after it, marker insertion — is policy supplied by plugins through a generic boundary operation, not hard-coded by the toolkit.

With the bundled defaults loaded, the resulting behaviour matches the current application: `prose` is the starting tag, `end-paragraph` closes the segment with a paragraph break and continues in `prose`, and a stopped session returns to `prose`. With `plugins = []`, dictation is plain text with no default tag or reset policy.

## Event and command model

**Commands** are named operations with a string name and an argument map. Control arrives over the socket or CLI (`command <name> [key=value ...]`), from plugin actions, and from other plugins. The toolkit handles `session-toggle` and `tag` itself as part of the session model. Plugin-declared commands, including `end-paragraph` and `marker`, are dispatched to matching plugin `on_command` handlers. A command that asks for a boundary uses the generic boundary operation at the current sample.

**Events** are named, sample-stamped records in the single timeline and are delivered to subscribing plugins, hooks and socket subscribers. Lifecycle events remain toolkit-owned (session start/stop, segment final, command, tag, error). Plugin-emitted events are generic: a plugin chooses a name and payload, the toolkit records them at the current sample and forwards them. The toolkit does not special-case a `silence` event/operation or impose a `marker` lifecycle; those are conventions of the bundled plugins.

The default silence plugin derives stretches from core's raw audio level and emits generic events; the `pause` plugin reacts to those events to trigger its configured command. Hooks are a default plugin using configured subprocesses and generic events, not a toolkit feature.

## Extension surfaces

### Lua plugin API v2

Bundled and user plugins are Lua 5.4 running in-process under the toolkit's plugin host. The host owns roles, per-role VMs, serial worker queues, jobs, the per-plugin message bus and failure isolation. Sync formatter and transformer roles remain in-process Lua callbacks. An error disables only the affected plugin (or role VM) with its data dropped; capture, STT, output and other plugins continue where safe. No plugin callback may block capture or STT.

The v2 contract is a breaking revision of the current API (`api_version = 2`). It exposes the toolkit primitives — configuration, current state/timeline, generic commands and events, actions including the generic boundary, output operations, tokens with optional sample times, and async subprocess jobs — without dictation policy or marker/silence special cases. Exact module functions, role callbacks, action and event payloads are specified in the rewritten `docs/api.md`; the implementation must satisfy the goals and review constraints here.

### Socket protocol

The toolkit owns a local socket server for the CLI, overlay and other local clients. It exposes:

- **Control:** the same command/session operations the CLI uses.
- **Queries:** state, tag, input level and display state.
- **Subscriptions:** events, tokens and output operations.

Subscription delivery is best-effort with respect to dictation: a slow or stalled subscriber must never delay capture, STT, typing or plugin workers. External asynchronous consumer registration and network transports are not part of this pass. The wire protocol is specified in `docs/protocol.md`.

## Display items and overlay

The toolkit publishes display state for a fixed set of items:

- session state
- active tag
- input level
- keybind hints
- plugin-published items

Plugins publish their own items through the plugin host; the toolkit owns transport and ordering. User configuration only chooses which items appear and their order. There is no stylesheet, script module, click handling or free-form bar surface in this pass.

The overlay is a standalone client that reads display items over the socket. It is read-only, never a toolkit dependency, and its failure or absence cannot affect dictation. `voice-bridge overlay` runs it directly; `serve --overlay` starts it alongside the daemon and stops it with the daemon. The toolkit still provides display state with no overlay running.

## Documentation plan

- `README.md` becomes the user guide: setup, configuration, CLI, default plugins and overlay.
- `docs/api.md` becomes the Lua plugin contract for API v2.
- `docs/protocol.md` defines the socket protocol: control, queries and subscriptions.
- `docs/architecture.md` states the layers, responsibilities and crate map.
- Rewritten docs use the final CLI verbs, the `stream_output` setting and the final plugin/event/command names.

## Review focus

- Core regains no dictation concepts: no `Tag`, segment, ledger, command or event-policy types in `voice-bridge-core`.
- Tag labelling has no default. Default plugins set `prose` at session start so behaviour matches today with defaults loaded, and plain text with `plugins = []`.
- Output ledger invariants survive the crate split: prefix-monotonic formatters, no deletion of typed text, and barriers on closed segments, separators and boundaries.
- Socket subscription backpressure never delays dictation.
- Generic events and plugin display items cannot deadlock or stall a plugin worker.
- Rewritten docs match the final CLI, configuration names and plugin API.

## Left to the builder

The decisions above fix layer ownership and surfaces, not internal mechanics. The implementation tasks decide:

- Module boundaries, type names and threading/channel structure inside each crate; queue sizes and the concrete non-blocking callback and subscription policies.
- Exact Lua API v2 signatures, role names, action/event payload schemas, validation rules and the plugin-publishing mechanism for display items.
- Exact socket framing, request/response and subscription semantics, and how CLI verbs map onto them.
- The decomposition and names of the bundled default plugins, including how default `prose`, the `prose` reset and `end-paragraph` are expressed, how silence detection emits events that `pause` consumes, and how existing markdown, Helix, cues, hooks, commands and marker behaviour move.
- The `stream_output` setting's exact semantics and any handling of the old `live_typing` key during migration.
- The display item schema and rendering implementation in the standalone overlay client.
- Characterisation tests and their migration so behaviour does not drift when policy moves from core into default plugins.
