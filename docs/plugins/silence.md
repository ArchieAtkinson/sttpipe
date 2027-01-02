# silence

Default plugin. Watches the gap between committed tokens via the `speech` service's last-activity sample, emits generic silence events and drives the `silence.speaking` overlay light.

- While recording, after `timeout_ms` without a token, a silence stretch starts with `silence_start` (`data = {}`) at the tick sample.
- Every `tick_ms` while silent emits `silence_tick` with cumulative `{ silent_ms }`.
- A committed token ends the stretch with `silence_end` (`{ silent_ms, reason = "speech" }`); stopping while silent emits it with `reason = "session_stop"`.
- No silence events are emitted while idle. Stretches persist across tag changes and boundaries.
- The `silence.speaking` light is on when a committed token arrives and off when the timeout passes.

Without this plugin there are no silence events (and `pause` has nothing to consume).

## Configuration

Settings live under `[plugin_config.silence]`.

| Key | Type | Default |
|---|---|---|
| `timeout_ms` | positive integer | `1000` |
| `tick_ms` | positive integer | `250` |
