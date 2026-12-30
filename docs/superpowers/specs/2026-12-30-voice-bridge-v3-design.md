# voice-bridge v3 — daemon-owned streaming dictation

Status: replaces the Handy-hook v2 design. Approved in conversation, 2026-12-30.

## Intent

Voice dictation into Helix should stream text while speaking, without stopping capture or reloading the model at tag and marker boundaries. voice-bridge owns the active session: it captures the microphone and runs a streaming GGUF through transcribe.cpp. The default live engine is Nemotron Speech Streaming English 0.6B in cache-aware mode (480 ms lookahead); Parakeet Unified remains available in buffered mode. Handy remains installed for ordinary dictation outside a voice-bridge session and is not called, hooked or restarted by the daemon.

No cloud service, spoken command mode, LLM or Helix keybind changes.

## Architecture

```
pw-record (16 kHz mono f32le) -> capture frames with sample positions
        -> Daemon (segment boundaries, typed prefix, wrapper state)
        -> stt worker (transcribe.cpp, cache-aware or buffered streaming)
        -> committed/tentative updates, final segment text
        -> wtype (insert preparation, formatted text, markers)
```

- **Worker:** `native/stt-worker`, a Rust binary linking transcribe-cpp 0.6.0. NDJSON on stdin/stdout. Commands: `begin(segment,left_ms,chunk_ms,right_ms)`, `audio(segment,base64 f32le)`, `end(segment)`, `shutdown`. Events: `ready`, `update(segment,committed,tentative)`, `final(segment,text)`, `error`. The worker serialises streams: one segment is begun, fed, finalised, then the next begins. It runs outside the daemon so native crashes do not take down the socket server.
- **Capture:** `pw-record --raw --format f32 --rate 16000 --channels 1 --latency 20ms [--target SRC] -`, framed at 80 ms with sample positions. PipeWire performs rate/format conversion.
- **Daemon:** starts capture at session start and keeps it running across segments. It sends audio to the worker up to the first barrier and buffers the rest. On `final`, it types the untyped suffix, closes the wrapper, applies the separator and marker, begins the next segment and feeds the buffered audio.
- **No fallback timers:** there is no Handy stop/hook/restart cycle and no late slot. Worker or capture failure ends the session.

## Segments and barriers

A **segment** is the audio between two barriers and has one tag. A **barrier** is recorded at the number of captured samples at command time (80 ms frame quantisation plus PipeWire latency).

| Command | Current segment ends with | Next segment |
|---|---|---|
| `tag X` | current tag, inline space | tag X |
| `end-paragraph` | current tag, `\n\n` | tag prose |
| `marker` | current tag, inline space, then `[Mn] ` | same tag |
| `session-toggle` while recording | current tag, `\n\n`; capture stops | none, idle, tag prose |

Segments with no body produce no text. A marker on an empty segment still writes `[Mn] ` and logs `(no utterance)`. Multiple queued boundaries produce possibly empty segments in order; tag/marker commands while a stop is pending are ignored. Marker and tag tones play when the key is pressed; the marker log is written when its segment finalises.

Tag and marker commands while idle behave as before: tag sets the next session's tag and cues; marker writes and logs immediately with `(no utterance)`.

## Streaming text and formatting

The worker's `committed` text is append-only; `tentative` is volatile and is never typed. With `live_typing = true`, the daemon keeps the last raw committed prefix fed to its `IncrementalFormatter` and types only the extension of each new committed snapshot. With `live_typing = false`, updates are ignored for typing and the whole final text is formatted at segment final.

`IncrementalFormatter` opens the tag wrapper at the first non-whitespace character, holds trailing whitespace and comment `-` ambiguity until resolved, closes at `finish`, and concatenates to exactly `format_block(text, tag)` for any split. The daemon adds the boundary separator (`" "` or `"\n\n"`) only when the formatter saw a body.

At `final`, if the final text starts with the already-fed raw prefix, the remaining suffix is fed and finished. If the final text revises the typed prefix, already-typed text is left alone, the current wrapper is closed, the error tone plays and the divergence is logged. Empty typed prefix accepts any final text.

## Formatting and markers

- prose → `body`
- thought → `*body*` with `*` escaped as `\*`
- comment → `<!-- body -->` with `--` → `- -`
- body is stripped; inline segments add one space, paragraph-ending segments add `\n\n`; empty body adds nothing.

Markers persist in `$XDG_STATE_HOME/voice-bridge/markers.md`, numbering from the highest existing `[Mn]`; entry format `- [M<n>] YYYY-MM-DD HH:MM:SS [<tag>] — <one-line text or (no utterance)>`. Marker steps are insert preparation, `[Mn] `, `Esc`, `Ctrl-s`, `i`. Insert preparation runs before the first typed text of a segment (and before every marker); later committed deltas in that segment are text-only steps with `Return` for newlines. An async typing worker keeps wtype off the capture/STT callback threads and coalesces queued text-only deltas while preserving order around markers and boundaries.

## Config and keys

Config keys: `socket_path`, `wtype_bin`, `key_delay_ms` (25), `player_cmd` (`["pw-play"]`), `cue_dir`, `markers_path`, `capture_bin` (`pw-record`), `capture_target` (unset), `stt_worker_bin`, `model_path` (Nemotron Speech Streaming English Q8), `stt_stream_mode` (`cache_aware`), `stt_att_right` (6), `stt_feed_ms` (160), `stt_backend` (`auto`), `stt_perf_log` (false), `stt_left_ms`/`stt_chunk_ms`/`stt_right_ms` (5600/1040/1040 for buffered Parakeet), `live_typing` (true). Niri binds and cue tones are unchanged: prose 660/90, comment 520/90, thought 440/120, marker 880/60, error 220/220.

## Removed from v2

`handy.py`, the transcription hook (install/run/pass-through), `handy_bin`, restart/empty-fallback/late-slot timers and their settings, and the `finishing` state. Hook files installed by old versions must be removed manually.

## Non-goals

Editing/repairing already-typed text, a marker picker UI, word-level revision in Helix, and changing Handy itself.

## Testing

Unit fakes cover formatter equivalence over every split, committed-only typing, final suffix reconciliation, prefix-revision policy, sample-accurate barriers with buffered audio, queued boundaries, empty segments, markers, errors and worker start failure. The STT client is tested against a fake NDJSON worker. Real-Helix PTY fixtures pin insert preparation, typed newlines and markers. Host smoke must cover the native worker/model, real `pw-record`, boundaries and `live_typing` stability.
