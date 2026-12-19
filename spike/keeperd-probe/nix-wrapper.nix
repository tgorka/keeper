# Spike D2.1 (audit I6 b): package the probe exactly as nix/package.nix wraps
# keeper (wrapGAppsHook3, dontWrapGApps, wrapGApp "$out/bin/keeper"), at
# keeper's flake-pinned nixpkgs, to check the inherited fd survives the wrapper.
#   nix build --impure --no-link --print-out-paths --expr \
#     '(import ./nix-wrapper.nix { probe = builtins.path { path = ./target/debug/keeperd-probe; name = "keeperd-probe"; }; })'
# Then: keeperd-probe daemon --data-dir D --child-exe <out>/bin/keeper --child-arg shell
#   --child-arg --data-dir --child-arg D --child-arg --no-window --exit-with-child
{ probe }:
let
  flake = builtins.getFlake ("path:" + toString ../..);
  pkgs = import flake.inputs.nixpkgs { system = "x86_64-linux"; };
in pkgs.stdenv.mkDerivation {
  name = "keeperd-probe-wrapgapp";
  dontUnpack = true;
  nativeBuildInputs = [ pkgs.wrapGAppsHook3 ];
  buildInputs = [ pkgs.gtk3 ];
  dontStrip = true; dontPatchELF = true;
  installPhase = ''
    mkdir -p $out/bin
    cp ${probe} $out/bin/keeper
    chmod +x $out/bin/keeper
  '';
  preFixup = ''
    gappsWrapperArgs+=(--prefix PATH : ${pkgs.lib.makeBinPath [ pkgs.xdg-utils ]})
  '';
  dontWrapGApps = true;
  postFixup = ''
    wrapGApp "$out/bin/keeper"
  '';
}
