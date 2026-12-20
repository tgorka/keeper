# NixOS module: `programs.keeper.enable = true;` installs keeper, registers its
# `keeper://` link handler through the package's desktop entry, (by default)
# runs a Secret Service so a sign-in survives a reboot, with
# `programs.keeper.autostart = true;` starts keeper's window at login, and with
# `programs.keeper.daemon.enable = true;` starts keeper's background service,
# `keeperd`, with every graphical session (a systemd user unit).
self:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.programs.keeper;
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

    secretService = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        Run gnome-keyring as the session's Secret Service. keeper keeps its
        sign-ins there; without any Secret Service it falls back to the kernel
        session keyring, which forgets them at every reboot. Turn this off if
        the desktop already provides one (KWallet, an Omarchy profile that
        enables gnome-keyring itself).
      '';
    };

    autostart = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = ''
        Start keeper when a graphical session starts, through an XDG autostart
        entry (`/etc/xdg/autostart/dev.tgorka.keeper.desktop`) that runs the
        package's wrapped `bin/keeper`. A Nix install has no "Launch at login"
        switch in keeper's Settings: the switch would write the unwrapped binary
        of one store generation, which starts without the wrapper's environment
        and disappears at the next garbage collection. Under Hyprland without a
        session manager that runs XDG autostart, add `exec-once = keeper` to the
        Hyprland config instead.
      '';
    };

    daemon.enable = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = ''
        Start keeper's background service, `keeperd`, with every graphical
        session: the package's systemd user unit `keeperd.service`, wanted by
        `graphical-session.target`, which runs this package's `keeperd
        --service`. It holds keeper's data and answers `keeper-cli` and MCP
        clients while keeper's window is closed, under the same switches in
        keeper's Settings (the local socket stays off until you turn it on).
        This is daemon mode's switch on NixOS; keeper's Settings shows it and
        says it is set by your system configuration. Independent of
        `autostart`, which starts the window.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = !cfg.daemon.enable || (cfg.package.passthru.keeperdUnit or null) != null;
        message = "programs.keeper.daemon.enable needs a keeper package that ships keeperd and its systemd user unit (passthru.keeperdUnit); this one does not.";
      }
    ];
    environment.systemPackages = [ cfg.package ];
    # The unit comes from the package (it names the package's own keeperd),
    # and the session target wants it: no unit file of ours to drift.
    systemd.packages = lib.mkIf cfg.daemon.enable [ cfg.package ];
    systemd.user.services.keeperd = lib.mkIf cfg.daemon.enable {
      wantedBy = [ "graphical-session.target" ];
    };
    services.gnome.gnome-keyring.enable = lib.mkIf cfg.secretService (lib.mkDefault true);
    environment.etc."xdg/autostart/dev.tgorka.keeper.desktop" = lib.mkIf cfg.autostart {
      text = ''
        [Desktop Entry]
        Type=Application
        Name=keeper
        Comment=Start keeper at login
        Exec=${lib.getExe cfg.package}
        Icon=dev.tgorka.keeper
        Terminal=false
        NoDisplay=true
        X-GNOME-Autostart-enabled=true
      '';
    };
  };
}
