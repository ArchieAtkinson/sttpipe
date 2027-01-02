# Troubleshooting

| Problem | What to check |
|---|---|
| Daemon not responding | `sttpipe serve` logs to stderr. Check `sttpipe status`, `socket_path`, and that `serve` is running. |
| Startup problems | `serve` logs the resolved `focus` provider, input backends, routes and a one-shot detection probe (context, Zellij sessions, focused pane and route match results). |
| Worker or model errors | Look for `worker model ready: ...`. A wrong model path or GGUF conversion causes a worker error and an error tone. |
| No text is typed | `helix` is in `plugins`; `wtype` is available; Helix is focused in insert mode; `output_mode` is not `draft`. |
| Routed targets | With `focus.provider = "niri"` and a matching `[[route]]`, text is pasted into the target pane. Check `niri msg --json focused-window`, the route's `when` matcher and that `backend` is registered. |
| Zellij targets | `zellij` resolves the session from the route or focused window title. If it cannot pick one, output is refused; pin `session` (and optionally `pane`) on the route. |
| Streaming text is wrong at the end | `stream` mode cannot repair already-typed text. Use `segment`, or `draft` to review before typing. |
| Focused window and timing | All typing goes to the focused window. Moving focus or the caret mid-utterance moves later text. Boundaries land on 80 ms capture frames. |
| Plugin failure | A plugin error disables only that plugin and clears its state. Capture, STT and other plugins continue. |
| Capture or worker failure | The session stops, the open segment closes and typed text stays. The error is logged and the error tone plays. |
| Overlay | Needs layer-shell. It shows `OFF` when the daemon is down. Run `sttpipe overlay` to see startup errors. |
| Cues | Check that `player_cmd` exists and `cue_dir` is writable. |
| Hooks and spoken commands | Check `plugins`, exact event names, hook JSON output and `hook_timeout_ms`. Spoken commands need an exact guard and phrase match. |
