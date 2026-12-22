# T3 Code's server for keeper's companion (docs/companion.md): the standalone
# `t3` of the release pinned in t3.json, fetched from T3 Code's own release
# page. A separate program by T3 Tools, Inc., not affiliated with keeper.
#
# keeper never redistributes it. Parts of the archive are "all rights
# reserved", so nothing built here goes into a keeper release or a public
# cache (scripts/check-companion-not-shipped.py checks the releases).
{
  lib,
  stdenv,
  callPackage,
  fetchurl,
  autoPatchelfHook,
  vulkan-loader,
  pin ? lib.importJSON ./t3.json,
}:

let
  inherit (stdenv.hostPlatform) system;
in
stdenv.mkDerivation (finalAttrs: {
  pname = "t3code-server";
  inherit (pin) version;
  src = fetchurl {
    inherit (pin.archives.${system} or (throw "keeper pins no T3 Code server for ${system}")) url hash;
  };

  nativeBuildInputs = [ autoPatchelfHook ];
  buildInputs = [
    stdenv.cc.cc.lib
    # Speech recognition on the GPU.
    vulkan-loader
  ];
  # Prebuilt modules for musl, never loaded here.
  autoPatchelfIgnoreMissingDeps = [ "libc.musl-x86_64.so.1" ];

  dontConfigure = true;
  dontBuild = true;
  # `t3` is Node with the server appended: stripped, it is only Node.
  dontStrip = true;
  # Every file but the native ones stays as its makers published it.
  dontPatchShebangs = true;

  # Only ever fetched and built on the machine that uses it.
  preferLocalBuild = true;
  allowSubstitutes = false;

  installPhase = ''
    runHook preInstall
    mkdir -p $out/libexec $out/bin
    cp -r . $out/libexec/t3code-server
    ln -s ../libexec/t3code-server/t3 $out/bin/t3
    install -m755 ${./service.sh} $out/libexec/keeper-companion
    install -Dm644 ${./keeper-companion.service} $out/lib/systemd/user/keeper-companion.service
    substituteInPlace $out/lib/systemd/user/keeper-companion.service \
      --replace-fail "ExecStart=/usr/bin/t3" "ExecStart=$out/bin/t3" \
      --replace-fail "=/usr/libexec/" "=$out/libexec/" \
      --replace-fail "=-/usr/libexec/" "=-$out/libexec/"
    runHook postInstall
  '';

  doInstallCheck = true;
  installCheckPhase = ''
    runHook preInstallCheck
    HOME=$TMPDIR $out/bin/t3 --version | grep -F "$version"
    runHook postInstallCheck
  '';

  # `withKeeper keeper` is keeper and this server in one package. It comes from
  # here so that whoever allowed this package's unfree parts allowed them there.
  passthru.withKeeper =
    keeper:
    callPackage ./together.nix {
      inherit keeper;
      companion = finalAttrs.finalPackage;
    };

  meta = {
    description = "T3 Code's server, a separate program that keeper's companion connects to";
    homepage = "https://github.com/pingdotgg/t3code";
    license = with lib.licenses; [
      mit
      # lamejs, heic-to
      lgpl3Only
      # @anthropic-ai/claude-agent-sdk, @cursor/sdk
      unfree
    ];
    sourceProvenance = [ lib.sourceTypes.binaryNativeCode ];
    platforms = [ "x86_64-linux" ];
    hydraPlatforms = [ ];
    mainProgram = "t3";
  };
})
