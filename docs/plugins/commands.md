# commands

Opt-in transformer that recognises fixed spoken commands in committed STT text. Add it before other transformers:

```toml
plugins = ["commands", "dictation", "markdown", "helix", "hooks", "cues", "silence"]
```

It holds the guard word until the next word arrives, drops command tokens from typed output, and raises the matching action. Spoken phrases use the guard `vex` (case and surrounding punctuation ignored). The full default vocabulary is in `plugins/commands.lua`:

| Action | Default phrases |
|---|---|
| `marker` | mark, marker |
| `paragraph` | blank, paragraph, para |
| `prose` | norm, text, prose, pros |
| `comment` | note, comment |
| `thought` | thought, think |
| `bullet` | bullet, bullets |
| `numbered` | numbered |
| `quote` | quote, quotation |
| `heading` | heading, header |
| `delete_word` / `_2` / `_3` | scratch that, delete last word, delete word / delete last two words, delete two words / delete last three words, delete three words |
| `delete_sentence` / `_2` / `_3` | delete last sentence, delete sentence / delete last two sentences, delete two sentences / delete last three sentences, delete three sentences |
| `delete_char` | delete last character, delete character |
| `delete_paragraph` | delete last paragraph, delete paragraph, drop paragraph |
| `delete_segment` | delete last segment, delete segment, delete last utterance |
| `delete_all` | delete everything, clear draft, clear everything, erase draft, wipe draft |
| `accept_draft` | send it, send draft, accept draft |
| `discard_draft` | discard draft, drop draft |
| `undo_draft` | undo last, undo draft |

The short one-syllable words are defaults; longer alternatives are aliases. The guard may appear anywhere; only `guard + phrase` is consumed. On a prefix mismatch the held tokens are released in order; segment end releases held tokens without triggering.

Commands match when their final word is committed by streaming STT, roughly 0.5–1 s after speech. The action applies at the current capture sample, so a boundary can land after you have started the next words. Tokens committed after the command in the old segment are held and released into the next segment, so speech after `vex mark` or `vex blank` is typed after the marker or break. If a tag command names the active tag, no boundary is created and following text is not held. Timeline tokens and hook payloads record raw STT tokens; typed text, segment text and the marker log use transformed text.

## Configuration

Settings live under the top-level `[commands]` table (not `plugin_config`). Ambiguous or empty phrase lists and unknown keys abort startup.

| Key | Type | Default |
|---|---|---|
| `guard` | string | `vex` |
| `phrases` | action to list of alternative phrases | Table above |

Unspecified phrase keys keep their defaults.
