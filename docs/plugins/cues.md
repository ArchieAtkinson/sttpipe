# cues

Default plugin. Plays generated tones for tags, commands and events.

## Configuration

Settings live under `[plugin_config.cues]`. Unknown keys, unknown tone names and invalid values abort startup.

| Key | Value | Defaults |
|---|---|---|
| `tones` | `{ <name> = { freq = <number>, duration_ms = <number> } }` | Built-in tones below. |
| `tag_cues` | `{ <tag> = <tone> }` | `prose`, `comment`, `thought`. |
| `command_cues` | `{ <command> = <tone> }` | `marker → marker`, `end-paragraph → paragraph`. |
| `event_cues` | `{ <event> = <tone> }` | `error → error`, `command_error → error`. |

Built-in tones:

| Tone | Hz | Duration (ms) |
|---|---|---|
| `prose` | 660 | 90 |
| `comment` | 520 | 90 |
| `thought` | 440 | 120 |
| `marker` | 880 | 60 |
| `paragraph` | 740 | 100 |
| `error` | 220 | 220 |

A cue plays on session start and tag changes for a mapped tag (while not idle), on any mapped command, and on any mapped event.

```toml
[plugin_config.cues.tones]
note = { freq = 600, duration_ms = 80 }

[plugin_config.cues.tag_cues]
note = "note"
```

`sttpipe command cue name=<tone>` plays any defined tone explicitly; an unknown name does nothing. Generated WAVs are cached in `cue_dir` by tone name and played with `player_cmd`.
