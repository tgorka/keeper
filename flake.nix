{
  description = "keeper: Matrix messenger, notes and drives in one window (x86_64 Linux package)";

  # nixos-unstable: what nixarchy (Omarchy on NixOS) follows. A NixOS config
  # that pins its own nixpkgs can say `keeper.inputs.nixpkgs.follows = "nixpkgs"`.
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      system = "x86_64-linux";
      pkgs = nixpkgs.legacyPackages.${system};
      keeperFor = pkgs': pkgs'.callPackage ./nix/package.nix { };
    in
    {
      packages.${system} = {
        # The published release tarball pinned in nix/release.json.
        keeper = keeperFor pkgs;
        default = self.packages.${system}.keeper;

        # A tarball built here by scripts/build-linux.sh, for testing before a
        # release: `KEEPER_TARBALL=/abs/path/keeper-…-x86_64-linux.tar.gz
        # nix build --impure .#keeper-local`. Impure on purpose — the tarball
        # is not in the flake's source tree.
        keeper-local =
          let
            tarball = builtins.getEnv "KEEPER_TARBALL";
          in
          if tarball == "" then
            # Refuse at build time, not evaluation, so `nix flake show` and
            # `nix flake check` still list the flake.
            pkgs.runCommand "keeper-local-needs-a-tarball" { } ''
              echo "keeper-local: set KEEPER_TARBALL to a tarball from scripts/build-linux.sh and pass --impure" >&2
              exit 1
            ''
          else
            pkgs.callPackage ./nix/package.nix {
              localTarball = builtins.path {
                path = tarball;
                name = "keeper-local.tar.gz";
              };
            };
      };

      overlays.default = final: _prev: { keeper = keeperFor final; };

      # `imports = [ keeper.nixosModules.default ]; programs.keeper.enable = true;`
      nixosModules.default = import ./nix/module.nix self;

      # For home-manager: `home.packages = [ keeper.packages.x86_64-linux.default ];`
      apps.${system}.default = {
        type = "app";
        program = "${self.packages.${system}.keeper}/bin/keeper";
      };
    };
}
