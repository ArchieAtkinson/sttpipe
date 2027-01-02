# pause

Opt-in plugin that performs one action after a stretch of silence. Add `"pause"` to `plugins` after `silence`.

It consumes `silence_tick` events and performs at most one action per silence stretch once `silent_ms >= pause_ms` and at least one new STT token has arrived since the session started or its previous action. An empty or noise-only pause does nothing, and it never acts on `silence_end` or while idle. Actions apply asynchronously, so a boundary can land slightly after speech resumes.

| `action` | Effect |
|---|---|
| `paragraph` (default) | runs `command end-paragraph` |
| `marker` | runs `command marker` |
| `tag` | sets the tag to `tag` |
| `stop` | runs `session-toggle` (stops the session) |
| `none` | does nothing |

When `emit_marker = true`, it emits a generic `silence` event with `{ duration_ms }` before acting.

## Configuration

Settings live under `[plugin_config.pause]`. Unknown keys abort startup.

| Key | Type | Default |
|---|---|---|
| `pause_ms` | positive integer | `1500` |
| `action` | `paragraph`, `marker`, `tag`, `stop` or `none` | `paragraph` |
| `tag` | non-empty string | required for `action = "tag"` |
| `emit_marker` | boolean | `false` |
