# sttpipe design principles

This is the rationale behind [architecture.md](architecture.md). The normative contracts are in [api.md](api.md) and [protocol.md](protocol.md).

## Native boundary

sttpipe is reusable tagged-dictation infrastructure, not a fixed policy hard-coded into one program. Everything that can be built reliably as a Lua plugin belongs in a plugin. Native code keeps only what needs sample accuracy, synchronisation or process isolation:

- **Core** turns audio into timed text samples and errors. It knows nothing about tags, segments, formatting, ledgers, commands, plugins or the overlay.
- **Dictation stays native** because live prefix diffing, sample-positioned tags and barriers, edit barriers, session generations and ordered action application are coupled guarantees that cannot safely be split across a Lua callback boundary.
- **Tags are opaque labels on audio positions.** The active tag applies from the current capture sample onward; the toolkit attaches no meaning and sets no default. Formatting, cues, wrappers and `prose` are plugin policy. With `plugins = []` the toolkit emits plain untagged text.
- **Barriers are processes at a capture sample.** Changing tag, a paragraph break, a marker or stopping cuts the audio stream into segments without stopping capture, so there is no gap.
- **Capture never stops for editing.** Streaming STT keeps the session open across boundaries.

## Output safety

- **Never delete already-typed text.** Formatters must extend their output as raw text grows. The ledger diffs against emitted text and treats closed segments, separators, wrappers and boundaries as edit barriers. If a formatter fails or stops extending its prefix, the segment degrades to appending raw deltas and rejects further edits.
- **Stream committed text only.** Tentative STT text is volatile and never typed. Because a final revision may contradict typed text, `output_mode = "segment"` and `"draft"` exist for backends that revise final text.
- **Draft mode processes live but emits later.** Tokens flow through transformers, tags and boundaries while speaking, but finalized text is staged in a draft buffer that can be accepted, edited or discarded.

## Extensibility and isolation

- **Synchronous Lua roles, serial workers for side effects.** Formatters and transformers run per token/segment on the dictation path. Consumers that type, run hooks or manage jobs get serial workers, so slow work never blocks capture, STT or other plugins. A callback error or instruction-budget overrun disables only the affected role VM.
- **Bundled plugins are embedded with an override path.** The binary works with no plugin files on disk; `<plugin_dir>/<name>.lua` replaces any bundled plugin without rebuilding.
- **Generic events, commands and boundaries.** The toolkit has no special `silence` or `marker` concepts: plugins emit sample-stamped events, define commands and request boundaries and display items.
- **Hooks are structured, not shell commands.** Hook strings are split shell-style, receive one JSON event on stdin and return a JSON action list on stdout, with a timeout. Failures are logged and ignored.

## Client and process boundaries

- **One local Unix socket, best-effort subscriptions.** Subscriptions are bounded per subscriber and dropped rather than applying backpressure, so a stalled observer cannot delay dictation. There is no HTTP/WebSocket bridge; the tool is single-user and local.
- **Overlay is a read-only client.** It consumes display state over the socket and is never a daemon dependency. Configuration only selects and orders items; styling, scripts and click handling are out of scope.
- **STT runs in a separate worker process.** transcribe.cpp sits behind a newline-delimited JSON protocol so worker crashes or model reloads do not take down the daemon.
- **Marker logs persist across sessions.** The marker plugin owns numbering and the on-disk log.
