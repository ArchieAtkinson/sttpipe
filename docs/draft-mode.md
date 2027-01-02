# Draft mode

With `sttpipe output-mode draft` (or `output_mode = "draft"` in the config), tags and formatting still apply while you speak, but the text is held in a draft buffer instead of being typed. The overlay shows a draft card with the committed text, corrections and the current tail.

Switch modes on a running daemon while idle with `sttpipe output-mode stream|segment|draft`. The change lasts until the daemon restarts. Changing modes while recording is refused.

| Command | What it does |
|---|---|
| `draft.accept` | Type the draft and clear it. Stopping with `session-toggle` also accepts. |
| `draft.discard` | Drop the draft. |
| `draft.undo` | Undo the last edit. |
| `draft.delete_word` | Delete the last word. |
| `draft.delete_sentence` | Delete the last sentence. |
| `draft.delete_char` | Delete the last character. |
| `draft.delete_paragraph` | Delete the last paragraph. |
| `draft.delete_segment` | Delete the last segment. |
| `draft.delete_all` | Delete the whole draft. |

The delete commands accept an optional `count=N` argument. They edit from the end.
