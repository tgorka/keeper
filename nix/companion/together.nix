# keeper and T3 Code's pinned server in one package (docs/companion.md): keeper
# as nix/package.nix makes it, with the server's `t3` and its systemd user unit
# beside it. keeper and keeperd learn where `t3` is (`KEEPER_COMPANION_CLI`,
# unless the person set it). The server stays its own store path under its own
# licence; keeper alone never depends on it.
{
  lib,
  symlinkJoin,
  makeWrapper,
  keeper,
  companion,
}:
symlinkJoin {
  name = lib.concatStringsSep "-" (
    [ "keeper-with-companion" ] ++ lib.optional (keeper ? version) keeper.version
  );
  paths = [ keeper ];
  nativeBuildInputs = [ makeWrapper ];

  # As ./package.nix: only ever built on the machine that uses it.
  preferLocalBuild = true;
  allowSubstitutes = false;

  # keeper's lib/systemd/user is a link into its own store path, and its
  # keeperd unit names its own keeperd: here both are this package's.
  postBuild = ''
    for program in keeper keeperd; do
      wrapProgram $out/bin/$program \
        --set-default KEEPER_COMPANION_CLI ${lib.getExe companion}
    done
    ln -s ${lib.getExe companion} $out/bin/t3

    units=$out/share/systemd/user
    rm $out/lib/systemd/user $units/keeperd.service
    ln -s ../../share/systemd/user $out/lib/systemd/user
    substitute ${keeper}/${keeper.passthru.keeperdUnit} $units/keeperd.service \
      --replace-fail "ExecStart=${keeper}/bin/keeperd" "ExecStart=$out/bin/keeperd"
    if [ -e $units/keeper-key.service ]; then
      rm $units/keeper-key.service
      substitute ${keeper}/lib/systemd/user/keeper-key.service $units/keeper-key.service \
        --replace-fail "ExecStart=${keeper}/bin/keeperd" "ExecStart=$out/bin/keeperd"
    fi
    ln -s ${companion}/lib/systemd/user/keeper-companion.service $units/keeper-companion.service
  '';

  # Where the modules find both units (nix/module.nix, nix/home-manager.nix).
  passthru = {
    inherit (keeper.passthru) keeperdUnit;
    companionUnit = "lib/systemd/user/keeper-companion.service";
  };

  # Both programs' licences, so nixpkgs asks for the same consent as for the
  # server alone, and no build farm takes it for free software.
  meta = {
    description = "keeper with T3 Code's pinned server beside it, a separate program under its own licence";
    license = lib.toList (keeper.meta.license or [ ]) ++ lib.toList (companion.meta.license or [ ]);
    platforms = [ "x86_64-linux" ];
    hydraPlatforms = [ ];
    mainProgram = "keeper";
  };
}
