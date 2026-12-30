# voice-bridge

A small local controller that adds a Prose ⇄ Command voice mode to Helix. Prose dictates raw text through Handy. Command turns a spoken phrase into a deterministic Helix key macro injected with `wtype` — no LLM, no rewriting, no access to Helix's buffer. A Markdown pad file opened in Helix is the workspace for bulk dictation. Markdown is the only format expected.

## How it works

A user daemon (`voice-bridge serve`) holds the mode and talk-key state. Niri binds call the CLI over a Unix socket. Two keys:

- **Mode key** toggles Prose ⇄ Command, cancels any recording in progress, and plays a distinct tone for each mode (660 Hz prose, 440 Hz command, 220 Hz error).
- **Talk key** is push-to-talk in the active mode.

| Mode | Press | Release |
|---|---|---|
| Prose | runs `handy --toggle-transcription` | runs `handy --toggle-transcription` again; Handy transcribes and pastes raw text |
| Command | starts recording microphone audio | stops recording, transcribes locally with Parakeet (`sherpa-onnx`), parses the transcript strictly, injects the matching Helix macro |

Unmatched speech plays the error tone and types nothing. Handy raw mode only; post-processing stays off and no LLM is ever on the dictation path.

**Every Command ends in insert mode with no live selection**, so the next Prose dictation is always safe.

| Spoken | Ends in insert mode at |
|---|---|
| `delete paragraph` | the deletion point |
| `move selection to top` / `move selection to bottom` | a new line after the moved block |
| `go to heading X` | the end of the heading line |
| `insert at heading X` | a new line under the heading |
| `go to top of file` / `go to bottom of file` | start / end of the file |
| `replace X with Y` | your original cursor position |
| `new paragraph` | the new line |
| `undo`, `redo`, `save` | the cursor where the command left it |
| `open pad` | the end of the pad |

Other accepted forms: `remove/kill [the|this|that] paragraph`, `take/put this selection to the top/bottom [of the file/page/document]`, `jump to section X`, `type/write/add at heading X`, `go to the end of the document`, `undo that`, `redo that`, `save file`, `show pad`. Templates are matched case-insensitively after leading fillers and trailing `.?!` are stripped; arguments keep your case. `replace` splits at the first ` with `. Search patterns are regex-escaped; replacement text is typed literally.

## Requirements

- Linux with Niri ≥ 26.12 on Wayland (press/release bindings) and a terminal running Helix (Ghostty first; Zellij may interfere with keys and needs testing).
- Handy installed and **already running** with post-processing off. The controller never launches Handy; a cold-start `--toggle-transcription` would start it and begin recording.
- PipeWire (`pw-cat`, `pw-play`; PulseAudio fallbacks `parec`, `paplay` work too), `wtype`.
- `uv` and the repository's Nix dev shell (`nix develop` or `direnv allow`).

## Setup

```sh
uv sync
uv sync --extra asr        # if sherpa-onnx has no wheel for Python 3.14: uv venv --python 3.12 && uv sync --extra asr
./scripts/fetch-model.sh   # Parakeet int8 model -> ~/.local/share/voice-bridge/models/
uv run --extra asr voice-bridge serve
```

Niri binds (`~/.config/niri/config.kdl`). Adjust the checkout path if it moves; `serve` must be running as your user:

```kdl
binds {
    Mod+Alt+Space { spawn "/home/archie/empty/.venv/bin/voice-bridge" "mode-toggle"; }
    Mod+Alt+V {
        press { spawn "/home/archie/empty/.venv/bin/voice-bridge" "talk-press"; }
        release { spawn "/home/archie/empty/.venv/bin/voice-bridge" "talk-release"; }
    }
}
```

The daemon creates the pad file and its parent directories at startup.

## Configuration

`~/.config/voice-bridge/config.toml` (all keys optional; `~` is expanded):

| Key | Default |
|---|---|
| `pad_path` | `~/notes/pad.md` |
| `socket_path` | `$XDG_RUNTIME_DIR/voice-bridge.sock` (else `/tmp/voice-bridge-<uid>.sock`) |
| `handy_bin` | `handy` |
| `wtype_bin` | `wtype` |
| `key_delay_ms` | `25` |
| `player_cmd` | `["pw-play"]` |
| `capture_cmd` | `["pw-cat", "--record", "--format", "s16", "--rate", "16000", "--channels", "1"]` |
| `model_dir` | `$XDG_DATA_HOME/voice-bridge/models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8` |
| `cue_dir` | `$XDG_CACHE_HOME/voice-bridge/cues` |

## Operating rules and caveats

- At session start, be in Helix insert mode before dictating, as with Handy today. The controller cannot tell insert mode from a literal `i`, so it never sends a bare `i` before Prose.
- Commands work from insert or normal mode because every macro begins with `Escape`; Helix's default `Escape` in normal mode does not collapse a selection.
- `move selection` needs a live selection. With only a one-character cursor, that character is cut and moved instead; restoring it may take two `u` presses. The controller cannot see Helix's selection.
- Wait for Handy's pasted text to appear before issuing a command; its paste is asynchronous and can interleave.
- There is no cap on command-recording length in v1. Keep command utterances short; `talk-release` is handled serially.
- `open pad` runs `:open <pad path>` in the current Helix instance.
- Start `serve` from the dev shell: it sets `LD_LIBRARY_PATH` so `sherpa-onnx`'s native libraries can find `libstdc++.so.6`/`libgomp.so.1` on NixOS. Without it, the first Command fails with `libstdc++.so.6: cannot open shared object file`.
- Unmatched Command speech still plays the error tone and returns `ok: true`; component failures return `ok: false` with an `error` field, cancel Handy or the capture, and play the error tone.

## Manual smoke checklist

- `uv run --extra asr voice-bridge serve` starts, creates `~/notes/pad.md`, and leaves no stale socket after Ctrl-C.
- Mode key flips modes with distinct tones; switching mid-recording cancels Handy/the capture.
- Hold talk in Prose in a Helix insert buffer: raw text appears after release.
- Hold talk in Command: `delete paragraph`, `move selection to top` (with a keyboard selection), `go to heading <name>`, `replace <old> with <new>` behave as in the table; a random sentence plays the error tone and types nothing.
- After every Command, typing a character (no `i`) lands at the listed end position.

## Development

```sh
uv run pytest                # unit tests; integration tests are skipped without helix on PATH
uv run pytest -m integration # PTY fixtures driving real helix; needs helix (dev shell provides it)
```

The integration fixtures in `tests/integration/test_helix_macros.py` are the source of truth for macro key sequences and end states.
