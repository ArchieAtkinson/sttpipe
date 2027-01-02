# sttpipe

Disclosure: code written by AI, directed by a Human.

Speech To Text Pipeline (sttpipe) is a local dictation tool for Wayland. It records audio, transcribes it with a local model and types the text into the focused window. Lua plugins control formatting and other behaviour, and an optional overlay shows status.

![Rendered dictation streaming into an editor while the overlay shows the active tag and the keybind strip highlights each chord](docs/demos/streaming-tags.gif)

*Rendered from a scripted scenario, not a screen recording.*

## Usage

```sh
sttpipe serve --overlay   # start the daemon and overlay
sttpipe session-toggle    # start or stop dictation
```

Speak, and committed text is typed into the focused window. Bind commands in your compositor to control it from the keyboard:

```kdl
binds {
    Mod+1 { spawn "sttpipe" "tag" "prose"; }
    Mod+2 { spawn "sttpipe" "tag" "comment"; }
    Mod+3 { spawn "sttpipe" "tag" "thought"; }
    Mod+4 { spawn "sttpipe" "command" "bullet"; }
    Mod+5 { spawn "sttpipe" "command" "quote"; }
    Mod+A { spawn "sttpipe" "session-toggle"; }
    Mod+Return { spawn "sttpipe" "command" "end-paragraph"; }
    Mod+M { spawn "sttpipe" "command" "marker"; }
    Mod+Space { spawn "sttpipe" "leader"; }
}
```

`sttpipe leader` opens a palette of plugin keybinds; see [docs/leader.md](docs/leader.md). The starting tag is `prose`. Tags change formatting through the `markdown` plugin. All commands are in [docs/cli.md](docs/cli.md).

## Plugins

Each plugin is a Lua script, loaded in the order given by `plugins`. Audio is captured, transcribed by a worker process, and passed to plugins as events.

| Plugin | Default | What it does |
|---|---|---|
| [`dictation`](docs/plugins/dictation.md) | yes | Sets the starting tag to `prose` and provides `end-paragraph`. |
| [`markdown`](docs/plugins/markdown.md) | yes | Formats tagged text and provides markers. |
| [`helix`](docs/plugins/helix.md) | yes | Types committed text. |
| [`hooks`](docs/plugins/hooks.md) | yes | Runs subprocesses for configured events. |
| [`cues`](docs/plugins/cues.md) | yes | Plays tones for tags, commands and events. |
| [`silence`](docs/plugins/silence.md) | yes | Emits silence events and drives the speaking light. |
| [`commands`](docs/plugins/commands.md) | no | Recognises spoken commands. |
| [`pause`](docs/plugins/pause.md) | no | Performs an action after a stretch of silence. |

See [docs/plugins/](docs/plugins/README.md) for details.

## Install

### Requirements

| Requirement | Needed for |
|---|---|
| Linux on Wayland with `wlr-layer-shell` (for example Niri) | The overlay and the leader palette. |
| `libxkbcommon` | Leader key handling. |
| PipeWire (`pw-record`, `pw-play`) | Recording and cue tones. |
| `wtype` | Typing text. |
| A transcribe.cpp GGUF model | Transcription. |

### Model

The default model is Nemotron Speech Streaming English 0.6B (730 MB). Download it to the default path:

```sh
mkdir -p ~/.config/sttpipe/models
curl -L -o ~/.config/sttpipe/models/nemotron-speech-streaming-en-0.6b-Q8_0.gguf \
  https://huggingface.co/handy-computer/nemotron-speech-streaming-en-0.6b-gguf/resolve/main/nemotron-speech-streaming-en-0.6b-Q8_0.gguf
```

Do not use NVIDIA's `nemotron-speech-streaming-en-0.6b.q8_0.gguf`; it is a NeMo-Speech.cpp conversion and transcribe.cpp rejects it with `unsupported architecture`.

### Release binary

Releases include static x86_64 musl binaries (`sttpipe`, `sttpipe-worker`), bundled plugins, docs and licenses. After downloading the tarball and `SHA256SUMS`:

```sh
sha256sum -c SHA256SUMS
tar xzf sttpipe-vX.Y.Z-x86_64-unknown-linux-musl.tar.gz
install -Dm755 sttpipe-vX.Y.Z-x86_64-unknown-linux-musl/bin/sttpipe ~/.local/bin/sttpipe
install -Dm755 sttpipe-vX.Y.Z-x86_64-unknown-linux-musl/bin/sttpipe-worker ~/.local/bin/sttpipe-worker
```

### Nix

Run it directly from the flake:

```sh
nix shell github:ArchieAtkinson/sttpipe#sttpipe -c sttpipe serve --overlay
```

`nix build .#sttpipe` builds both binaries (`x86_64-linux` and `aarch64-linux`). For Home Manager and systemd user services, see [docs/installation.md](docs/installation.md).

### Build from source

```sh
cargo build --release -p sttpipe --manifest-path native/Cargo.toml
cargo build --release -p sttpipe-worker --manifest-path native/Cargo.toml
```

More build details are in [docs/development.md](docs/development.md).

## Documentation

| Document | Contents |
|---|---|
| [CLI](docs/cli.md) | Commands and compositor binds. |
| [Configuration](docs/configuration.md) | Configuration keys and model settings. |
| [Plugins](docs/plugins/README.md) | One page per bundled plugin. |
| [Overlay](docs/overlay.md) | The status panel. |
| [Leader key](docs/leader.md) | The keybind palette. |
| [Draft mode](docs/draft-mode.md) | Draft mode and its commands. |
| [Installation](docs/installation.md) | Home Manager and systemd setup. |
| [Troubleshooting](docs/troubleshooting.md) | Common failures and their causes. |
| [Development](docs/development.md) | Building, tests, worker protocol, releases and other developer docs. |

## License

MIT OR Apache-2.0, at your option. See `LICENSE-MIT` and `LICENSE-APACHE`.
