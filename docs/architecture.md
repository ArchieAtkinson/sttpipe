# sttpipe architecture

sttpipe is split into a narrow native **core**, a **dictation** model crate, a **plugin** host crate, a thin **toolkit** server/wiring crate, a pure **overlay** crate, a wire **protocol** crate, bundled **Lua plugins**, and the **clients** in the binary. Core turns microphone audio into live text samples and errors; dictation owns the stateful model; plugins supply policy; the toolkit wires them to the socket server; clients drive and observe the daemon over that socket. The design record is [docs/superpowers/specs/2026-12-31-toolkit-architecture-design.md](superpowers/specs/2026-12-31-toolkit-architecture-design.md).

## Layers

```
pw-record / capture ─→ sttpipe-core ─→ tokens, clock, level, session, errors
                              │
                    sttpipe-dictation ─→ segments, barriers, opaque tags,
                              │           output ledger, timeline, commands,
                              │           display store, pipeline
                 ┌────────────┼─────────────┐
          sttpipe-plugin   sttpipe-toolkit  sttpipe-overlay
          (Lua host)       (socket server,  (pure model, layout,
                            config, wiring)  drawing, drag)
                 └────────────┼─────────────┘
                       sttpipe binary: CLI + Wayland layer-shell overlay
              sttpipe-protocol: wire types + client transport (no daemon deps)
```

- **Core (`sttpipe-core`)** does audio capture, the STT worker process, committed/tentative tokens with `t0`/`t1` sample timestamps, the session-relative sample clock, session state, raw audio level and errors. It has no tags, segments, formatting, output ledger, plugins, commands, timeline or views. It is not an embeddable library and carries no public stability promise.
- **Protocol (`sttpipe-protocol`)** holds the wire vocabulary shared by daemon and clients: display primitives, overlay config/items, and the socket client transport. It depends only on serde/serde_json, so clients never link the Lua host or toolkit.
- **Dictation (`sttpipe-dictation`)** owns the dictation model: segments, barriers, opaque tag labelling of audio, the output ledger and edit barriers, the event timeline, command/action dispatch, the draft model, the text pipeline and the display store. Dictation stays built in because its synchronisation (live prefix, final edits, barriers, sample timing) is core to the product and cannot be implemented reliably inside a Lua plugin.
- **Plugin (`sttpipe-plugin`)** is the Lua extension host: roles, per-role VMs, serial workers, jobs, message bus, formatting/transform adapters, plugin loading/validation and process execution. It has no knowledge of the socket server or configuration.
- **Toolkit (`sttpipe-toolkit`)** is the thin layer that wires dictation, plugin host and core together and owns the socket server, subscriptions, configuration loading and daemon wiring.
- **Overlay (`sttpipe-overlay`)** is the pure overlay client library: snapshot model, animation, layout, drag/position state and tiny-skia/fontdue drawing. The binary adds only the Wayland layer-shell surface and event loop on top of it.
- **Plugins (`plugins/*.lua`)** supply every policy choice that is not required for synchronisation: the default `prose` tag and its reset, `end-paragraph`, markdown formatting, Helix typing, cue tones, hooks, spoken commands, silence detection and pause. Bundled plugins are embedded in the binary; a file under `plugin_dir` with the same name overrides the embedded one. Plugins run as Lua 5.4 under the plugin host.
- **Clients** are the CLI (`sttpipe` subcommands) and the overlay (`sttpipe overlay`). Both are standalone processes that talk to the daemon through the socket protocol and never own daemon state. The overlay is read-only and its failure or absence cannot affect dictation; the daemon still serves display state with no overlay running.

## Native only what a plugin cannot do

The boundary between native code and plugins is deliberate: if something can be built reliably as a Lua plugin, it belongs in a plugin, not in the toolkit or core. Native code keeps only the primitives plugins cannot provide safely or sample-accurately:

- Capture, the STT worker process, token timing in samples and the sample clock.
- Segments, barriers and opaque tag labels of audio positions.
- The output ledger, live prefix diffing, edit barriers and the never-delete-typed-text guarantee.
- The ordered timeline, event routing and session generations.
- The plugin host itself (role VMs, serial worker queues, jobs, messaging, failure isolation, display store, instruction budgets).
- The socket server, configuration loading, CLI transport and display-state storage.

Everything above that is policy and lives in plugins: formatting wrappers, the default `prose` tag and reset, `end-paragraph`, `marker` numbering/logging/jumplist typing, typing via `wtype`, cue tones, hooks, spoken-command parsing, silence detection and pause actions. Core must not regain `Tag`, segment, ledger, command or event-policy types, and the toolkit tries to avoid special-casing plugin conventions (for example, `silence` and `marker` are generic events/commands in plugins, not toolkit operations).

## Crate map

| Crate / path | Responsibility | Key modules |
|---|---|---|
| `native/sttpipe-core` | Audio capture, STT worker process, token stream with sample timestamps, base sample clock, session lifecycle, raw audio level, errors. | `engine/` (`mod.rs`, `session.rs`, `stream.rs`), `capture.rs` (`pw-record` and frame level), `stt.rs` (worker process protocol), `tokens.rs` |
| `native/sttpipe-protocol` | Wire types and client transport shared by daemon and clients; serde-only. | `display.rs` (`DisplayPrimitive`), `overlay.rs` (`OverlayConfig`, default items), `client.rs` (`send_command`) |
| `native/sttpipe-dictation` | Dictation model and shared vocabulary; no Lua, socket or config. | `dictation/` (`mod.rs`, `session.rs`, `engine_events.rs`, `draft.rs`, `actions.rs`, `commands.rs`, `emission.rs`), `display.rs`, `formatting.rs`, `output.rs` (ledger/edit barriers), `pipeline.rs` (transformers), `stream.rs`, `tag.rs`, `timeline.rs`, `tokens.rs` |
| `native/sttpipe-plugin` | Lua extension host: roles, workers, jobs, messaging, transforms, loading. | `host/` (`mod.rs`, `shared.rs`, `jobs.rs`, `lua.rs`, `process.rs`), `dispatch/` (`mod.rs`, `queue.rs`, `consumer.rs`, `dispatcher.rs`, `convert.rs`), `transform/` (`mod.rs`, `parse.rs`, `token.rs`, `transformer.rs`), `loader/` (`mod.rs`, `source.rs`, `roles.rs`, `validate.rs`), `format.rs` |
| `native/sttpipe-toolkit` | Wiring, socket server, subscriptions and configuration loading. | `server/` (`mod.rs`, `broadcaster.rs`, `sink.rs`, `connection.rs`), `config/` (`mod.rs`, `env.rs`, `paths.rs`, `load.rs`), integration tests |
| `native/sttpipe-overlay` | Pure overlay client: model, animation, layout, drag/positions and drawing; no Wayland or Lua. | `model.rs`, `snapshot.rs`, `anim.rs`, `layout.rs`, `metrics.rs`, `drag.rs`, `position.rs`, `draft.rs`, `draw/` (`mod.rs`, `overlay.rs`, `shapes.rs`, `text.rs`, `items.rs`) |
| `native/sttpipe-worker` (`package sttpipe-worker`) | STT process protocol around transcribe.cpp. | `main.rs` |
| `native/sttpipe` | Binary, CLI transport and thin Wayland layer-shell overlay client. | `main.rs`, `cli/` (`mod.rs`, `args.rs`, `overlay_process.rs`, `client.rs`, `daemon.rs`, `serve.rs`), `overlay/wayland/` (`mod.rs`, `events.rs`) |
| `plugins/` | Bundled Lua plugins: `dictation`, `markdown`, `helix`, `hooks`, `cues`, `silence`, plus opt-in `commands` and `pause`. | embedded via `native/sttpipe-plugin/src/loader/` |

Dependency direction is `sttpipe-core` and `sttpipe-protocol` at the bottom; `sttpipe-dictation` depends on core and protocol; `sttpipe-plugin` and `sttpipe-toolkit` build on dictation; `sttpipe-overlay` depends only on protocol plus drawing crates; `sttpipe` depends on toolkit, overlay, core and protocol. Core must not depend on dictation, plugin, toolkit or overlay concepts, and the overlay never depends on the toolkit or Lua. `sttpipe-worker` is a separate process spawned by the binary/core, not a library dependency.

## Data flow

1. **Start and capture.** `session-toggle` (direct or plugin-triggered) asks `CoreEngine` to start a session. Core starts `pw-record` (16 kHz mono f32le) and the STT worker (reused across sessions when healthy; restarted after a worker failure). Core emits engine events: session state, token updates (`committed`, `tentative`, timings in 16 kHz samples), raw audio levels with sample positions, and errors.
2. **Dictation model.** The toolkit consumes core events. It maps samples to segments, applies barriers and tag labels at the current capture sample, extracts committed tokens with optional sample times, and records the timeline (events and raw STT tokens). Tags are opaque: the toolkit has no default tag and resets nothing; with the bundled `dictation` plugin, `prose` is set at session start (unless a tag was explicitly chosen while idle) and restored after stop/error.
3. **Text pipeline.** Tokens pass through transformer plugins in `plugins` order (for example the opt-in `commands` plugin), then through a chain of formatter plugins keyed by the segment's tag (for example `markdown` for `thought`/`comment`), with a plain trimmed fallback. Formatters must be prefix-monotonic as raw text grows. The output ledger diffs formatted text against already-emitted text, enforces edit barriers and never deletes previously typed text; on formatter failure it degrades to appending raw deltas.
4. **Output emission.** `output_mode` selects how finalized output is handled: `"stream"` (default) emits committed extensions as segments grow; `"segment"` buffers tokens and emits the final text at segment end; `"draft"` processes tokens live like `"stream"` (so transformer commands, tags and boundaries apply mid-speech) but records finalized segments (tag, raw processed text, separator) and literal entries such as markers into the toolkit draft buffer instead of emitting output ops; status reports the formatted draft, processed committed preview and tentative tail under `draft`. Draft edits operate on finalized entries and the active segment's processed raw text; `draft.accept`/session stop emits the formatted draft as an idle append op and clears it, while `draft.discard`, `draft.undo` and the `draft.delete_*` commands edit it. Final prefix revisions replace raw text only when the segment had no transformer rewrites/actions. Formatters and transformers run in all modes. Emitted output ops (`append`, `replace`, `command`) are broadcast to socket subscribers and delivered to consumer plugins (for example `helix` types them, coalescing text runs and handling marker/jumplist commands on its serial worker).
5. **Events and commands.** Lifecycle and plugin-emitted generic events are recorded in the timeline and forwarded to consumer plugins, hooks and socket subscribers. Control commands arrive from CLI/socket, actions or hooks; the toolkit handles `session-toggle` and `tag` itself and routes other command names to consumers' `on_command` handlers. Plugin actions (append/edit, boundary, generic event, trigger/command) return from callbacks/consumer workers and are applied to the toolkit in session-generation order (job and cross-role message actions use their spawn-time or sender session).
6. **Display and clients.** Plugins publish or clear namespaced display items by calling `vb.display` directly from a role callback; this updates the toolkit's display store immediately and is not a returned action, so it is not queued or ordered with actions and is not filtered by session generation. The store clears items for a plugin when that role disables and clears all plugin items on session transitions. `status`, `timeline` and `display` queries return current state; `subscribe` streams best-effort events/tokens/output ops with bounded per-subscriber queues so slow clients never delay dictation. The overlay polls `status` and renders its selected items; built-in items are `state`, `tag` and `draft` (a multi-line block shown below the row while draft content exists), and plugin items are published through the display store (the default `silence` plugin publishes the `silence.speaking` light).

## Extension surfaces

- **Lua plugin API v2 (in-process, synchronous):** formatter, transformer and consumer roles; actions (`append`, `remove`, `replace`, `trigger`, `command`, `boundary`, `event`), output ops, generic events, plugin commands, per-plugin `plugin_config`, display items, async `spawn` jobs, per-plugin role message bus. Breaking contract changes require a new `api_version`; v2 is documented in [docs/api.md](api.md).
- **Bundled plugin configuration:** `plugins` and `plugin_dir` selection, top-level `[hooks]` and `[commands]`, and per-plugin `[plugin_config.<plugin>]` sections validated by each plugin.
- **Socket protocol v2 (out-of-process, local):** Unix socket control/query requests (`status`, `timeline`, `display`, `session-toggle`, `tag`, `command`) and `subscribe` streams for events, tokens and output ops, documented in [docs/protocol.md](protocol.md). External asynchronous consumer registration and HTTP/WebSocket transports are not part of this pass.
- **CLI and overlay:** `sttpipe serve [--overlay]`, `overlay`, `session-toggle`, `tag <name>`, `command <name> [key=value ...]`, `status`. Overlay configuration selects an item set and order via `overlay_items` (default `state`, `tag`, `silence.speaking`).

## Constraints

- Behavioural continuity for the default Helix dictation experience: markdown wrappers, marker log format `- [M<n>] YYYY-MM-DD HH:MM:SS [tag] — text` with `(no utterance)`, insert-mode typing and coalescing, and edit-barrier safety.
- An error in one plugin disables only that plugin (or role VM); capture, STT, output and other plugins keep working where safe.
- Plugin callbacks and socket clients never block capture or STT.
- The default bundled experience works with `plugins = ["dictation", "markdown", "helix", "hooks", "cues", "silence"]`; with `plugins = []` the toolkit produces plain untagged text with no default tag or reset policy.

## Non-goals

- An embeddable core library or a public Rust API.
- An HTTP or WebSocket bridge, or external asynchronous consumer registration over the socket.
- Overlay styling, script modules, click handling, or bars beyond the fixed item set.
- Audio plugins such as denoise or VAD, or sample-accurate spoken-command boundaries.
- Reimplementing capture, STT, segments or the output ledger inside plugins.
