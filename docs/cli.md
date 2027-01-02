# CLI

```
sttpipe [--config PATH] <command>
```

| Command | What it does |
|---|---|
| `serve [--overlay]` | Run the daemon. `--overlay` also starts the overlay. |
| `overlay` | Run the overlay as a standalone panel. |
| `leader` | Open the keybind palette and run one bind. |
| `session-toggle` | Start capture, or stop and finish the last segment. |
| `tag <name>` | Set the tag. |
| `output-mode <mode>` | Switch between `stream`, `segment` and `draft` while idle. |
| `command <name> [key=value ...]` | Run a plugin command. Values are strings. |
| `status` | Print `<state> <tag>`, for example `recording thought`. |

`--config PATH` must come before the subcommand.

`sttpipe serve` listens on `$XDG_RUNTIME_DIR/sttpipe.sock` and starts the transcription worker. The socket protocol is in [protocol.md](protocol.md).

## Compositor binds

Commands can be bound in the compositor. This Niri example uses the default plugins:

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

`end-paragraph` comes from `dictation`; `marker`, `bullet`, `numbered`, `quote` and `heading` come from `markdown`.
