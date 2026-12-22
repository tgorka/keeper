# NixOS module: `programs.keeper.enable = true;` installs keeper, registers its
# `keeper://` link handler through the package's desktop entry, (by default)
# runs a Secret Service so a sign-in survives a reboot, with
# `programs.keeper.autostart = true;` starts keeper's window at login, with
# `programs.keeper.web.enable = true;` Chromium and Google Chrome may start
# keeper's browser host for keeper's extension (KD/AD-6), with
# `programs.keeper.daemon.enable = true;` starts keeper's background service,
# `keeperd`, with every graphical session (a systemd user unit), and with
# `programs.keeper.companion.enable = true;` runs T3 Code's pinned server for
# keeper's companion (docs/companion.md).
self:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.programs.keeper;
  package =
    if cfg.companion.enable then cfg.companion.package.withKeeper cfg.package else cfg.package;
  webManifest = import ./web-manifest.nix {
    inherit self lib;
    host = "${cfg.package}/bin/keeper-web-host";
  };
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

    web.enable = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = ''
        Let Chromium and Google Chrome start keeper's browser host
        (`keeper-web-host`) for keeper's extension: writes the native-messaging
        host manifests `/etc/chromium/native-messaging-hosts/dev.tgorka.keeper.json`
        and `/etc/opt/chrome/native-messaging-hosts/dev.tgorka.keeper.json`,
        pointing at the package's `bin/keeper-web-host` and admitting only the
        pinned extension. keeper answers the extension only while Settings ›
        Agents › Local socket has both the socket and "Let keeper's browser
        extension use keeper" on; a Nix install writes no manifest of its own.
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

    companion.enable = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = ''
        Install T3 Code's server beside keeper and run it for each person who
        logs in: the systemd user unit `keeper-companion.service`, wanted by
        `default.target`, on 127.0.0.1:3773 with the home `~/.t3`. For a
        machine without T3 Code only: where T3 Code has its own service, or
        another T3 Code uses that home, the unit does not run. T3 Code is a
        separate program by T3 Tools, Inc., not affiliated with keeper; it is
        fetched from its own release page, and parts of it are not free
        software. keeper connects to it only while the companion is on in
        keeper's Settings (docs/companion.md).
      '';
    };

    companion.package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.companion;
      defaultText = lib.literalExpression "keeper.packages.\${system}.companion";
      description = "The T3 Code server to run: the version keeper was tested with.";
    };
  };

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = !cfg.daemon.enable || pkgs.stdenv.hostPlatform.isLinux;
        message = "programs.keeper.daemon.enable is a systemd user unit and needs Linux.";
      }
      {
        assertion = !cfg.daemon.enable || (cfg.package.passthru.keeperdUnit or null) != null;
        message = "programs.keeper.daemon.enable needs a keeper package that ships keeperd and its systemd user unit (passthru.keeperdUnit); this one does not.";
      }
      {
        assertion = !cfg.companion.enable || (cfg.package.passthru.keeperdUnit or null) != null;
        message = "programs.keeper.companion.enable needs a keeper package that ships keeperd and its systemd user unit (passthru.keeperdUnit); this one does not.";
      }
    ];
    environment.systemPackages = [ package ];
    # The units come from the package (each names the package's own program),
    # and a target wants them: no unit file of ours to drift.
    systemd.packages = lib.mkIf (cfg.daemon.enable || cfg.companion.enable) [ package ];
    systemd.user.services.keeperd = lib.mkIf cfg.daemon.enable {
      wantedBy = [ "graphical-session.target" ];
    };
    systemd.user.services.keeper-companion = lib.mkIf cfg.companion.enable {
      wantedBy = [ "default.target" ];
      # Agents run with the person's own PATH, not a service's.
      enableDefaultPath = false;
    };
    services.gnome.gnome-keyring.enable = lib.mkIf cfg.secretService (lib.mkDefault true);
    environment.etc."chromium/native-messaging-hosts/${webManifest.fileName}" =
      lib.mkIf cfg.web.enable webManifest.etc;
    environment.etc."opt/chrome/native-messaging-hosts/${webManifest.fileName}" =
      lib.mkIf cfg.web.enable webManifest.etc;
    environment.etc."xdg/autostart/dev.tgorka.keeper.desktop" = lib.mkIf cfg.autostart {
      text = ''
        [Desktop Entry]
        Type=Application
        Name=keeper
        Comment=Start keeper at login
        Exec=${lib.getExe package}
        Icon=dev.tgorka.keeper
        Terminal=false
        NoDisplay=true
        X-GNOME-Autostart-enabled=true
      '';
    };
  };
}
