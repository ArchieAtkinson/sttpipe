# voice-bridge v2 — Handy-only tagging design

Status: replaces the v1 Prose/Command design. Approved in conversation, 2026-12-30.

## Intent

Handy does all listening (capture, Live Preview, final transcription, paste). voice-bridge is a thin layer that interprets each finished utterance and injects markers. No own ASR model, no spoken command mode, no Helix key-macro editing.

## Core model

- **Chunk** = one Handy recording (utterance). **Paragraph** = one or more chunks joined until a paragraph boundary.
- **Tags** are sticky inline areas inside a paragraph: `prose` (default), `comment`, `thought`. You drop into a thought or comment and return to prose; the paragraph continues.
- Handy gives us only the finished text (no word timestamps), so a tag change is a **chunk boundary**: the tag key stops Handy, the chunk just spoken commits under the old tag inline, and Handy restarts under the new tag. Same for paragraph boundaries and stop.
- A **session** is a run of tagged dictation started with the talk key. The hook formats only while a session is active; otherwise Handy text passes through untouched.

## Transitions

State: `idle`, `recording`, `finishing`. State fields: current `tag`, the in-flight chunk's tag, whether the chunk ends a paragraph, the tag to start after commit (`restart_with`, or none), pending markers, timers.

| Event | State | Effect |
|---|---|---|
| `session-toggle` | idle | `handy.start()`, state=recording, play current tag cue |
| `session-toggle` | recording | stop Handy; chunk tag = current tag; paragraph-ending chunk; no restart; tag resets to prose |
| `session-toggle` | finishing | ignore |
| `end-paragraph` | recording | stop Handy; chunk tag = current tag; paragraph-ending chunk; restart after commit; tag resets to prose |
| `end-paragraph` | idle / finishing | ignore (never toggles Handy) |
| `tag X` | idle | set tag = X, play X cue; no Handy call |
| `tag X` | recording, X == tag | no-op |
| `tag X` | recording, X != tag | stop Handy; chunk tag = old tag; inline chunk (no blank line); restart after commit under X; current tag = X; play X cue |
| `tag X` | finishing | ignore |
| `commit(text)` (hook) | idle | return text unchanged |
| `commit(text)` | finishing | format with chunk tag and boundary; cancel finish timer; log pending markers; if restart tag set, schedule restart after `restart_delay_ms`; else state=idle |
| `commit(text)` | recording (Handy stopped by its own hotkey) | format with current tag as paragraph-ending; log pending markers; state=idle; tag resets to prose |
| restart timer fires | finishing | `handy.start()`, state=recording |
| empty fallback timer fires (no hook arrived) | finishing | assume empty chunk: move its tag/boundary/pending markers into a late slot, start the late-expiry timer at `late_hook_window_s`; if a restart tag is set, `handy.start()`, state=recording; else state=idle, tag=prose (no error cue) |
| late slot expiry | any | log the late slot's pending markers as `(no utterance)`, clear the late slot |
| `commit(text)` | idle or recording with a late slot | format with the late slot's tag/boundary, log its markers, return text, stay in the current state |
| new finish starts while a late slot exists | recording | flush the late slot (log its markers as `(no utterance)`) before starting the new chunk |
| exception in any command | any | cancel timers, flush late slot, log pending markers, try `handy.cancel()`, state=idle, tag=prose, play error cue, reply `ok: false` |

**Insert guard.** Before every non-empty `commit` reply (i.e. just before Handy pastes) and at the start of every `marker`, the daemon sends `C-q` via `wtype`. The Helix config maps `C-q` in normal and select mode to `insert_mode` and in insert mode to `no_op`, so the key is an idempotent "enter insert mode at the caret". Helix also inserts terminal bracketed paste literally in normal mode (verified on 25.07.1); Handy's Linux default `Shift+Insert` uses that path, while direct typing and our `wtype` marker do not.

**Fallback timing.** The finish timer uses `max(empty_restart_ms, 1.5 × last stop→hook latency)`. `serve` logs stop, hook-commit latency, restart and fallback events to stderr.

`hook` failures: the hook prints the original text if the daemon is unreachable or replies not-ok, so Handy pastes it unchanged.

## Formatting (`formatting.py`)

- Block per tag, body = `text.strip()`:
  - prose → `body`
  - thought → `*body*` with literal `*` in the body escaped as `\*`
  - comment → `<!-- body -->` with `--` sanitised to `- -`
- Chunk output: inline chunk → `block + " "`; paragraph-ending chunk → `block + "\n\n"`; empty body → `""`.
- Example: `I had an idea. *maybe move the opening.* <!-- check this fact. --> I'll continue.\n\n`

## Markers (`markers.py`)

- Marker numbers persist in the markers file (`$XDG_STATE_HOME/voice-bridge/markers.md`), continuing from the highest `[Mn]` present.
- Key action: send the `C-q` insert guard, inject `[Mn]` at the cursor with `wtype`, then `Escape`, `Ctrl-s` (save selection to Helix jumplist), `i` (re-enter insert at the same caret). Works from normal or insert mode with the Helix mapping; pinned by PTY fixtures.
- Entry: `- [M<n>] YYYY-MM-DD HH:MM:SS [<tag>] — <one-line text or (no utterance)>`. A marker pressed while recording/finishing is pending and logged when the chunk commits with that chunk's text and tag. Otherwise logged immediately with `(no utterance)`.

## Keys, cues, config

- Niri: `Mod+Alt+1/2/3` → `tag prose|comment|thought`; `Mod+Alt+V` → `session-toggle`; `Mod+Alt+Return` → `end-paragraph`; `Mod+Alt+M` → `marker`.
- Cue tones (Hz, ms): prose (660, 90), comment (520, 90), thought (440, 120), marker (880, 60), error (220, 220).
- Config (`~/.config/voice-bridge/config.toml`): `socket_path`, `handy_bin`, `wtype_bin`, `key_delay_ms` (25), `player_cmd` (`["pw-play"]`), `cue_dir`, `markers_path`, `restart_delay_ms` (150), `empty_restart_ms` (2500), `late_hook_window_s` (10.0).
- Helix config: `[keys.normal] C-q = "insert_mode"`, `[keys.select] C-q = "insert_mode"`, `[keys.insert] C-q = "no_op"`.
- Handy advice for restart latency: always-on microphone, model unload timeout not `Immediately`, streaming model.

## Hook installation

`voice-bridge install-hook [--force]` writes `exec "<sys.executable>" -m voice_bridge hook` to the Handy hook path (`$XDG_DATA_HOME/com.pais.handy/hooks/transcription` on Linux; `~/Library/Application Support/com.pais.handy/hooks/transcription` on macOS), mode 0755, refuses to overwrite a foreign hook unless `--force`. `voice-bridge hook` reads stdin, sends `{"cmd":"commit","text":...}` (10 s timeout), writes the returned text, and falls back to the original text on any failure. Handy post-processing stays off.

## Non-goals

Own ASR, spoken command grammar, text movement, streaming text insertion, jumplist picker automation, marker editing UI.

## Removed from v1

`asr.py`, `audio.py`, `parser.py`, `macros.py`, the `sherpa-onnx` extra, the gcc `LD_LIBRARY_PATH` workaround, pad file, command tests and macro fixtures.

## Testing

Unit tests with fakes for handy, injector, cues, scheduler, clock: formatter, marker store, daemon transitions above (including timers and errors), server dispatch (`commit`, `tag`), CLI/hook fallback, install-hook refusal/overwrite, marker step list. Integration: real Helix in a PTY proves the marker macro inserts `[Mn]` and leaves the caret in insert mode right after it. Real Handy smoke checklist covers Live Preview, hook timing, auto-restart and the Helix jumplist.
