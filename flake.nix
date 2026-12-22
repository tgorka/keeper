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
      release = pkgs.lib.importJSON ./nix/release.json;

      # T3 Code's server is not free software as a whole (docs/companion.md).
      # Naming it here is the consent nixpkgs asks for, for these two packages:
      # a person who builds one of them by name fetches it from its makers.
      companionPkgs = import nixpkgs {
        inherit system;
        config.allowUnfreePredicate =
          pkg:
          builtins.elem (nixpkgs.lib.getName pkg) [
            "t3code-server"
            "keeper-with-companion"
          ];
      };

      # A package that cannot be built yet says why when it is built, not when
      # it is evaluated, so `nix flake check` and `nix flake show` still pass
      # over the whole flake. It names keeper's program as the real package
      # does, so `lib.getExe` over it (the module's `autostart`) evaluates and
      # the person reaches this sentence at build instead of a getExe error.
      refusal =
        name: message:
        pkgs.runCommand name {
          meta.mainProgram = "keeper";
          # As the real package names keeperd's unit, so the modules'
          # `daemon.enable` evaluates and the person reaches this sentence at
          # build instead of the modules' assertion.
          passthru.keeperdUnit = "lib/systemd/user/keeperd.service";
        } ''
          echo ${pkgs.lib.escapeShellArg message} >&2
          exit 1
        '';
    in
    {
      packages.${system} = {
        # The published release tarball pinned in nix/release.json; until a
        # release carries one (`hash` is null) it refuses with how to build
        # one locally.
        keeper =
          if release.hash == null then
            refusal "keeper-not-pinned-yet" ''
              keeper: no Linux release tarball is pinned in nix/release.json yet.
              Build one with scripts/build-linux.sh and install it with
                KEEPER_TARBALL=$PWD/dist-linux/keeper-<version>-x86_64-linux.tar.gz nix build --impure .#keeper-local
              (docs/linux.md).''
          else
            keeperFor pkgs;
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
            refusal "keeper-local-needs-a-tarball" "keeper-local: set KEEPER_TARBALL to a tarball from scripts/build-linux.sh and pass --impure"
          else
            pkgs.callPackage ./nix/package.nix {
              localTarball = builtins.path {
                path = tarball;
                name = "keeper-local.tar.gz";
              };
            };

        # T3 Code's server, the version pinned in nix/companion/t3.json: a
        # separate program, fetched from its own release page by hash and never
        # part of a keeper release (docs/companion.md).
        companion = companionPkgs.callPackage ./nix/companion/package.nix { };

        # keeper and that server with one command, for a machine without T3 Code.
        keeper-with-companion = self.packages.${system}.companion.withKeeper self.packages.${system}.keeper;
        keeper-local-with-companion =
          self.packages.${system}.companion.withKeeper
            self.packages.${system}.keeper-local;
      };

      overlays.default = final: _prev: { keeper = keeperFor final; };

      # `imports = [ keeper.nixosModules.default ]; programs.keeper.enable = true;`
      nixosModules.default = import ./nix/module.nix self;

      # The same options under home-manager, for a host that is not NixOS (or a
      # NixOS that configures keeper per user):
      # `imports = [ keeper.homeManagerModules.default ]; programs.keeper.enable = true;`
      # (`web.enable`, `daemon.enable` and `companion.enable` as in the NixOS module, at the user's level).
      homeManagerModules.default = import ./nix/home-manager.nix self;

      # The journey art's encoders (RJ/AD-9): `scripts/journey-art.sh` runs in
      # this shell, so the derived AVIF and WebP files come from the libavif and
      # libwebp of the nixpkgs flake.lock pins. Build-time tools only: nothing
      # here is linked into keeper. libavif is BSD-2-Clause, libwebp
      # BSD-3-Clause.
      #
      # Unlike the package, the shell is offered on every system keeper is
      # developed on, so the Mac path derives with the same pinned encoders.
      devShells =
        nixpkgs.lib.genAttrs
          [
            "x86_64-linux"
            "aarch64-linux"
            "aarch64-darwin"
          ]
          (
            shellSystem:
            let
              shellPkgs = nixpkgs.legacyPackages.${shellSystem};
            in
            {
              art = shellPkgs.mkShell {
                packages = [
                  shellPkgs.libavif
                  shellPkgs.libwebp
                ];
              };
            }
          );

      # For home-manager: `home.packages = [ keeper.packages.x86_64-linux.default ];`
      apps.${system}.default = {
        type = "app";
        program = "${self.packages.${system}.keeper}/bin/keeper";
      };
    };
}
