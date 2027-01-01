{ self }:
{ config, lib, pkgs, ... }:
let
  cfg = config.services.voice-bridge;
  tomlFormat = pkgs.formats.toml { };
in
{
  options.services.voice-bridge = {
    enable = lib.mkEnableOption "voice-bridge local dictation daemon and overlay";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.voice-bridge;
      description = "The voice-bridge package to install and run.";
    };

    settings = lib.mkOption {
      type = lib.types.nullOr tomlFormat.type;
      default = null;
      description = ''
        Optional TOML settings written to
        {file}`~/.config/voice-bridge/config.toml`. When null the config file
        is left unmanaged.
      '';
    };

    overlay.enable = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = "Run the standalone voice-bridge overlay as a user service.";
    };
  };

  config = lib.mkIf cfg.enable {
    home.packages = [ pkgs.wtype ];

    xdg.configFile = lib.mkIf (cfg.settings != null) {
      "voice-bridge/config.toml".source =
        tomlFormat.generate "voice-bridge-config.toml" cfg.settings;
    };

    systemd.user.services.voice-bridge = {
      Unit = {
        Description = "voice-bridge dictation daemon";
        After = [ "graphical-session.target" ];
        PartOf = [ "graphical-session.target" ];
      };
      Install.WantedBy = [ "graphical-session.target" ];
      Service = {
        ExecStart = "${cfg.package}/bin/voice-bridge serve";
        Restart = "on-failure";
        RestartSec = 2;
      };
    };

    systemd.user.services.voice-bridge-overlay = lib.mkIf cfg.overlay.enable {
      Unit = {
        Description = "voice-bridge floating overlay";
        After = [ "graphical-session.target" "voice-bridge.service" ];
        PartOf = [ "graphical-session.target" ];
      };
      Install.WantedBy = [ "graphical-session.target" ];
      Service = {
        ExecStart = "${cfg.package}/bin/voice-bridge overlay";
        Restart = "on-failure";
        RestartSec = 2;
      };
    };
  };
}
