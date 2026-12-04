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
  tomlFormat = pkgs.formats.toml { };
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

    settings = lib.mkOption {
      type = tomlFormat.type;
      default = { };
      example = lib.literalExpression ''
        {
          style = "split";
          agents.antigravity = "hidden";
          colors.high = "#00C853";
          thresholds.low = 15;
        }
      '';
      description = ''
        Configuration written to `$XDG_CONFIG_HOME/agent-indicator/config.toml`.
        When empty (the default), the file is not managed so settings can be changed from the menu.
        When set, the generated file is read-only and the menu's setting items show "home-manager で管理中".
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    home.packages = [ cfg.package ];

    # The app detects file content changes and reloads within 1 minute, so no service restart is needed.
    xdg.configFile."agent-indicator/config.toml" = lib.mkIf (cfg.settings != { }) {
      source = tomlFormat.generate "agent-indicator-config.toml" cfg.settings;
    };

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
