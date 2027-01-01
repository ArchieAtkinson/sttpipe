# Installing with Home Manager

sttpipe (Speech To Text Pipeline) ships a Home Manager module that installs the package and runs the daemon and overlay as systemd user services.

## Flake input

```nix
{
  inputs.sttpipe.url = "github:ArchieAtkinson/sttpipe";
}
```

Import the module in your Home Manager configuration:

```nix
{ inputs, ... }:
{
  imports = [ inputs.sttpipe.homeModules.default ];
  # or: inputs.sttpipe.homeModules.sttpipe
}
```

Enable and configure the service:

```nix
{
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

`settings` is written to `~/.config/sttpipe/config.toml` by Home Manager. The module does not download models; place the GGUF file yourself and point `model_path` at it (or rely on the default path described in the README). The installed binaries still need the model at runtime.

When `settings` is omitted or set to `null`, the module does not manage `config.toml`; create and edit `~/.config/sttpipe/config.toml` by hand as described in the README.

## Runtime requirements

- Wayland compositor with `wlr-layer-shell` support for the overlay.
- PipeWire (`pw-record`, `pw-play`) on `PATH`. The module does not install PipeWire; enable and configure it separately.
- `wtype`, which the module adds to `home.packages`.
- The STT model files referenced by your configuration.

## Services

The module creates two systemd user services bound to `graphical-session.target`:

- `sttpipe.service` runs `sttpipe serve`.
- `sttpipe-overlay.service` runs `sttpipe overlay` when `overlay.enable` is true. It is ordered after the daemon but does not require it, so it can show `OFF` while the daemon starts.

Check status and logs:

```sh
systemctl --user status sttpipe sttpipe-overlay
journalctl --user -u sttpipe -f
```

Both units need the graphical session environment (`WAYLAND_DISPLAY`) because the daemon invokes `wtype`. Configuration is read at startup, so after editing `settings` (or an unmanaged `config.toml`), restart both units until hot reload exists:

```sh
systemctl --user restart sttpipe.service sttpipe-overlay.service
```

## Niri fallback

On compositors that do not start `graphical-session.target`, or where `WAYLAND_DISPLAY` is missing from the systemd user manager environment, start both units from the compositor's startup configuration and import the environment first:

```sh
systemctl --user import-environment WAYLAND_DISPLAY XDG_CURRENT_DESKTOP && systemctl --user start sttpipe.service sttpipe-overlay.service
```

For example, in Niri's `config.kdl`:

```kdl
spawn-at-startup "sh" "-c" "systemctl --user import-environment WAYLAND_DISPLAY XDG_CURRENT_DESKTOP && systemctl --user start sttpipe.service sttpipe-overlay.service"
```

This is a fallback for setups without a usable `graphical-session.target`; the default is the normal Home Manager systemd user integration.

## Migrating from voice-bridge

This project was previously named `voice-bridge`. To migrate an existing installation:

1. Stop and disable the old units: `systemctl --user disable --now voice-bridge.service voice-bridge-overlay.service`.
2. In Home Manager, rename `services.voice-bridge` to `services.sttpipe` and update the flake input to `inputs.sttpipe` with `homeModules.default` (or `homeModules.sttpipe`).
3. If config or state was not Home Manager-managed, move the old directories by hand: `~/.config/voice-bridge` to `~/.config/sttpipe`, and `~/.local/state/voice-bridge` (or `$XDG_STATE_HOME/voice-bridge`) to `sttpipe` under the same parent. Move the `voice-bridge` cues directory under `$XDG_CACHE_HOME` as well if you keep the cue cache.
4. Update Niri bind and startup commands to invoke `sttpipe` instead of `voice-bridge`.
5. Remove any stale old socket: `$XDG_RUNTIME_DIR/voice-bridge.sock` or `/tmp/voice-bridge-<uid>.sock`.
6. Rebuild, switch Home Manager, and start `sttpipe.service` and `sttpipe-overlay.service`.
