# NixOS module: `programs.keeper.enable = true;` installs keeper, registers its
# `keeper://` link handler through the package's desktop entry, and (by
# default) runs a Secret Service so a sign-in survives a reboot.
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
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [ cfg.package ];
    services.gnome.gnome-keyring.enable = lib.mkIf cfg.secretService (lib.mkDefault true);
  };
}
