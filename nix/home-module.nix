{ self }:
{ config, lib, pkgs, ... }:
let
  cfg = config.services.sttpipe;
  tomlFormat = pkgs.formats.toml { };
in
{
  options.services.sttpipe = {
    enable = lib.mkEnableOption "sttpipe local dictation daemon and overlay";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.sttpipe;
      description = "The sttpipe package to install and run.";
    };

    settings = lib.mkOption {
      type = lib.types.nullOr tomlFormat.type;
      default = null;
      description = ''
        Optional TOML settings written to
        {file}`~/.config/sttpipe/config.toml`. When null the config file
        is left unmanaged.
      '';
    };

    overlay.enable = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = "Run the standalone sttpipe overlay as a user service.";
    };
  };

  config = lib.mkIf cfg.enable {
    home.packages = lib.unique [ cfg.package pkgs.wtype ];

    xdg.configFile = lib.mkIf (cfg.settings != null) {
      "sttpipe/config.toml".source =
        tomlFormat.generate "sttpipe-config.toml" cfg.settings;
    };

    systemd.user.services.sttpipe = {
      Unit = {
        Description = "sttpipe dictation daemon";
        After = [ "graphical-session.target" ];
        PartOf = [ "graphical-session.target" ];
      };
      Install.WantedBy = [ "graphical-session.target" ];
      Service = {
        ExecStart = "${cfg.package}/bin/sttpipe serve";
        Restart = "on-failure";
        RestartSec = 2;
      };
    };

    systemd.user.services.sttpipe-overlay = lib.mkIf cfg.overlay.enable {
      Unit = {
        Description = "sttpipe floating overlay";
        After = [ "graphical-session.target" "sttpipe.service" ];
        PartOf = [ "graphical-session.target" ];
      };
      Install.WantedBy = [ "graphical-session.target" ];
      Service = {
        ExecStart = "${cfg.package}/bin/sttpipe overlay";
        Restart = "on-failure";
        RestartSec = 2;
      };
    };
  };
}
