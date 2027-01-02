# hooks

Default plugin. Runs one-shot subprocesses for configured events.

## Configuration

Hooks live under the top-level `[hooks]` table (not `plugin_config`), mapping a non-empty event name to a list of commands:

```toml
[hooks]
segment_final = ["~/bin/notify"]
command = ["~/bin/on-command --flag"]
silence_end = ["~/bin/after-silence"]
```

| Key | Default | Notes |
|---|---|---|
| `hook_timeout_ms` | `2000` | Timeout for each hook command. |

Each command is split shell-style (no shell execution, with `~` expansion) and run with the event JSON on stdin. Stdout must be a JSON list of actions using `append`, `remove`, `replace`, `trigger`, `command` or `event`; `boundary` is not accepted. Non-zero exit, invalid JSON, timeout, spawn errors and unsupported ops are logged and ignored. Completions may apply out of order. See [docs/api.md](../api.md#hooks).
