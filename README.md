# voice-bridge

A thin local layer on top of **Handy** for tagged voice dictation into Helix. Handy does all listening (capture, Live Preview, final transcription); voice-bridge decides how each finished utterance is written into the Markdown — **prose**, **thought** or **comment** — writes it with `wtype`, and injects numbered markers.

No own speech model, no spoken command mode, no LLM.

## How it works

- **Chunk** = one Handy recording. **Paragraph** = one or more chunks joined until a paragraph boundary.
- **Tags** are sticky inline areas: default `prose`; drop into `thought` or `comment` and press `prose` to return. A paragraph can mix them.
- Handy hands us only the finished text (via its transcription hook), so a tag change is a **chunk boundary**: pressing a different tag stops Handy, commits the chunk just spoken under the old tag (inline, trailing space), and restarts Handy under the new tag. Live Preview pauses briefly during that transcribe/paste.
- `end-paragraph` commits the current chunk with a blank line, restarts Handy, and resets the tag to prose.
- The talk key toggles a **session**: idle → start Handy recording (plays the current tag's tone); recording → stop, commit the paragraph, end session.
- While no session is active the hook returns Handy's text untouched, so normal Handy use in other apps is unaffected.
- **Insert preparation (no Helix keybinds):** before every non-empty chunk and every marker, the daemon sends `Esc`, `Esc`, `i` via `wtype`. From insert mode `Esc` returns to normal at the same caret and `i` re-enters insert there; from normal/select mode the `Esc` presses leave the caret alone and `i` enters insert at the caret. So Helix is always in insert mode when text arrives.
- **Text insertion:** the daemon types the formatted chunk itself with `wtype` (`Text` steps, `Return` for newlines) and returns empty to Handy's hook, so Handy skips its own paste while a session is active. Ordering is fully controlled by the daemon and does not depend on Handy's paste method. An idle pass-through commit still returns Handy's text untouched, so normal Handy paste works as usual. Handy's Paste Method (Direct or Shift+Insert) therefore only matters for that idle/fallback path. Keep Helix focused.
- `end-paragraph` and tag switches auto-restart Handy `restart_delay_ms` (default 150 ms) after the hook commits.
- **Empty transcripts:** Handy skips the hook when the transcript is empty. If no hook arrives within `empty_restart_ms` (default 2.5 s, or 1.5× the last stop→hook latency), the daemon assumes empty, restarts Handy anyway, and keeps the undelivered chunk (tag, boundary) as a *late slot* for `late_hook_window_s` (default 10 s). A slow hook arriving later is still formatted and typed while recording continues. If a marker was awaiting that chunk, the marker is written at fallback time with `(no utterance)`.
- `serve` logs stop, hook-commit latency, restart and fallback events to stderr so you can see where the gap is spent.

### Output formats

| Tag | Formatted block | Inline chunk | Paragraph-ending chunk |
|---|---|---|---|
| prose | `body` | `body ` | `body⏎⏎` |
| thought | `*body*` (`*` escaped) | `*body* ` | `*body*⏎⏎` |
| comment | `<!-- body -->` (`--` → `- -`) | `<!-- body --> ` | `<!-- body -->⏎⏎` |

Example of one mixed paragraph (one line in the Markdown, blank line after):

```markdown
I had an idea. *maybe move the opening.* <!-- check this fact. --> I'll continue.
```

Empty transcript → empty output (state transitions still happen).

### Markers

- **Marker key behaves like a chunk boundary.** While recording it stops Handy, commits the text spoken so far inline under the current tag, types `[M<n>] ` after it (so the text is written first, then the marker), saves the spot to Helix's jumplist, logs the marker with that text and tag, and restarts Handy after `restart_delay_ms` under the same tag. The insert preparation makes this safe from normal, select or insert mode.
- Pressed while idle it writes `[M<n>] ` at the cursor immediately and logs `(no utterance)`; pressed while `finishing` it is ignored. If the chunk was empty, the marker is written at fallback time with `(no utterance)` and Handy restarts.
- Numbers persist in `$XDG_STATE_HOME/voice-bridge/markers.md` (continuing from the highest `[Mn]` there).
- Entry format: `- [M3] 2026-12-30 12:34:56 [thought] — the utterance text`

## Requirements

- Linux with Niri on Wayland; Helix in a terminal (Ghostty first); Handy already running with **post-processing off**; PipeWire (`pw-play`) for cue tones; `wtype` for all key/text/marker input (the dev shell provides it).
- `uv` and the repository's Nix dev shell (`nix develop` or `direnv allow`).
- Handy tips for the shortest restart gap: enable **always-on microphone**, keep the model unload timeout on its default (not `Immediately`), and use a streaming model so Live Preview is available.

## Setup

No Helix config changes are needed, and Handy's Paste Method can stay on either **Direct** or **Shift+Insert** (it only applies to idle Handy dictation and the hook fallback). Then:

```sh
uv sync
uv run voice-bridge serve          # leave running; creates the socket at $XDG_RUNTIME_DIR/voice-bridge.sock
uv run voice-bridge install-hook   # writes ~/.local/share/com.pais.handy/hooks/transcription
```

`install-hook` writes a wrapper that execs this venv's Python with `-m voice_bridge hook`; it refuses to overwrite a hook it does not own unless you pass `--force`. The hook sends the utterance to the daemon (10 s timeout) and prints the formatted text; if the daemon is unreachable or replies not-ok it prints Handy's original text, so nothing is lost.

Niri binds (`~/.config/niri/config.kdl`; adjust the checkout path, `serve` must be running):

```kdl
binds {
    Mod+Alt+1 { spawn "/home/archie/empty/.venv/bin/voice-bridge" "tag" "prose"; }
    Mod+Alt+2 { spawn "/home/archie/empty/.venv/bin/voice-bridge" "tag" "comment"; }
    Mod+Alt+3 { spawn "/home/archie/empty/.venv/bin/voice-bridge" "tag" "thought"; }
    Mod+Alt+V { spawn "/home/archie/empty/.venv/bin/voice-bridge" "session-toggle"; }
    Mod+Alt+Return { spawn "/home/archie/empty/.venv/bin/voice-bridge" "end-paragraph"; }
    Mod+Alt+M { spawn "/home/archie/empty/.venv/bin/voice-bridge" "marker"; }
}
```

Cue tones (Hz): prose 660, comment 520, thought 440, marker 880, error 220. The current tag's tone also plays when a session starts; tag switches and paragraph boundaries reset as described above.

## CLI

```
voice-bridge serve
voice-bridge session-toggle        # talk key: start session / stop, commit paragraph, end session
voice-bridge end-paragraph         # stop, commit with blank line, restart Handy, tag -> prose
voice-bridge tag {prose,comment,thought}
voice-bridge marker
voice-bridge status                # prints "<state> <tag>", e.g. "recording thought"
voice-bridge hook                  # stdin -> formatted stdout (used by the Handy hook)
voice-bridge install-hook [--force]
```

## Configuration

`~/.config/voice-bridge/config.toml` (all keys optional; `~` expanded):

| Key | Default |
|---|---|
| `socket_path` | `$XDG_RUNTIME_DIR/voice-bridge.sock` (else `/tmp/voice-bridge-<uid>.sock`) |
| `handy_bin` | `handy` |
| `wtype_bin` | `wtype` |
| `key_delay_ms` | `25` |
| `player_cmd` | `["pw-play"]` |
| `cue_dir` | `$XDG_CACHE_HOME/voice-bridge/cues` |
| `markers_path` | `$XDG_STATE_HOME/voice-bridge/markers.md` |
| `restart_delay_ms` | `150` |
| `empty_restart_ms` | `2500` |
| `late_hook_window_s` | `10.0` |

## Operating rules and caveats

- Start dictation sessions with our talk key; do not mix in Handy's own hotkey while a session is active. If Handy is stopped by another route mid-session, the next hook commit is still formatted as a paragraph-ending chunk and resets the session.
- A tag key changes the tag for the chunk that starts next; the chunk spoken before the key is committed under the old tag.
- Tag keys and `end-paragraph` are ignored while the daemon is `finishing` (waiting for Handy's hook), and `end-paragraph` does nothing while idle.
- All daemon typing (`wtype`) and Handy's idle/fallback paste target the focused window; keep Helix focused. While a session is active the daemon writes the text itself, so Helix's mode never reorders chunks and Handy's Paste Method is irrelevant. If the daemon is down, the hook fallback hands the raw text back to Handy, which pastes/type it itself — be in insert mode then, as before.
- A marker pressed while recording waits for the chunk to commit (or for the empty fallback) before `[Mn] ` is written, then restarts Handy; it is not instant. If you want to mark the current spot without stopping Handy, you can't — markers are chunk boundaries by design.
- Cue playback failures are non-fatal. The first `session-toggle` needs Handy already running.
- Late-slot limitation: if a slow hook is still outstanding when the *next* chunk finishes, the late slot is flushed (assumed empty); the old text would then be misattributed. Very unlikely with normal short utterances.

## Manual smoke checklist

- `uv run voice-bridge serve` starts and removes the socket on Ctrl-C.
- `install-hook` then a normal Handy dictation outside a session pastes unchanged text.
- Session: talk key starts Handy (tag tone), speak, `end-paragraph` → paragraph pasted, Handy restarts after the delay, tag returns to prose.
- Mixed paragraph: prose → thought key → speak → `prose` key → speak → `end-paragraph` produces `prose *thought* prose` on one line, blank line after.
- Talk key while recording commits the paragraph and ends the session (no restart).
- Marker: while recording, `Mod+Alt+M` stops Handy, writes the spoken text, types `[M1] ` after it, saves the spot in Helix's jumplist (`Space j` shows it), logs the entry with the text in `markers.md`, and Handy restarts recording; while idle it just writes `[M1] ` at the cursor.
- Cues for prose/comment/thought/marker/error are distinct; a random/unintended state shows the error tone and resets.

## Development

```sh
uv run pytest                # unit tests; integration test is skipped without helix on PATH
uv run pytest -m integration # PTY fixture proving the marker macro on real helix
```
