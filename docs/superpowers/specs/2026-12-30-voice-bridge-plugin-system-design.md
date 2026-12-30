# voice-bridge plugin system — design

Status: approved in conversation, 2026-12-30. Builds on the v3 daemon design.

## Intent

voice-bridge should be a small host service that owns microphone capture, streaming STT, segments/barriers, and one audio-sample timeline clock. Everything that transforms audio, transforms text, or talks to the editor is a plugin loaded without recompiling the host. The Helix integration becomes the first editor plugin and proves the interface is expressive enough for real scripting.

No cloud service, no plugin sandbox, no hot reload, no Helix keybind changes.

## Goals

- Text plugins can process the word-token stream, including holding one token to recognise a deterministic command word before it is typed.
- Audio plugins (denoise, VAD) are deferred to v2; the capture/segment seam stays clean enough to add them later.
- One unified token model replaces the "live vs not live" split as the centre of the design: the daemon always produces word tokens with timing; `live_typing` is only an output policy (emit as committed, or hold until segment final).
- Plugins and hook scripts can append text, remove/replace trailing typed text, trigger session commands, and send editor-specific commands.
- Every input event, segment boundary, and token shares one sample clock, so scripts can correlate a key press with the audio position and the words spoken around it.
- The Helix-specific code (insert preparation, typing, marker typing and jumplist, backspace deletion) moves out of the daemon into an editor plugin.

## Non-goals and anti-goals

- In-process sandboxing: Python plugins are trusted code.
- Editing closed segments, segment separators, closed tag wrappers, or markers in v1; these are edit barriers.
- Cross-plugin dependency management, plugin hot reload, versioned plugin API.
- Repairing revisions by the STT model beyond the existing prefix-revision policy.
- Changing the CLI commands, Niri binds, cue tones, or marker log format.

## Architecture

```
capture frames ──→ segment buffer ──→ STT worker ──→ token stream
                                                         │
                        timeline (samples) ←── input events    text plugins
                                                                 │
                                                           formatter
                                                                 │
                               hooks/scripts/plugins ──→ output ledger ──→ editor plugin
```

Audio plugins are a v2 stage inserted between capture frames and the segment buffer.

The daemon is split into focused modules: plugin interfaces and registry, token/text pipeline, output ledger and actions, hook runner, timeline, and the built-in Helix editor plugin. Existing behaviour (segment barriers, wrappers, marker log, cues, error handling) is preserved.

## Plugin model

In-process Python plugins loaded from a configured plugin directory or importable module name, listed in config in order. Each plugin registers for one or more stages. In v1 plugin instances are process-lifetime: text plugins and the editor plugin are created once at load time and are not reset per session, so state they keep persists across sessions.

Failure isolation: an exception or invalid return from a plugin is logged, the plugin is disabled until the daemon restarts, and its input passes through unchanged. It must not stop capture, STT, or the daemon.

### Audio plugins (v2)

Deferred. When added they will run on 80 ms 16 kHz mono f32le frames before the segment buffer, sample-preserving: `process(frame) -> frame` must return the same number of samples. They may replace or gate samples and may attach a speech flag (for VAD). They may not insert or delete samples; barriers and token times are sample-indexed.

### Token stream and text plugins

The daemon emits word tokens. A token has `text`, `t0_sample`/`t1_sample` (relative to session start, optional when STT timing is unavailable), `segment`, `tag`, and a committed marker. Token text is whatever exact committed text delta is ready to type; the daemon aligns each word against the STT worker's snapshot token rows to attach sample times.

A text plugin is a transducer over tokens:

- `feed(token) -> list[Token]` — return zero or more tokens (drop, hold, rewrite, split, emit extra).
- `flush() -> list[Token]` — called at segment final, in pipeline order.

Holding one token and consuming it with the next is how a deterministic command parser recognises a command word without typing it. Text plugins may also return actions. On segment final, the daemon flushes every text plugin in order.

`live_typing = false` does not change the token stream; it only makes the output policy hold tokens until final instead of emitting each committed token immediately.

### Editor plugin

Receives abstract, ordered output operations and turns them into physical operations:

- insert text / newline
- delete the last N output characters
- marker presentation and editor command hooks

The editor plugin may also receive custom `command` actions from scripts (for example Helix jumplist or opening a buffer). The Helix plugin owns insert preparation (`Esc Esc i`), `wtype` typing with Return for newlines, marker typing plus `Ctrl-s` jumplist, and Backspace deletion.

## Output ledger and edits

The daemon keeps a ledger of every character it has typed this session, with snapshots per committed token: segment, tag, raw segment text, formatter state, and emitted formatted output. Plugins and hooks issue logical actions, not keystrokes:

- `append(text)` — formatted through the normal tag formatter and typed.
- `remove(n)` / `replace(n, text)` — apply to the trailing output of the open segment. The daemon rewinds the formatter to the snapshot before the affected source tokens, tells the editor plugin to delete the old formatted suffix, and re-emits formatted text for the corrected content.
- `trigger` — run a session command (`tag`, `marker`, `end-paragraph`, `session-toggle`) at the current capture sample.
- `command` — dispatch a custom named command to the editor plugin with arguments.

Edit barriers in v1: closed segments, segment separators, closed tag wrappers, and markers. Removing across them would mean reflowing already-typed wrappers/separators and updating marker logs, which is out of scope. Removing or replacing trailing text within the open segment is supported, including across tokens and tag-wrapper characters inside that segment.

Actions are queued in order with pending typing, so a script's append/remove lands after text already queued for typing and before text queued later.

## Timeline, hooks, and scripts

One clock: capture samples at 16 kHz, with millisecond values derived for display. Input commands already record the capture sample (`_captured_samples`); segment boundaries record `at_sample`; tokens get sample spans converted from STT token times relative to segment start. If STT does not provide token timestamps (for example a model family that only fills structural token rows), the token span is bounded by the audio progress metadata at commit time.

Hook scripts are one-shot subprocesses started on lifecycle events: `session_start`, `session_stop`, `segment_final`, and `input` (tag, marker, end-paragraph, session-toggle). A script receives a JSON event on stdin and prints JSON actions on stdout. The payload includes the event name, `at_sample`, state/tag, event-specific fields, and the session timeline (input events and tokens so far) so a script can look up what was being said around an input event. Actions use the same vocabulary as plugins. Triggers returned by a hook take effect at the current sample when the action is applied, never retroactively at the event's sample. Scripts run off the capture/STT threads; they are killed after a timeout; non-zero exit, timeout, or invalid JSON is logged and the session continues. Token-level hooks are not offered because they would spawn a process per word; token-level scripting is a text plugin.

## Config

Existing config keys are unchanged. New keys:

- `plugin_dir` — default `$XDG_CONFIG_HOME/voice-bridge/plugins`.
- `plugins` — ordered list of in-process plugin names, resolved as files in `plugin_dir` or importable modules.
- `editor` — editor plugin name, default `"helix"`.
- `hook_timeout_ms` — default `2000`.
- `[hooks]` table mapping event name to a list of script paths (tilde-expanded).

Example:

```toml
plugin_dir = "~/.config/voice-bridge/plugins"
plugins = ["denoise", "commands"]
editor = "helix"
hook_timeout_ms = 2000

[hooks]
segment_final = ["~/bin/notify"]
marker = ["~/bin/marker-script"]
```

## STT worker token timings

The native worker's NDJSON keeps the existing `committed`/`tentative`/`final` events for compatibility and formatting and adds `tokens` as a full snapshot of the stream's token rows on each update and final event. `transcribe_cpp::Stream::snapshot()` exposes tokens; each snapshot row has `text` and `t0_ms`/`t1_ms` when `timestamp_kind` is `Token` or `Word`, and null timestamps otherwise. Parakeet populates token times; whether the Nemotron cache-aware family fills real times is verified during implementation. The daemon splits committed text deltas into word tokens and aligns each word against the snapshot rows with a search cursor, so repeated words and tentative rows in the snapshot do not disturb timing; when rows or timestamps are missing it falls back to audio-progress bounds at commit time.

## Testing

- Token/text pipeline: token derivation, hold/release command parser, rewrite/drop, flush ordering, live_typing as output policy.
- Output ledger: append, remove, replace that rewinds formatter snapshots and emits delete+insert; edit-barrier rejection; action ordering against typing.
- Hooks: stdin payload contents and timeline correlation, stdout action parsing, timeout/non-zero/invalid JSON continuing the session, triggers at current sample.
- Config: plugin_dir/plugins/editor/hook_timeout_ms/hooks parsing and validation.
- Helix plugin: existing PTY integration tests pass through the plugin; new PTY test for backspace deletion and retyping inside a thought wrapper.
- Worker: fake NDJSON covers token rows; real-model check verifies Nemotron token timestamps, else fallback path is pinned by a unit test with no timestamps.

## What is left to the builder

Exact Python class/protocol names, action/event dataclass shapes, module layout, and the worker/binding change mechanics. The plan fixes those interfaces and the task order.
