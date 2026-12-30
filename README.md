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
- **Insert guard:** before every marker and before returning every non-empty formatted chunk (i.e. just before Handy pastes), the daemon sends Helix a `C-q` key. With the Helix mapping below, `C-q` enters insert mode from normal/select mode and is a no-op in insert mode — so text and markers are never typed as normal-mode commands.
- `end-paragraph` and tag switches auto-restart Handy `restart_delay_ms` (default 150 ms) after the hook commits.
- **Empty transcripts:** Handy skips the hook when the transcript is empty. If no hook arrives within `empty_restart_ms` (default 2.5 s, or 1.5× the last stop→hook latency), the daemon assumes empty, restarts Handy anyway, and keeps the undelivered chunk (tag, boundary, pending markers) as a *late slot* for `late_hook_window_s` (default 10 s). A slow hook arriving later is still formatted and pasted; recording continues.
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

- Marker key first sends the `C-q` insert guard, then injects `[M<n>]` at the cursor with `wtype`, then `Escape`, `Ctrl-s` (saves that selection to Helix's jumplist), `i` (re-enters insert at the same caret). It works from normal or insert mode (the Helix mapping below is required).
- Numbers persist in `$XDG_STATE_HOME/voice-bridge/markers.md` (continuing from the highest `[Mn]` there). A marker pressed while a chunk is in flight is logged when the chunk commits with that chunk's text and tag; otherwise it is logged immediately with `(no utterance)`.
- Entry format: `- [M3] 2026-12-30 12:34:56 [thought] — the utterance text`

## Requirements

- Linux with Niri on Wayland; Helix in a terminal (Ghostty first); Handy already running with **post-processing off**; PipeWire (`pw-play`) for cue tones; `wtype` for markers.
- `uv` and the repository's Nix dev shell (`nix develop` or `direnv allow`).
- Handy tips for the shortest restart gap: enable **always-on microphone**, keep the model unload timeout on its default (not `Immediately`), and use a streaming model so Live Preview is available.

## Setup

Add the insert-guard keys to `~/.config/helix/config.toml` by merging in `helix/config.toml` from this repo (or copy it over if you have no Helix config yet):

```sh
cat helix/config.toml >> ~/.config/helix/config.toml   # only if you have no [keys.*] sections yet
```

The file contains:

```toml
[keys.normal]
C-q = "insert_mode"

[keys.select]
C-q = "insert_mode"

[keys.insert]
C-q = "no_op"
```

Then:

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
- Markers, the insert guard and Handy's paste all target the focused window; keep Helix focused. The `C-q` mapping is required for the guard to be idempotent — without it `C-q` is unbound in Helix and normal-mode text can still be misread.
- Cue playback failures are non-fatal. The first `session-toggle` needs Handy already running.
- Late-slot limitation: if a slow hook is still outstanding when the *next* chunk finishes, the late slot is flushed (assumed empty); the old text would then be misattributed. Very unlikely with normal short utterances.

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
