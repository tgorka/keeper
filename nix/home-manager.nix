# Home Manager module: `programs.keeper.enable = true;` installs keeper for
# one user; `programs.keeper.web.enable = true;` writes the user-level
# native-messaging host manifests through which Chromium and Google Chrome
# start keeper's browser host for keeper's extension (KD/AD-6, KD/AD-13):
# `~/.config/{chromium,google-chrome}/NativeMessagingHosts/` on Linux,
# `~/Library/Application Support/{Chromium,Google/Chrome}/NativeMessagingHosts/`
# on macOS; and on Linux `programs.keeper.daemon.enable = true;` starts keeper's
# background service, `keeperd`, with every graphical session: the package's
# systemd user unit, linked under ~/.config/systemd/user and wanted by
# `graphical-session.target` (KD/AD-12, KD/AD-13), and
# `programs.keeper.companion.enable = true;` runs T3 Code's pinned server for
# keeper's companion (docs/companion.md). For a host that is not
# NixOS, or a NixOS that configures keeper per user; on NixOS the system module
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
  inherit (pkgs.stdenv.hostPlatform) isDarwin isLinux system;
  webManifest = import ./web-manifest.nix {
    inherit self lib;
    host = cfg.web.hostPath;
  };
  manifestFile = dir: {
    "${dir}/NativeMessagingHosts/${webManifest.fileName}".text = webManifest.text;
  };
  shipsUnit = cfg.package != null && (cfg.package.passthru.keeperdUnit or null) != null;
  withCompanion = cfg.companion.enable && isLinux && shipsUnit && cfg.companion.package != null;
  package = if withCompanion then cfg.companion.package.withKeeper cfg.package else cfg.package;
  # A unit of the package, linked where systemd looks and wanted by `target`.
  userUnit = name: path: target: {
    "systemd/user/${name}" = {
      source = "${package}/${path}";
      # home-manager's own unit switch reloads the user manager too; this
      # covers a switch run with `systemd.user.startServices` off. Only
      # where the user's bus is reachable (not in a build or a chroot).
      onChange = ''
        if [ -S "''${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/bus" ]; then
          run ${pkgs.systemd}/bin/systemctl --user daemon-reload || true
        fi
      '';
    };
    "systemd/user/${target}.wants/${name}".source = "${package}/${path}";
  };
in
{
  options.programs.keeper = {
    enable = lib.mkEnableOption "keeper";

    package = lib.mkOption {
      type = lib.types.nullOr lib.types.package;
      default = self.packages.${system}.keeper or null;
      defaultText = lib.literalExpression "keeper.packages.\${system}.keeper or null";
      description = ''
        The keeper package to install; `null` installs none (macOS, where
        keeper is the app bundle).
      '';
    };

    web.enable = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = ''
        Let Chromium and Google Chrome start keeper's browser host
        (`keeper-web-host`) for keeper's extension, through user-level
        native-messaging host manifests that admit only the pinned extension.
        keeper answers the extension only while Settings › Agents › Local socket
        has both the socket and "Let keeper's browser extension use keeper" on.
      '';
    };

    web.hostPath = lib.mkOption {
      type = lib.types.str;
      default =
        if cfg.package != null then
          "${cfg.package}/bin/keeper-web-host"
        else
          "/Applications/keeper.app/Contents/MacOS/keeper-web-host";
      defaultText = lib.literalExpression ''"''${cfg.package}/bin/keeper-web-host"'';
      description = "The absolute path of `keeper-web-host` the manifests name.";
    };

    daemon.enable = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = ''
        Linux: start keeper's background service, `keeperd`, with every
        graphical session: the package's systemd user unit `keeperd.service`
        (it runs this package's `keeperd --service`), linked from the package
        so it survives garbage collection with it. It holds keeper's data and
        answers `keeper-cli` and MCP clients while keeper's window is closed,
        under the same switches in keeper's Settings (the local socket stays
        off until you turn it on). On macOS the LaunchAgent is keeper's own
        (Settings), not this option's.
      '';
    };

    companion.enable = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = ''
        Linux: install T3 Code's server beside keeper and run it from login,
        as the systemd user unit `keeper-companion.service` on 127.0.0.1:3773
        with the home `~/.t3`. For a machine without T3 Code only: where T3
        Code has its own service, or another T3 Code uses that home, the unit
        does not run. T3 Code is a separate program by T3 Tools, Inc., not
        affiliated with keeper; it is fetched from its own release page, and
        parts of it are not free software. keeper connects to it only while
        the companion is on in keeper's Settings. On macOS use T3 Code's own
        service (docs/companion.md).
      '';
    };

    companion.package = lib.mkOption {
      type = lib.types.nullOr lib.types.package;
      default = self.packages.${system}.companion or null;
      defaultText = lib.literalExpression "keeper.packages.\${system}.companion or null";
      description = "The T3 Code server to run: the version keeper was tested with.";
    };
  };

  config = lib.mkIf cfg.enable (
    lib.mkMerge [
      { home.packages = lib.optional (package != null) package; }
      (lib.mkIf (cfg.web.enable && isLinux) {
        xdg.configFile = manifestFile "chromium" // manifestFile "google-chrome";
      })
      (lib.mkIf (cfg.web.enable && isDarwin) {
        home.file =
          manifestFile "Library/Application Support/Chromium"
          // manifestFile "Library/Application Support/Google/Chrome";
      })
      (lib.mkIf cfg.daemon.enable {
        assertions = [
          {
            assertion = isLinux;
            message = "programs.keeper.daemon.enable is a systemd user unit and needs Linux; on macOS keeper's Settings registers its LaunchAgent.";
          }
          {
            assertion = shipsUnit;
            message = "programs.keeper.daemon.enable needs a keeper package that ships keeperd and its systemd user unit (passthru.keeperdUnit); programs.keeper.package is null or does not.";
          }
        ];
      })
      (lib.mkIf (cfg.daemon.enable && isLinux && shipsUnit) {
        xdg.configFile = userUnit "keeperd.service" package.passthru.keeperdUnit "graphical-session.target";
      })
      {
        assertions = [
          {
            assertion = !cfg.companion.enable || withCompanion;
            message = "programs.keeper.companion.enable needs x86_64 Linux and a keeper package that ships keeperd and its systemd user unit (passthru.keeperdUnit); on macOS use T3 Code's own service (docs/companion.md).";
          }
        ];
      }
      (lib.mkIf withCompanion {
        xdg.configFile =
          userUnit "keeper-companion.service" package.passthru.companionUnit
            "default.target";
      })
    ]
  );
}
