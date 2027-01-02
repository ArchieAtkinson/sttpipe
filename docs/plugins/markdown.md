# markdown

Default plugin. Formats tagged text as Markdown, provides the block commands and the `marker` command, and writes the marker log.

## Tags and formatting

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

## Markers

`command marker` allocates the next `[Mn]`, finishes the current segment, types `[Mn] `, then uses `Esc`, `Ctrl-s`, `i` to save the jumplist position and return to insert mode. The previous segment's text and tag are logged to `markers_path` (default `$XDG_STATE_HOME/sttpipe/markers.md`), one line per marker: `- [M<n>] YYYY-MM-DD HH:MM:SS [tag] — text`. Numbers continue from the highest in the file. Empty segments log `(no utterance)`.

## Commands and keybinds

| Key | Command |
|---|---|
| `m` | `marker` |
| `b` | `bullet` |
| `n` | `numbered` |
| `q` | `quote` |
| `h` | `heading` |

## Configuration

| Key | Default | Notes |
|---|---|---|
| `markers_path` | `$XDG_STATE_HOME/sttpipe/markers.md` | Marker log file. |
