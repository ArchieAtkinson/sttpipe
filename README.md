# voice-bridge

A thin local layer on top of **Handy** for tagged voice dictation into Helix. Handy does all listening (capture, Live Preview, final transcription, paste); voice-bridge decides how each finished utterance is written into the Markdown — **prose**, **thought** or **comment** — and injects numbered markers.

No own speech model, no spoken command mode, no LLM.

## How it works

- **Chunk** = one Handy recording. **Paragraph** = one or more chunks joined until a paragraph boundary.
- **Tags** are sticky inline areas: default `prose`; drop into `thought` or `comment` and press `prose` to return. A paragraph can mix them.
- Handy hands us only the finished text (via its transcription hook), so a tag change is a **chunk boundary**: pressing a different tag stops Handy, commits the chunk just spoken under the old tag (inline, trailing space), and restarts Handy under the new tag. Live Preview pauses briefly during that transcribe/paste.
- `end-paragraph` commits the current chunk with a blank line, restarts Handy, and resets the tag to prose.
- The talk key toggles a **session**: idle → start Handy recording (plays the current tag's tone); recording → stop, commit the paragraph, end session.
- While no session is active the hook returns Handy's text untouched, so normal Handy use in other apps is unaffected.
- `end-paragraph` and tag switches auto-restart Handy after `restart_delay_ms` (default 500 ms) once the hook has committed. If no hook arrives within `finish_timeout_s` (default 15 s) the state falls back to idle with an error tone.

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

- Marker key injects `[M<n>]` at the cursor with `wtype`, then `Escape`, `Ctrl-s` (saves that selection to Helix's jumplist), `i` (re-enters insert at the same caret). **Use it in Helix insert mode**, same rule as dictation.
- Numbers persist in `$XDG_STATE_HOME/voice-bridge/markers.md` (continuing from the highest `[Mn]` there). A marker pressed while a chunk is in flight is logged when the chunk commits with that chunk's text and tag; otherwise it is logged immediately with `(no utterance)`.
- Entry format: `- [M3] 2026-12-30 12:34:56 [thought] — the utterance text`

## Requirements

- Linux with Niri on Wayland; Helix in a terminal (Ghostty first); Handy already running with **post-processing off**; PipeWire (`pw-play`) for cue tones; `wtype` for markers.
- `uv` and the repository's Nix dev shell (`nix develop` or `direnv allow`).

## Setup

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
| `restart_delay_ms` | `500` |
| `finish_timeout_s` | `15.0` |

## Operating rules and caveats

- Start dictation sessions with our talk key; do not mix in Handy's own hotkey while a session is active. If Handy is stopped by another route mid-session, the next hook commit is still formatted as a paragraph-ending chunk and resets the session.
- A tag key changes the tag for the chunk that starts next; the chunk spoken before the key is committed under the old tag.
- Tag keys and `end-paragraph` are ignored while the daemon is `finishing` (waiting for Handy's hook), and `end-paragraph` does nothing while idle.
- The marker key types into the focused window and assumes Helix insert mode.
- Cue playback failures are non-fatal. The first `session-toggle` needs Handy already running.

## Manual smoke checklist

- `uv run voice-bridge serve` starts and removes the socket on Ctrl-C.
- `install-hook` then a normal Handy dictation outside a session pastes unchanged text.
- Session: talk key starts Handy (tag tone), speak, `end-paragraph` → paragraph pasted, Handy restarts after the delay, tag returns to prose.
- Mixed paragraph: prose → thought key → speak → `prose` key → speak → `end-paragraph` produces `prose *thought* prose` on one line, blank line after.
- Talk key while recording commits the paragraph and ends the session (no restart).
- Marker: in Helix insert mode, `Mod+Alt+M` inserts `[M1]`, caret stays after it, `Space j` shows the saved spot, `markers.md` gets the entry with the utterance after commit.
- Cues for prose/comment/thought/marker/error are distinct; a random/unintended state shows the error tone and resets.

## Development

```sh
uv run pytest                # unit tests; integration test is skipped without helix on PATH
uv run pytest -m integration # PTY fixture proving the marker macro on real helix
```
