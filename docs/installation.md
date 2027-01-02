# Installing with Home Manager

sttpipe ships a Home Manager module that installs the package and runs the daemon and overlay as systemd user services.

## Flake input

```nix
{
  inputs.sttpipe.url = "github:ArchieAtkinson/sttpipe";
}
```

Import the module and enable the service:

```nix
{ inputs, ... }:
{
  imports = [ inputs.sttpipe.homeModules.default ]; # or homeModules.sttpipe
  services.sttpipe = {
    enable = true;
    overlay.enable = true; # default
    settings = {
      model_path = "~/.local/share/com.pais.handy/models/nemotron-speech-streaming-en-0.6b-Q8_0.gguf";
      output_mode = "stream";
    };
  };
}
```

`settings` is written to `~/.config/sttpipe/config.toml`. The module does not download models; place the GGUF file yourself and point `model_path` at it (or use the default path in the README). When `settings` is omitted or `null`, the module leaves `config.toml` unmanaged.

## Runtime requirements and services

- A Wayland compositor with `wlr-layer-shell` support for the overlay and the `sttpipe leader` palette.
- `libxkbcommon` (`libxkbcommon.so.0`) at runtime for `sttpipe leader` key handling. The Nix package wraps `sttpipe` with `libxkbcommon` on `LD_LIBRARY_PATH`; on non-Nix Linux installs provide the system `libxkbcommon` package.
- PipeWire (`pw-record`, `pw-play`) on `PATH`; enable it separately.
- `wtype`, which the module adds to `home.packages`.
- The STT model files referenced by your configuration.

The module creates two systemd user services bound to `graphical-session.target`: `sttpipe.service` runs `sttpipe serve`, and `sttpipe-overlay.service` runs `sttpipe overlay` when `overlay.enable` is true. The overlay is ordered after the daemon but does not require it, and shows `OFF` while the daemon starts.

```sh
systemctl --user status sttpipe sttpipe-overlay
journalctl --user -u sttpipe -f
systemctl --user restart sttpipe.service sttpipe-overlay.service
```

Both units need the graphical session environment (`WAYLAND_DISPLAY`) because the daemon invokes `wtype`. Configuration is read at startup, so restart both units after editing `settings` or an unmanaged `config.toml`.

## Niri fallback

On compositors that do not start `graphical-session.target`, or where `WAYLAND_DISPLAY` is missing from the systemd user manager environment, import the environment and start the units from the compositor:

```sh
systemctl --user import-environment WAYLAND_DISPLAY XDG_CURRENT_DESKTOP && systemctl --user start sttpipe.service sttpipe-overlay.service
```

In Niri's `config.kdl`:

```kdl
spawn-at-startup "sh" "-c" "systemctl --user import-environment WAYLAND_DISPLAY XDG_CURRENT_DESKTOP && systemctl --user start sttpipe.service sttpipe-overlay.service"
```

This is only a fallback for setups without a usable `graphical-session.target`; the default is normal Home Manager systemd user integration.
