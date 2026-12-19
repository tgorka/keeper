# keeper for x86_64 Linux, from the release tarball `scripts/build-linux.sh`
# makes (docs/linux.md). A binary package: the tarball's executables are
# linked against a stock distribution's GTK3 / WebKitGTK 4.1 / libsoup 3, and
# autoPatchelfHook points them at nixpkgs' copies; wrapGAppsHook3 gives the
# webview its GIO modules (TLS through glib-networking), GStreamer plugins for
# media, schemas and icons.
#
# `release` (nix/release.json) names the published tarball and its hash;
# `localTarball` overrides it with a local one (the flake's `keeper-local`).
{
  lib,
  stdenv,
  fetchurl,
  autoPatchelfHook,
  wrapGAppsHook3,
  webkitgtk_4_1,
  gtk3,
  libsoup_3,
  glib,
  glib-networking,
  cairo,
  pango,
  gdk-pixbuf,
  atk,
  harfbuzz,
  librsvg,
  dbus,
  openssl,
  zlib,
  libayatana-appindicator,
  gst_all_1,
  xdg-utils,
  localTarball ? null,
  release ? lib.importJSON ./release.json,
}:

let
  published =
    if release.hash == null then
      throw ''
        keeper: no Linux release tarball is pinned in nix/release.json yet.
        Build one with scripts/build-linux.sh and install it with
          KEEPER_TARBALL=$PWD/dist-linux/keeper-<version>-x86_64-linux.tar.gz nix build --impure .#keeper-local
        (docs/linux.md).''
    else
      fetchurl {
        inherit (release) url hash;
      };
in
stdenv.mkDerivation {
  pname = "keeper";
  inherit (release) version;
  src = if localTarball != null then localTarball else published;

  nativeBuildInputs = [
    autoPatchelfHook
    wrapGAppsHook3
  ];

  buildInputs = [
    webkitgtk_4_1
    gtk3
    libsoup_3
    glib
    glib-networking
    cairo
    pango
    gdk-pixbuf
    atk
    harfbuzz
    librsvg
    dbus
    openssl
    zlib
    gst_all_1.gstreamer
    # The webview's media: base/good cover Ogg/Opus (Matrix voice); the
    # recordings and media a Mac syncs (.mp4/.m4a, H.264/AAC) need libav's
    # decoders and bad's demuxers/parsers; ugly carries the rest of the
    # common formats WebKitGTK reaches for.
    gst_all_1.gst-plugins-base
    gst_all_1.gst-plugins-good
    gst_all_1.gst-plugins-bad
    gst_all_1.gst-plugins-ugly
    gst_all_1.gst-libav
    stdenv.cc.cc.lib
  ];

  # The tray backend dlopens libayatana-appindicator3 at run time; listing it
  # here puts it on the executables' RPATH, which autoPatchelfHook would not do
  # for a library nothing links against.
  runtimeDependencies = [ libayatana-appindicator ];

  dontConfigure = true;
  dontBuild = true;

  installPhase = ''
    runHook preInstall
    mkdir -p $out
    cp -r bin share $out/
    runHook postInstall
  '';

  # Open and reveal go through xdg-open (tauri-plugin-opener) and the portal.
  preFixup = ''
    gappsWrapperArgs+=(--prefix PATH : ${lib.makeBinPath [ xdg-utils ]})
  '';

  # Only the app is wrapped: keeper-cli is no GTK program, and `keeper-cli
  # mcp` keeps only the environment it reads (HOME, XDG_DATA_HOME, PATH, the
  # locale), so a wrapper's GIO/GStreamer variables would only make it run
  # itself again to drop them.
  dontWrapGApps = true;
  postFixup = ''
    wrapGApp "$out/bin/keeper"
  '';

  meta = {
    description = "keeper: Matrix messenger, notes and drives in one window";
    homepage = "https://github.com/tgorka/keeper";
    license = lib.licenses.asl20;
    sourceProvenance = [ lib.sourceTypes.binaryNativeCode ];
    platforms = [ "x86_64-linux" ];
    mainProgram = "keeper";
  };
}
