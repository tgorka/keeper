# Home Manager module: `programs.keeper.enable = true;` installs keeper for
# one user, and `programs.keeper.web.enable = true;` writes the user-level
# native-messaging host manifests through which Chromium and Google Chrome
# start keeper's browser host for keeper's extension (KD/AD-6, KD/AD-13):
# `~/.config/{chromium,google-chrome}/NativeMessagingHosts/` on Linux,
# `~/Library/Application Support/{Chromium,Google/Chrome}/NativeMessagingHosts/`
# on macOS.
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
  };

  config = lib.mkIf cfg.enable (
    lib.mkMerge [
      { home.packages = lib.optional (cfg.package != null) cfg.package; }
      (lib.mkIf (cfg.web.enable && isLinux) {
        xdg.configFile = manifestFile "chromium" // manifestFile "google-chrome";
      })
      (lib.mkIf (cfg.web.enable && isDarwin) {
        home.file =
          manifestFile "Library/Application Support/Chromium"
          // manifestFile "Library/Application Support/Google/Chrome";
      })
    ]
  );
}
