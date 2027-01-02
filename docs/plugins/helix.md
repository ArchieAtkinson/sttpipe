# helix

Default plugin. Types committed output through the `input` service and handles the keystrokes for markers and jumplist saves.

- Generic targets (no matching `[[route]]`) use the default `wtype` backend; newlines are sent as separate `Return` key presses.
- Routed targets (a matched route, for example a Zellij pane running Helix) receive the text as one bracketed paste. Before the first text of a batch it sends `Escape` then `i` to guarantee insert mode, so streamed chunks append in order.
- Consecutive `append` ops in the same segment are coalesced into one batch; `replace` sends `BackSpace` per removed character before the new text.
- Commands: `type_marker` (types `[Mn] ` then `Esc`, `Ctrl-s`, `i`) and `jumplist` (`Esc`, `Ctrl-s`, `i`). Leader keys: `j` (`jumplist`) and `t` (`type_marker`).
- An input failure is fatal: it logs `input failed: ...` and calls `vb.fail`.

## Configuration

| Key | Values | Default |
|---|---|---|
| `plugin_config.helix.leave_mode` | `insert`, `normal` | `insert` |
| `wtype_bin` | path or binary name | `wtype` |
| `key_delay_ms` | non-negative integer | `25` |
| `input` | backend table | `{ backend = "wtype" }` |
| `route` | list of route tables | `[]` |

On a routed target, `leave_mode = "normal"` sends a trailing `Escape` after each batch.
