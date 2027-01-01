# Installing with Home Manager

voice-bridge ships a Home Manager module that installs the package and runs the daemon and overlay as systemd user services. Replace `OWNER` with the repository owner.

## Flake input

```nix
{
  inputs.voice-bridge.url = "github:OWNER/voice-bridge";
}
```

Import the module in your Home Manager configuration:

```nix
{ inputs, ... }:
{
  imports = [ inputs.voice-bridge.homeModules.default ];
  # or: inputs.voice-bridge.homeModules.voice-bridge
}
```

Enable and configure the service:

```nix
{
  services.voice-bridge = {
    enable = true;
    overlay.enable = true; # default
    settings = {
      model_path = "~/.local/share/com.pais.handy/models/nemotron-speech-streaming-en-0.6b-Q8_0.gguf";
      output_mode = "stream";
    };
  };
}
```

`settings` is written to `~/.config/voice-bridge/config.toml` by Home Manager. The module does not download models; place the GGUF file yourself and point `model_path` at it (or rely on the default path described in the README). The installed binaries still need the model at runtime.

When `settings` is omitted or set to `null`, the module does not manage `config.toml`; create and edit `~/.config/voice-bridge/config.toml` by hand as described in the README.

## Runtime requirements

- Wayland compositor with `wlr-layer-shell` support for the overlay.
- PipeWire (`pw-record`, `pw-play`) on `PATH`. The module does not install PipeWire; enable and configure it separately.
- `wtype`, which the module adds to `home.packages`.
- The STT model files referenced by your configuration.

## Services

The module creates two systemd user services bound to `graphical-session.target`:

- `voice-bridge.service` runs `voice-bridge serve`.
- `voice-bridge-overlay.service` runs `voice-bridge overlay` when `overlay.enable` is true. It is ordered after the daemon but does not require it, so it can show `OFF` while the daemon starts.

Check status and logs:

```sh
systemctl --user status voice-bridge voice-bridge-overlay
journalctl --user -u voice-bridge -f
```

Both units need the graphical session environment (`WAYLAND_DISPLAY`) because the daemon invokes `wtype`. Configuration is read at startup, so after editing `settings` (or an unmanaged `config.toml`), restart both units until hot reload exists:

```sh
systemctl --user restart voice-bridge.service voice-bridge-overlay.service
```

## Niri fallback

On compositors that do not start `graphical-session.target`, or where `WAYLAND_DISPLAY` is missing from the systemd user manager environment, start both units from the compositor's startup configuration and import the environment first:

```sh
systemctl --user import-environment WAYLAND_DISPLAY XDG_CURRENT_DESKTOP && systemctl --user start voice-bridge.service voice-bridge-overlay.service
```

For example, in Niri's `config.kdl`:

```kdl
spawn-at-startup "sh" "-c" "systemctl --user import-environment WAYLAND_DISPLAY XDG_CURRENT_DESKTOP && systemctl --user start voice-bridge.service voice-bridge-overlay.service"
```

This is a fallback for setups without a usable `graphical-session.target`; the default is the normal Home Manager systemd user integration.
