# home-manager module: `services.agent-indicator.enable = true;`
self:
{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.services.agent-indicator;
in
{
  options.services.agent-indicator = {
    enable = lib.mkEnableOption "agent-indicator, a tray indicator for AI agent rate limits";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
      defaultText = lib.literalExpression "agent-indicator.packages.\${pkgs.stdenv.hostPlatform.system}.default";
      description = "The agent-indicator package to use.";
    };
  };

  config = lib.mkIf cfg.enable {
    home.packages = [ cfg.package ];

    systemd.user.services.agent-indicator = {
      Unit = {
        Description = "Tray indicator for AI agent rate limits";
        PartOf = [ "graphical-session.target" ];
        After = [
          "graphical-session.target"
          "tray.target"
        ];
      };
      Service = {
        ExecStart = lib.getExe cfg.package;
        Restart = "on-failure";
        RestartSec = 5;
      };
      Install.WantedBy = [ "graphical-session.target" ];
    };
  };
}
