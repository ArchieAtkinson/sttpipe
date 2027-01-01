# sttpipe design principles

This is a short record of the design rationale behind the architecture in [docs/architecture.md](architecture.md). The normative contracts live in [docs/api.md](api.md) and [docs/protocol.md](protocol.md).

## Boundary: native only what a plugin cannot do

sttpipe is meant to be reusable tagged-dictation infrastructure, not one program with a fixed policy hard-coded into it. Every policy that can be built reliably as a Lua plugin belongs in a plugin, so new behaviour does not require a native rebuild and plugins get a stable extension surface. Native code keeps only what needs sample accuracy, synchronisation or process isolation.

- **Core** turns audio into timed text samples and errors. It knows nothing about tags, segments, formatting, the output ledger, commands, plugins or the overlay, so capture and STT stay reusable and free of dictation policy.
- **Dictation stays native** because its guarantees are inherently coupled: live prefix diffing against already-emitted text, sample-positioned tags and barriers, edit barriers, session generations and ordered event/action application. Splitting that synchronisation across a Lua callback boundary would make correctness depend on plugin behaviour.
- **Tags are opaque labels on audio positions.** Labelling is an audio primitive: the active tag simply applies from the current capture sample onward, and the toolkit attaches no meaning and sets no default. Formatting, cues, wrappers and the default `prose` behaviour are plugin policy. With the bundled defaults loaded the user-visible behaviour is unchanged; with `plugins = []` the toolkit emits plain untagged text.
- **Barriers are processes at a capture sample.** Changing tag, a paragraph break, a marker or stopping cuts the audio stream into segments without stopping capture, so audio before the boundary belongs to the old segment and audio after it to the next one with no gap. What a boundary *means* (separator, next tag, actions) is plugin policy.
- **Capture never stops for editing.** Streaming STT keeps the session open across boundaries.

## Output safety

- **The output ledger never deletes already-typed text.** Formatters must be prefix-monotonic as raw text grows; the ledger diffs against what was emitted and treats closed segments, separators, closed wrappers and boundaries as edit barriers. If a formatter stops extending its prefix or fails, the segment degrades to appending remaining raw deltas and rejects further edits instead of risking corrupted editor state.
- **Streaming committed text only.** Tentative STT text is volatile and is never typed; only committed extensions are emitted. Because a final revision may contradict text already typed, `output_mode = "segment"` (type once at segment end) and `"draft"` (hold and edit before accepting) exist as safer choices for backends that revise final text.
- **Draft mode processes live but emits later.** Tokens still flow through transformers, tags and boundaries while speaking so spoken commands and tags take effect at the right moment, but finalized text is staged in a draft buffer that can be accepted, edited or discarded.

## Extensibility and isolation

- **Lua in-process for synchronous roles, serial workers for side effects.** Formatters and transformers must run synchronously per token/segment on the dictation path; consumers that type, run hooks or manage jobs each get their own serial worker and queue so slow typing or subprocesses never block capture, STT or other plugins. An error, bad return or instruction-budget overrun disables only the affected plugin role VM; its queued work and display items are dropped and the rest keep working.
- **Bundled plugins are embedded with an override path.** The binary remains self-contained and works with no plugin files on disk, while `<plugin_dir>/<name>.lua` lets a user replace any bundled plugin without rebuilding.
- **Generic events, commands and boundary operations.** The toolkit has no special `silence` or `marker` concepts: plugins emit named sample-stamped events, define named commands, and request generic boundaries and display items. This is why silence detection can be a plugin and why `pause` can react to it without toolkit changes.
- **Hooks are structured, not shell commands.** Hook command strings are split shell-style (no shell execution), receive one JSON event on stdin and return a JSON action list on stdout, with a timeout. That keeps hook behaviour predictable and reuses the same action vocabulary as plugins; failures are logged and ignored.

## Client and process boundaries

- **One local Unix socket protocol, best-effort subscriptions.** CLI, overlay and future local tools share control, query and subscription surfaces. Subscriptions are bounded per subscriber and dropped rather than applying backpressure, so a stalled observer can never delay dictation. There is deliberately no HTTP/WebSocket bridge in this design: the tool is single-user and local, and adding network transports would widen the trust boundary without serving dictation.
- **Overlay is a read-only standalone client.** It consumes display state over the socket and is never a daemon dependency; its absence or crash cannot affect dictation, and the daemon still maintains display state without it. User configuration only selects and orders items; styling, scripts and click handling are intentionally out of scope.
- **STT runs in a separate worker process.** The transcribe.cpp inference stack is isolated behind a small newline-delimited JSON protocol so worker crashes or model reloads do not take down the daemon, and capture/core stays independent of the inference runtime.
- **Marker logs persist across sessions.** The marker plugin owns numbering and the on-disk log so markers remain durable user notes across daemon restarts and sessions.
