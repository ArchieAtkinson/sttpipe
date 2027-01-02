# Overlay

```sh
sttpipe serve --overlay   # starts the overlay as a child and stops it with the daemon
sttpipe overlay           # standalone panel
```

The overlay is a small always-on-top panel at the top centre of the output. It takes no keyboard focus, pointer input passes through, and it shows `OFF` when the daemon is unreachable. Dictation works without it. If the overlay cannot start, `serve --overlay` logs the failure and dictation continues.

Default items are:

| Item | Shows |
|---|---|
| `state` | `REC`, `IDLE` or `OFF`, with a dot. |
| `tag` | The active tag. |
| `silence.speaking` | A light while speech is detected. |

The `draft` card appears in [draft mode](draft-mode.md) even when not listed. Items and their order are set with `overlay_items` in the config; see [configuration.md](configuration.md).
