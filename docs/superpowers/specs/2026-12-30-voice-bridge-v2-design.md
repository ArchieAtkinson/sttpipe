# voice-bridge v2 — Handy-only tagging design

Status: replaces the v1 Prose/Command design. Approved in conversation, 2026-12-30.

## Intent

Handy does all listening (capture, Live Preview, final transcription). voice-bridge is a thin layer that interprets each finished utterance, types it into Helix with `wtype`, and injects markers. No own ASR model, no spoken command mode, no Helix key-macro editing.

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
| `marker` | recording | reserve marker number; play marker cue; stop Handy; chunk tag = current tag; inline chunk; restart under the same tag; the marker is written after the chunk text |
| `marker` | idle | write `[Mn] ` at the cursor (insert preparation, then `Esc Ctrl-s i`) and log it with `(no utterance)`; no Handy call |
| `marker` | finishing | ignore |
| `commit(text)` | finishing | format with chunk tag and boundary; type the formatted text with `wtype`; if a marker belongs to this chunk, type the marker after the text and log it with the text; cancel finish timer; if restart tag set, schedule restart after `restart_delay_ms`; else state=idle; reply text is `""` (Handy does not paste) |
| `commit(text)` | recording (Handy stopped by its own hotkey) | format with current tag as paragraph-ending; type it; state=idle; tag resets to prose |
| restart timer fires | finishing | `handy.start()`, state=recording |
| empty fallback timer fires (no hook arrived) | finishing | assume empty chunk: move its tag/boundary into a late slot, start the late-expiry timer at `late_hook_window_s`; if the chunk had a marker, write and log it now with `(no utterance)`; if a restart tag is set, `handy.start()`, state=recording; else state=idle, tag=prose (no error cue) |
| late slot expiry | any | clear the late slot |
| `commit(text)` | idle or recording with a late slot | format with the late slot's tag/boundary, type it with `wtype`, stay in the current state; reply text is `""` |
| new finish starts while a late slot exists | recording | flush the late slot before starting the new chunk |
| exception in any command | any | cancel timers, flush late slot, try `handy.cancel()`, state=idle, tag=prose, play error cue, reply `ok: false` |

**Insert preparation and direct typing.** Before every non-empty chunk and every marker, the daemon sends `Esc`, `Esc`, `i` via `wtype`. From insert mode `Esc` returns to normal at the same caret and `i` re-enters insert there; from normal/select mode the `Esc` presses leave the caret alone and `i` enters insert at the caret. The daemon then types the formatted text itself (`Text` steps, `Return` for newlines) and returns empty to Handy's hook so Handy skips its own paste while a session is active. Idle pass-through still returns Handy's original text so Handy pastes normally. Ordering does not depend on Handy's Paste Method; no Helix config is needed.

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
- A marker is a chunk boundary: while recording, pressing it stops Handy and commits the spoken text inline under the current tag; the daemon types the formatted text, then types `[Mn] ` (insert preparation, text, `Escape`, `Ctrl-s` for the jumplist, `i`), logs the marker with that chunk's text and tag, and restarts Handy under the same tag. While idle it writes `[Mn] ` at the cursor immediately and logs `(no utterance)`; while finishing it is ignored. If the chunk was empty, the marker is written at fallback time with `(no utterance)` and Handy restarts.
- Entry: `- [M<n>] YYYY-MM-DD HH:MM:SS [<tag>] — <one-line text or (no utterance)>`.

## Keys, cues, config

- Niri: `Mod+Alt+1/2/3` → `tag prose|comment|thought`; `Mod+Alt+V` → `session-toggle`; `Mod+Alt+Return` → `end-paragraph`; `Mod+Alt+M` → `marker`.
- Cue tones (Hz, ms): prose (660, 90), comment (520, 90), thought (440, 120), marker (880, 60), error (220, 220).
- Config (`~/.config/voice-bridge/config.toml`): `socket_path`, `handy_bin`, `wtype_bin`, `key_delay_ms` (25), `player_cmd` (`["pw-play"]`), `cue_dir`, `markers_path`, `restart_delay_ms` (150), `empty_restart_ms` (2500), `late_hook_window_s` (10.0).
- Handy Paste Method can be `Direct` or `Shift+Insert` (it only applies to idle Handy dictation and the hook fallback). No Helix keybind changes; no `wl-clipboard` dependency.
- Handy advice for restart latency: always-on microphone, model unload timeout not `Immediately`, streaming model.

## Hook installation

`voice-bridge install-hook [--force]` writes `exec "<sys.executable>" -m voice_bridge hook` to the Handy hook path (`$XDG_DATA_HOME/com.pais.handy/hooks/transcription` on Linux; `~/Library/Application Support/com.pais.handy/hooks/transcription` on macOS), mode 0755, refuses to overwrite a foreign hook unless `--force`. `voice-bridge hook` reads stdin, sends `{"cmd":"commit","text":...}` (10 s timeout), writes the returned text, and falls back to the original text on any failure. Handy post-processing stays off.

## Non-goals

Own ASR, spoken command grammar, text movement, streaming text insertion, jumplist picker automation, marker editing UI.

## Removed from v1

`asr.py`, `audio.py`, `parser.py`, `macros.py`, the `sherpa-onnx` extra, the gcc `LD_LIBRARY_PATH` workaround, pad file, command tests and macro fixtures.

## Testing

Unit tests with fakes for handy, injector, cues, scheduler, clock: formatter, marker store, daemon transitions above (including timers and errors), server dispatch (`commit`, `tag`), CLI/hook fallback, install-hook refusal/overwrite, marker step list. Integration: real Helix in a PTY proves the marker macro inserts `[Mn]` and leaves the caret in insert mode right after it. Real Handy smoke checklist covers Live Preview, hook timing, auto-restart and the Helix jumplist.
