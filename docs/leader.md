# Leader key

`sttpipe leader` opens a short-lived palette that lists the keybinds declared by loaded plugins, grouped by plugin, and runs the chosen bind. Bind it in your compositor like any other command; it is never required by the persistent overlay. For Niri:

```kdl
Mod+Space { spawn "sttpipe" "leader"; }
```

The palette grabs the keyboard, opens its own layer surface, queries the daemon, and exits after dispatching the chosen bind, pressing `Escape`, or going idle for `leader_timeout_ms` (default 2000; typing resets the timer). v1 shows one navigation level: group nodes with children are displayed as submenus but are not walked into. Plugins declare their binds with the `keybinds` table described in [api.md](api.md#keybind-declarations).

![The leader palette growing out of the overlay pill and settling open](demos/leader.gif)

The bundled plugins ship a default palette:

| Plugin | Keys |
|---|---|
| `dictation` | `enter` (end paragraph), `s` (session toggle), `1`/`2`/`3` (prose, comment and thought tags) |
| `markdown` | `m`, `b`, `n`, `q`, `h` (marker, bullet, numbered, quote, heading) |
| `helix` | `j`, `t` (jumplist, type marker) |

Add or override binds in `plugin_dir` copies of those plugins.

## Configuration

| Key | Default | Notes |
|---|---|---|
| `leader_timeout_ms` | `2000` | Idle-cancel timeout, reset on each key. |
