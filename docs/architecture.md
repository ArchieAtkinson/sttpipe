# sttpipe architecture

sttpipe is split into a narrow native core, a dictation model crate, a Lua plugin host, a thin toolkit server, a pure overlay crate, a wire protocol crate, bundled Lua plugins, and the binary's clients. See [design.md](design.md) for the rationale.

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

Dependency direction is `sttpipe-core` and `sttpipe-protocol` at the bottom. `sttpipe-dictation` depends on core and protocol; `sttpipe-plugin` and `sttpipe-toolkit` build on dictation; `sttpipe-overlay` depends only on protocol plus drawing crates; `sttpipe` depends on toolkit, overlay, core and protocol. Core must not depend on dictation, plugin, toolkit or overlay concepts, and the overlay never depends on the toolkit or Lua. `sttpipe-worker` is a separate process spawned by the binary/core, not a library dependency.

## Native only what a plugin cannot do

If something can be built reliably as a Lua plugin, it belongs in a plugin. Native code keeps only primitives plugins cannot provide safely or sample-accurately:

- Capture, the STT worker process, token timing in samples and the sample clock.
- Segments, barriers and opaque tag labels of audio positions.
- The output ledger, live prefix diffing, edit barriers and the never-delete-typed-text guarantee.
- The ordered timeline, event routing and session generations.
- The plugin host (role VMs, serial worker queues, jobs, messaging, failure isolation, display store, instruction budgets).
- The socket server, configuration loading, CLI transport and display-state storage.

Everything else is plugin policy: formatting wrappers, the default `prose` tag and reset, `end-paragraph`, `marker` numbering/logging/jumplist typing, typing via `wtype`, cue tones, hooks, spoken-command parsing, silence detection and pause actions. Core must not regain `Tag`, segment, ledger, command or event-policy types.

## Crate map

| Crate / path | Responsibility |
|---|---|
| `native/sttpipe-core` | Audio capture, STT worker process, token stream with sample timestamps, base sample clock, session lifecycle, raw audio level, errors. |
| `native/sttpipe-protocol` | Wire types and client transport shared by daemon and clients; serde-only. |
| `native/sttpipe-dictation` | Dictation model and shared vocabulary: segments, barriers, tags, output ledger, draft model, text pipeline, timeline, commands, display store. No Lua, socket or config. |
| `native/sttpipe-plugin` | Lua extension host: roles, workers, jobs, messaging, transforms, loading, and daemon services (kv, clipboard, notify, timer, speech, typing). |
| `native/sttpipe-toolkit` | Wiring, socket server, subscriptions and configuration loading. |
| `native/sttpipe-overlay` | Pure overlay client: model, animation, layout, drag/positions and drawing; no Wayland or Lua. |
| `native/sttpipe-worker` | STT process protocol around transcribe.cpp. |
| `native/sttpipe` | Binary, CLI transport and thin Wayland layer-shell overlay client. |
| `plugins/` | Bundled Lua plugins: `dictation`, `markdown`, `helix`, `hooks`, `cues`, `silence`, plus opt-in `commands` and `pause`. |

## Data flow

1. **Start and capture.** `session-toggle` asks `CoreEngine` to start a session. Core starts `pw-record` (16 kHz mono f32le) and the STT worker (reused while healthy; restarted after failure) and emits session state, token updates (`committed`, `tentative`, timings in 16 kHz samples), raw levels and errors.
2. **Dictation model.** The toolkit maps samples to segments, applies barriers and tag labels at the current capture sample, records the timeline, and runs tokens through transformer plugins then formatter plugins keyed by the segment's tag, with a plain trimmed fallback.
3. **Output.** The output ledger diffs formatted text against already-emitted text, enforces edit barriers and never deletes typed text. `output_mode` selects `stream` (emit committed extensions as segments grow), `segment` (emit final text at segment end) or `draft` (process live, hold in the draft buffer until accepted). Output ops go to socket subscribers and consumer plugins such as `helix`, which types through `wtype` on its own worker.
4. **Events, commands and display.** Lifecycle and plugin events are recorded in the timeline and forwarded to consumers, hooks and subscribers. Commands arrive from the CLI, socket, actions or hooks; the toolkit handles `session-toggle` and `tag` itself and routes other names to consumers. Plugins publish display items through `vb.display`; `status`, `timeline` and `display` queries and `subscribe` streams expose current state. The overlay polls `status` and renders its configured items.

## Extension surfaces

- **Lua plugin API v2:** formatter, transformer and consumer roles; actions (`append`, `remove`, `replace`, `trigger`, `command`, `boundary`, `event`), output ops, generic events, plugin commands, `plugin_config`, display items, `spawn` jobs, a per-plugin role message bus, and declared `events`/`requires`. See [api.md](api.md).
- **Daemon services:** capabilities every plugin can call by name without depending on another plugin — `kv` (namespaced, persisted state), `clipboard`, `notify`, `timer`, `speech` and `typing`. Plugins cooperate through events, commands and the shared `kv` namespace, never by plugin identity.
- **Bundled plugin configuration:** `plugins`, `plugin_dir`, top-level `[hooks]` and `[commands]`, and per-plugin `[plugin_config.<plugin>]` sections.
- **Socket protocol v2:** Unix socket control/query requests and `subscribe` streams for events, tokens and output ops. See [protocol.md](protocol.md).
- **CLI and overlay:** `serve [--overlay]`, `overlay`, `leader`, `session-toggle`, `tag <name>`, `command <name> [key=value ...]`, `status`, plus `overlay_items`. The leader opens its own short-lived layer surface, queries `keybinds`, dispatches one bind and exits, independent of the persistent overlay.

## Constraints and non-goals

- Preserve the default Helix dictation behaviour: markdown wrappers, marker log format `- [M<n>] YYYY-MM-DD HH:MM:SS [tag] — text` with `(no utterance)`, insert-mode typing and coalescing, and edit-barrier safety.
- A plugin error disables only that plugin or role VM; capture, STT, output and other plugins keep working where safe.
- Plugin callbacks and socket clients never block capture or STT.
- Non-goals: an embeddable core library or public Rust API; HTTP/WebSocket bridges or external consumer registration; overlay styling, scripts, click handling or custom bars; audio plugins such as denoise or VAD; sample-accurate spoken-command boundaries.
