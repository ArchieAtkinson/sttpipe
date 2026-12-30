# voice-bridge — design

Status: approved in conversation, 2026-12-30. Working title `voice-bridge`.

## Intent

Write prose by voice with the keyboard and Helix still in the loop. A small local controller sits beside Handy: it owns a Prose ⇄ Command mode toggle and a push-to-talk key. In Prose mode, Handy dictates raw text at the cursor. In Command mode, a spoken phrase becomes a Helix key macro — no LLM, no access to Helix's buffer, no rewriting. A Markdown pad file opened in Helix is the workspace for bulk dictation.

The user wants to be spontaneous: talk, move around, tidy and move text by voice, and have the AI transcribe without ever paraphrasing. Inference is not part of v1; when it arrives it will be a separate explicit mode.

## User and environment

- NixOS, Niri ≥ 26.12 (press/release key binds), Wayland.
- Helix runs in Ghostty (Zellij may be present; Ghostty alone is the first target).
- Handy is already installed and used for dictation.
- FOSS only, fully local. English dictation.
- Development happens in the Nix dev shell defined by `flake.nix` (`uv`, `python314`, `helix`, `wtype`, PipeWire/PulseAudio clients, `libnotify`).

## v1 behaviour

Two keys, bound in Niri:

- **Mode key** — toggles Prose ⇄ Command. Each mode has a distinct audio cue. Switching modes cancels any recording in progress.
- **Talk key** — push-to-talk (press starts, release stops) in the active mode.

### Prose mode

- Press: controller invokes `handy --toggle-transcription`.
- Release: controller invokes `handy --toggle-transcription` again, so Handy stops, transcribes and pastes into Helix.
- Handy raw mode only; post-processing stays off. No LLM on this path.
- Handy must already be running; a cold-start `--toggle-transcription` launches Handy and starts recording, so the controller does not launch it.
- At session start the user is in Helix insert mode, as today. After any Command, Helix is already in insert mode (see End state), so Prose is safe immediately after a command.

### Command mode

- Press: controller starts recording microphone audio to a temporary WAV.
- Release: controller stops recording, transcribes locally with an offline Parakeet model through `sherpa-onnx`, parses the transcript with a strict deterministic grammar, and injects the matching Helix macro via `wtype`.
- Unrecognised transcript: error cue, nothing is typed.
- Every macro begins with `Escape`. In Helix's default keymap `Escape` in normal mode does not collapse the selection, so a selection made with the keyboard survives the macro preamble.
- **End state (decided):** every Command macro ends in insert mode with no live selection, so the next Prose dictation is always safe. Where the cursor is left:
  - `delete paragraph` → insert at the deletion point.
  - `move selection to top/bottom` → insert immediately after the moved block.
  - `go to heading X` → insert at the end of the heading line (no text changed).
  - `insert at heading X` → insert on a new line directly under the heading.
  - `go to top/bottom` → insert at the start/end of the file.
  - `replace X with Y` → back at the original cursor position.
  - `new paragraph` → insert on the new line.
  - `undo`, `redo`, `save` → insert at the cursor where the command left it.
  - `open pad` → insert at the end of the pad.
- No generative model is involved. Arguments spoken to slot commands (`go to heading X`, `replace X with Y`) are typed literally after being sanitised.

### Pad

A real Markdown file (default `~/notes/pad.md`, configurable) opened in Helix. Bulk dictation happens there; the same commands apply because it is an ordinary Helix buffer. The pad is a file, not an unsaved scratch buffer, so work survives crashes. The daemon creates the pad file and its parent directories at startup if they do not exist.

## Command set (v1)

Templates are matched case-insensitively against the normalised transcript (whitespace collapsed, leading fillers removed, trailing `.?!` removed). Arguments keep the speaker's case.

| Spoken template | Action | Initial Helix sequence (tuned against fixtures) | Ends in insert mode at |
|---|---|---|---|
| `delete paragraph` (also remove/kill) | delete paragraph | `Esc` `map` `d` `i` | deletion point |
| `move selection to top/bottom [of the file/page/document]` | move selection | top: `Esc` `d` `gg` `P` `k` `o`; bottom: `Esc` `d` `ge` `o` `Esc` `p` `k` `o` | new line after the moved block |
| `go to heading <target>` (also jump) | jump to heading | `Esc` `/` `(?i)<target>` `Return`, then line end, `a` | end of heading line |
| `insert at heading <target>` (also type/write/add) | jump then open line | same search, then `o` | new line under the heading |
| `go to top/start of file` / `go to bottom/end of file` | jump | `Esc` `gg` `i` / `Esc` `ge`, line end, `a` | start / end of file |
| `replace <old> with <new>` | replace every match | `Esc`, save cursor to jumplist, `%`, `s<pattern>` `Return`, `c`, replacement text, `Esc`, jump back twice, `i` | original cursor position |
| `new paragraph` | blank line below | `Esc` `o` | the new line |
| `undo [that]` / `redo [that]` | undo / redo | `Esc` `u` `i` / `Esc` `U` `i` | cursor where the command left it |
| `save [file]` | write | `Esc` `:w` `Return` `i` | cursor where the command left it |
| `open pad` / `show pad` | open configured pad | `Esc` `:open <quoted pad path>` `Return` `Esc`, end of file, `a` | end of pad |

Helix has no `:s` substitution command; `replace` selects every regex match with `s` and changes them with multi-cursor insert (`c`), then restores the saved cursor. Search patterns are regexes, so regex metacharacters are backslash-escaped; `/` is literal. Replacement text is typed literally (no escaping). `replace` splits at the first ` with `. These sequences are pinned by fixture tests driving a real Helix in a PTY; the fixtures define correct behaviour, including the end state.

## Goals

- The mode toggle and push-to-talk work from Niri binds.
- Prose lands text in Helix via Handy, raw.
- Each command in the table executes reliably enough to trust on real prose.
- Parser, macro rendering, injection, daemon state, cues and socket transport are covered by tests.
- The pad is a normal Helix file opened by command.
- Everything runs locally and is FOSS.

## Non-goals (v1)

Streaming or live-insertion dictation, any LLM or inference mode, other applications, mouse, eye tracking, a custom editor, a HUD or mode pill, packaging for other users.

## Anti-goals

- Any step that rewrites dictated words.
- `dotool`/uinput or requiring the `input` group.
- Reading Helix's buffer, cursor, selection or mode, or screen scraping.
- A second editor.
- A command that quietly does something when no template matches.

## Constraints

- Controller cannot read Helix state. Commands requiring a selection (`move selection`) assume one exists; with only a one-character cursor, that character is cut and moved instead, and restoring it may take two `u` presses. Documented, not detected.
- Modal conventions: Command works from any mode because of the leading `Escape`, and every Command ends in insert mode. Prose at session start assumes the user is already in insert mode; the controller never sends a bare `i` before dictating because it cannot tell insert mode from a literal `i` keystroke.
- Command recognition is batch (sub-second) in v1. There is no hard cap on command recording length; utterances are expected to be short, and `talk-release` is handled serially. Documented.
- Handy must be running before the first Prose press.
- Requests are handled serially by the daemon (single-threaded socket server).
- A Command recording is deleted after transcription (success, no match, or failure) and lives in a private `0700` directory.
- Two ASR models may be resident (Handy's and the command model); the command model is loaded lazily.
- `wtype` only; no extra input permissions.
- Known hazard: Handy pastes asynchronously after release; issuing a command before the pasted text appears can interleave. Documented, not solved in v1.

## Approaches considered

- **Glue only** (Handy transcription hook + Helix pipes): cheapest, but no mode toggle and no cursor/selection commands.
- **Scratchpad application owning its buffer**: good for bulk work, but leaves Helix and the keyboard out of the loop.
- **Numen as controller**: existing FOSS command grammar, but fixed phrases only and requires the `input` group for `dotool`.
- **Controller + pad in Helix (chosen)**: the controller owns modes and keystrokes, not text. It translates speech into Helix's own editing vocabulary; the pad is a Helix file.

## Architecture

A long-running user daemon holds mode state and orchestrates components. A small CLI talks to it over a Unix stream socket (one JSON line per request), so Niri binds can call the CLI.

| Component | Responsibility |
|---|---|
| Config | Dataclass loaded from `~/.config/voice-bridge/config.toml` with defaults: pad path, socket path, Handy/wtype binaries, key delay, player and capture commands, model directory, cue cache directory. Also `ensure_pad(config)` to create the pad file and parent directories. |
| Parser | Normalises an utterance and returns an `Action(name, args)` or `None`. Pure. |
| Macros | Maps an `Action` plus config to ordered key steps (`Key(name, mods)` or `Text(text)`); escapes search/replace arguments. Pure. |
| Injector | Sends key steps through `wtype`, one invocation per step with a short delay. |
| Handy client | Calls `handy --toggle-transcription` for start/stop and `handy --cancel` to cancel. |
| Capture | Records a 16 kHz mono WAV using PipeWire/Pulse tools; start/stop/cancel. |
| Transcriber | Lazy `sherpa-onnx` offline Parakeet recogniser: WAV path → text. |
| Cues | Generates short tone WAVs for prose/command/error and plays them; failures are non-fatal. |
| Daemon | Mode and talk state machine, error handling, replies. |
| Server/CLI | Unix socket transport; `serve`, `mode-toggle`, `talk-press`, `talk-release`, `status`. `serve` ensures the pad exists, then runs the server. |

### Daemon state semantics

Startup: `mode = prose`, `active = None`, no startup cue. State: `mode ∈ {prose, command}`, `active ∈ {None, prose, command}`.

| Event | Condition | Effect |
|---|---|---|
| `mode-toggle` | active = prose | `handy.cancel()`, active = None, flip mode, play new mode cue |
| `mode-toggle` | active = command | `capture.cancel()`, active = None, flip mode, play new mode cue |
| `mode-toggle` | active = None | flip mode, play new mode cue |
| `talk-press` | active ≠ None | ignore |
| `talk-press` | mode = prose | `handy.start()`, active = prose |
| `talk-press` | mode = command | create capture, `capture.start()`, active = command |
| `talk-release` | active = prose | `handy.stop()`, active = None |
| `talk-release` | active = command | `wav = capture.stop()`, active = None, transcribe, parse, inject, or error cue if no match |
| `talk-release` | active = None | ignore |
| any | exception in component | if active = prose call `handy.cancel()`; if a capture exists call `capture.cancel()`; set active = None, play error cue, reply `ok: false` |

Replies are dictionaries: `{"ok": true, "mode": "<mode>"}` or `{"ok": false, "mode": "<mode>", "error": "..."}`.

## Testing strategy

- Unit tests with fakes for every side-effect boundary (Handy runner, injector, capture factory, transcriber, cues, player).
- Parser table tests: each spoken form, case preservation in arguments, filler handling, near-misses returning `None`.
- Macro tests: action → ordered steps; regex/replacement escaping.
- Injector tests: exact argv per step via fake runner.
- Daemon tests: every row of the state table, plus double press, release without press, and component failures.
- Socket/CLI test against a real server thread on a temporary socket.
- Helpers called by the player/capture tested without real audio hardware; captures/transcriber are behind protocols and faked in daemon tests.
- Integration: fixture Markdown files driven through a real `helix` in a PTY, skipped when `helix` is not on PATH. Every macro has a fixture that starts from insert or selected text and types a literal character after the macro to prove the end state; `replace` is covered with multiple matches and metacharacters, `open pad` with a path containing spaces. These tune and pin the macro sequences.
- Manual smoke: Niri binds, real Handy press/release into Helix, real microphone command, mode and error cues.

## Phase 2 (not now)

Streaming prose in the controller (a streaming local model with backspace-diff insertion into Helix insert mode), keeping Handy as the fallback. Then an explicit Infer mode: local LLM, selection-scoped, never on the dictation path.

## Left to the builder

Exact Helix sequences and key delays; ASR model quantisation, file layout and wheel/interpreter compatibility (the `asr` extra is optional; if `sherpa-onnx` has no cp314 wheel, use a 3.12/3.13 interpreter for it); audio command defaults (`pw-cat`/`pw-play`, PulseAudio fallbacks); cue tone pitches/durations; socket message details; README and Niri bind snippet; later: mode pill, Niri/Home Manager packaging.
