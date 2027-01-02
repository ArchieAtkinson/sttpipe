# dictation

Default plugin. Sets the starting tag and provides the `end-paragraph` command.

- On `startup` and `session_start`, the tag is set to `prose` unless `prose` is already active. A tag explicitly chosen while idle is kept for the next session.
- After `session_stop` or an idle `error`, the tag returns to `prose`.
- `command end-paragraph` creates a paragraph boundary (`paragraph_end = true`) and continues in `prose`.

No configuration keys.
