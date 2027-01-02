# sttpipe

Disclosure: code written by AI.

Speech To Text Pipeline (sttpipe) is a local streaming dictation tool for Wayland. It records audio input, transcribes speech with a local model, and streams the resulting text into the focused window. Plugins are Lua scripts, so formatting, typing, cues and other behaviour can be customised or replaced.

Bundled plugins cover markdown formatting, markers and their log, cue tones, hooks, silence events, and optional spoken commands and pause detection.

![Rendered dictation streaming into an editor while the overlay shows the active tag and the keybind strip highlights each chord](docs/demos/streaming-tags.gif)

*Rendered from a scripted scenario, not a screen recording. The floating panel uses the real overlay renderer, including the speaking light (green during speech, grey during pauses); the editor, typing and keybind strip are simulated.*

## Usage

Start the daemon. It binds `$XDG_RUNTIME_DIR/sttpipe.sock` and preloads the worker:

```sh
sttpipe serve
```

Add compositor binds (shown here for Niri), adjusting the binary path. `session-toggle`, `tag` and the other commands below are CLI subcommands; `end-paragraph` and `marker` are plugin commands provided by the default `dictation` plugin, and `bullet`, `numbered`, `quote` and `heading` are block commands provided by the default `markdown` plugin:

```kdl
binds {
    Mod+1 { spawn "/path/to/sttpipe" "tag" "prose"; }
    Mod+2 { spawn "/path/to/sttpipe" "tag" "comment"; }
    Mod+3 { spawn "/path/to/sttpipe" "tag" "thought"; }
    Mod+4 { spawn "/path/to/sttpipe" "command" "bullet"; }
    Mod+5 { spawn "/path/to/sttpipe" "command" "quote"; }
    Mod+A { spawn "/path/to/sttpipe" "session-toggle"; }
    Mod+Return { spawn "/path/to/sttpipe" "command" "end-paragraph"; }
    Mod+M { spawn "/path/to/sttpipe" "command" "marker"; }
}
```

These are the standard keybinds used by the rendered demos.

Press the talk key to start capture, speak, and press it again to stop. Committed text is typed into the focused window, so leave Helix in insert mode at the caret. While recording, tag changes, `end-paragraph`, `marker` and stop apply at the current capture sample: audio before a boundary stays in the old segment, audio after it goes to the next one. Capture continues across boundaries.

### Tags and formatting

The `dictation` plugin starts with the `prose` tag. `sttpipe tag <name>` changes it, including while idle; an idle tag is kept for the next session, while a tag left over from a finished session resets to `prose`. The `markdown` plugin wraps `thought` and `comment`, and turns `bullet`, `numbered`, `quote` and `heading` into block markup; other tags, including `prose`, are plain text. A paragraph can mix inline tags.

| Tag | Formatted block | Inline segment | Paragraph-ending segment |
|---|---|---|---|
| prose | `body` | `body ` | `body⏎⏎` |
| thought | `*body*` (`*` escaped) | `*body* ` | `*body*⏎⏎` |
| comment | `<!-- body -->` (`--` → `- -`) | `<!-- body --> ` | `<!-- body -->⏎⏎` |
| bullet | `- body` | — | `- body⏎⏎` |
| numbered | `1. body` | — | `1. body⏎⏎` |
| quote | `> body` (each line prefixed) | — | `> body⏎⏎` |
| heading | `## body` | — | `## body⏎⏎` |

`thought` and `comment` are inline: switching to them keeps the paragraph flowing, so you can annotate a sentence. The block tags are line-oriented — the `bullet`, `numbered`, `quote` and `heading` commands (spoken `vex bullet`, `vex quote`, …) each end the current segment and start a new line carrying the tag, so consecutive items form a real Markdown list, quote or heading. A multi-line segment still produces valid Markdown: `quote` prefixes every line with `> `, `bullet` and `numbered` indent continuation lines, and `heading` folds the body onto a single line. Consecutive block commands render as loose lists (a blank line between items), since segment breaks are paragraph breaks. While idle, these commands just set the tag, and `sttpipe tag bullet` works the same as any other tag.

For example:

```markdown
I had an idea. *maybe move the opening.* <!-- check this fact. --> I'll continue.

- first point
- second point

> a quoted line

## A heading
```

By default (`output_mode = "stream"`) only committed text is typed, as it arrives. `"segment"` types at segment end, and `"draft"` holds text until accepted.

### Markers

`command marker` allocates the next `[Mn]`, finishes the current segment, types `[Mn] `, then uses `Esc`, `Ctrl-s`, `i` to save the jumplist position and return to insert mode. The previous segment's text and tag are logged to `markers_path` (default `$XDG_STATE_HOME/sttpipe/markers.md`), one line per marker: `- [M<n>] YYYY-MM-DD HH:MM:SS [tag] — text`. Numbers continue from the highest in the file. Empty segments log `(no utterance)`.

![A rendered marker being inserted while dictation continues](docs/demos/marker.gif)

See [docs/demos/README.md](docs/demos/README.md) for how the rendered GIFs are generated.

### Overlay

```sh
sttpipe serve --overlay   # launches the overlay as a child and stops it with the daemon
sttpipe overlay           # standalone panel
```

The overlay is a small always-on-top panel at the top centre of the output. It has no keyboard focus, pointer input passes through, and it shows `OFF` when the daemon is unreachable. Default items are `state` (recording dot plus `REC`/`IDLE`/`OFF`), `tag`, and `silence.speaking`, an activity light. Dictation works without it. If the overlay cannot start, `serve --overlay` logs it and dictation continues. Items are configured with `overlay_items`.

### Leader key

`sttpipe leader` opens a short-lived palette that lists the keybinds declared by loaded plugins, grouped by plugin, and runs the chosen bind. Bind it in your compositor like any other command; it is never required by the persistent overlay. For Niri:

```kdl
Mod+Space { spawn "/path/to/sttpipe" "leader"; }
```

The palette grabs the keyboard, opens its own layer surface, queries the daemon, and exits after dispatching the chosen bind, pressing `Escape`, or going idle for `leader_timeout_ms` (default 2000; typing resets the timer). v1 shows one navigation level: group nodes with children are displayed as submenus but are not walked into. Plugins declare their binds with the `keybinds` table described in [docs/api.md](docs/api.md#keybind-declarations).

![The leader palette growing out of the overlay pill and settling open](docs/demos/leader.gif)

The bundled plugins ship a default palette: `dictation` binds `enter` (end paragraph), `s` (session toggle) and `1`/`2`/`3` (prose, comment and thought tags); `markdown` binds `m`, `b`, `n`, `q`, `h` (marker, bullet, numbered, quote, heading); `helix` binds `j` and `t` (jumplist, type marker). Add or override binds in `plugin_dir` copies of those plugins.

### Draft mode

With `sttpipe output-mode draft` (or `output_mode = "draft"` in config), tokens still pass through transformers, tags and boundaries while you speak, but formatted output is held in a draft buffer. The overlay grows a draft card showing finalized text, corrected committed text and the tentative tail. `draft.accept` types the draft and clears it; stopping with `session-toggle` does the same. `draft.discard` drops it. `draft.delete_word`, `draft.delete_sentence`, `draft.delete_char`, `draft.delete_paragraph`, `draft.delete_segment`, `draft.delete_all` (optional `count=N`) and `draft.undo` edit it from the end.

Switch modes on a running daemon while idle with `sttpipe output-mode stream|segment|draft`. The change is process-scoped and resets on the next `serve`. A toggle while recording is refused.

![Rendered draft text reviewed in the overlay and accepted into the editor](docs/demos/draft-review.gif)

### CLI

```
sttpipe [--config PATH] <command>

serve [--overlay]                 # run the daemon
overlay                           # run the standalone status panel
leader                            # open the keybind leader palette and run one bind
session-toggle                    # start capture / stop, finish the last segment, go idle
tag <name>                        # set any non-empty tag
output-mode <mode>                # switch output mode live: stream, segment or draft
command <name> [key=value ...]    # run a plugin command
status                            # print "<state> <tag>", e.g. "recording thought"
```

`--config PATH` must come before the subcommand. `command` values are strings. The socket protocol is in [docs/protocol.md](docs/protocol.md).

## Plugins

Audio goes in through a capture process, a separate worker transcribes it, and the daemon turns the result into events. Plugins consume or transform those events: they can format text, type it, play tones, run hooks, or react to silence. Each plugin is a Lua script, loaded in the order given by `plugins`.

By default `plugins = ["dictation", "markdown", "helix", "hooks", "cues", "silence"]`. A name resolves to `<plugin_dir>/<name>.lua` if present, otherwise to the bundled copy embedded in the binary. Set `plugins = []` to disable them all.

| Plugin | What it does |
|---|---|
| `dictation` | Sets the starting tag to `prose` and provides `command end-paragraph`. |
| `markdown` | Formats `thought` and `comment` blocks and provides `command marker` plus the marker log. |
| `helix` | Types committed text into the focused window via the `typing` service. |
| `hooks` | Runs subprocesses for configured events. |
| `cues` | Plays tones for tags, markers, paragraph breaks, errors and rejected commands. |
| `silence` | Emits silence start/tick/end events (from the `speech` service) and the `silence.speaking` overlay light. |

Two more plugins are opt-in: `commands` recognises spoken commands like `vex mark`, and `pause` performs an action after a stretch of silence. Tags (`prose`, `thought`, `comment`) decide how a block is formatted; the exact formatting is under [Tags and formatting](#tags-and-formatting).

The plugin API, action and event names, display items and failure rules are in [docs/api.md](docs/api.md).

## Install

Runtime requirements: Linux on Wayland with a compositor that supports `wlr-layer-shell` (for example Niri), PipeWire (`pw-record`, `pw-play`), and `wtype`. The default plugins type into Helix in a terminal; no Helix config changes are needed. The overlay also needs layer-shell.

### Model

sttpipe needs a transcribe.cpp GGUF model. The default is Nemotron Speech Streaming English 0.6B (730 MB), placed at:

```
~/.local/share/com.pais.handy/models/nemotron-speech-streaming-en-0.6b-Q8_0.gguf
```

Download it from `handy-computer/nemotron-speech-streaming-en-0.6b-gguf`. Do not use NVIDIA's `nemotron-speech-streaming-en-0.6b.q8_0.gguf`; it is a NeMo-Speech.cpp conversion and transcribe.cpp rejects it with `unsupported architecture`. Parakeet Unified English 0.6B also works in buffered mode (see [docs/configuration.md](docs/configuration.md)).

### Release binary

Releases include static x86_64 musl binaries (`sttpipe`, `sttpipe-worker`), bundled plugins, docs and licenses. After downloading the tarball and `SHA256SUMS`:

```sh
sha256sum -c SHA256SUMS
tar xzf sttpipe-vX.Y.Z-x86_64-unknown-linux-musl.tar.gz
install -Dm755 sttpipe-vX.Y.Z-x86_64-unknown-linux-musl/bin/sttpipe ~/.local/bin/sttpipe
install -Dm755 sttpipe-vX.Y.Z-x86_64-unknown-linux-musl/bin/sttpipe-worker ~/.local/bin/sttpipe-worker
```

The release binaries need only PipeWire, `wtype` and Wayland at runtime. Bundled plugins are embedded in the binary; the tarball's `plugins/` directory is for customising them.

### Nix

`nix build .#sttpipe` builds both binaries (`x86_64-linux` and `aarch64-linux`). For Home Manager and systemd user services, see [docs/installation.md](docs/installation.md).

### Build from source

```sh
cargo build --release -p sttpipe --manifest-path native/Cargo.toml
cargo build --release -p sttpipe-worker --manifest-path native/Cargo.toml
# optional Vulkan backend:
# cargo build --release -p sttpipe-worker --manifest-path native/Cargo.toml --features vulkan
```

The Nix dev shell (`nix develop` or direnv) provides CMake, libclang, Zig and Vulkan headers for optional worker backends. Dev binaries land in `native/target/release/`; `just build`, `just worker` and `just worker-vulkan` wrap these commands, and `just build-static-musl` builds the static release binaries.

`sttpipe` finds the worker on `PATH`, beside its own executable, or at `native/target/release/sttpipe-worker`. Set `stt_worker_bin` to override. At startup the worker should log `worker model ready: ... (backend=..., arch=...)`.

## Documentation

- [docs/configuration.md](docs/configuration.md): config keys, model tuning, hooks, cues, spoken commands and pause.
- [docs/troubleshooting.md](docs/troubleshooting.md): common failures and their causes.
- [docs/development.md](docs/development.md): tests, worker protocol and releases.
- [docs/architecture.md](docs/architecture.md): layers, crate map, data flow and extension surfaces.
- [docs/api.md](docs/api.md): Lua plugin API v2, actions, events, commands, display items, jobs and failure semantics.
- [docs/protocol.md](docs/protocol.md): Unix socket protocol v2.
- [docs/design.md](docs/design.md): design principles.
- [docs/installation.md](docs/installation.md): Home Manager and systemd setup.

## License

MIT OR Apache-2.0, at your option. See `LICENSE-MIT` and `LICENSE-APACHE`.
