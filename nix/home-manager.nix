# home-manager module: `programs.keeper.enable = true;` installs keeper into
# the user's profile, and `programs.keeper.daemon.enable = true;` starts
# keeper's background service, `keeperd`, with every graphical session: the
# package's systemd user unit, linked under ~/.config/systemd/user and wanted
# by `graphical-session.target` (KD/AD-13). For a host that is not NixOS, or a
# NixOS that configures keeper per user; on NixOS the system module
# (`nixosModules.default`) offers the same options.
self:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.programs.keeper;
  unit = "${cfg.package}/${cfg.package.passthru.keeperdUnit or "lib/systemd/user/keeperd.service"}";
in
{
  options.programs.keeper = {
    enable = lib.mkEnableOption "keeper";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.keeper;
      defaultText = lib.literalExpression "keeper.packages.\${system}.keeper";
      description = "The keeper package to install.";
    };

    daemon.enable = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = ''
        Start keeper's background service, `keeperd`, with every graphical
        session: the package's systemd user unit `keeperd.service` (it runs
        this package's `keeperd --service`), linked from the package so it
        survives garbage collection with it. It holds keeper's data and
        answers `keeper-cli` and MCP clients while keeper's window is closed,
        under the same switches in keeper's Settings (the local socket stays
        off until you turn it on).
      '';
    };
  };

  config = lib.mkIf cfg.enable (
    lib.mkMerge [
      { home.packages = [ cfg.package ]; }
      (lib.mkIf cfg.daemon.enable {
        assertions = [
          {
            assertion = (cfg.package.passthru.keeperdUnit or null) != null;
            message = "programs.keeper.daemon.enable needs a keeper package that ships keeperd and its systemd user unit (passthru.keeperdUnit); this one does not.";
          }
        ];
        xdg.configFile."systemd/user/keeperd.service".source = unit;
        xdg.configFile."systemd/user/graphical-session.target.wants/keeperd.service".source = unit;
      })
    ]
  );
}
