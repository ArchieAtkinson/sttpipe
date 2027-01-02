# Plugins

Bundled Lua plugins. By default `plugins = ["dictation", "markdown", "helix", "hooks", "cues", "silence"]`; `commands` and `pause` are opt-in. A name resolves to `<plugin_dir>/<name>.lua` if present, otherwise to the bundled copy embedded in the binary. The plugin API itself is documented in [docs/api.md](../api.md).

| Plugin | Default | What it does |
|---|---|---|
| [dictation](dictation.md) | yes | Starting `prose` tag and the `end-paragraph` command. |
| [markdown](markdown.md) | yes | Tag formatting, block commands, markers and the marker log. |
| [helix](helix.md) | yes | Types committed text, routes to Zellij/Helix targets and saves jumplist positions. |
| [hooks](hooks.md) | yes | Runs subprocesses for configured events. |
| [cues](cues.md) | yes | Plays generated tones for tags, commands and events. |
| [silence](silence.md) | yes | Emits silence events and drives the `silence.speaking` overlay light. |
| [commands](commands.md) | no | Recognises spoken commands such as `vex mark`. |
| [pause](pause.md) | no | Performs an action after a stretch of silence. |
