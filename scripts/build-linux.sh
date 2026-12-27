#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# Build keeper for x86_64 Linux and pack it as the release tarball the Nix
# package (`flake.nix`, `nix/package.nix`) installs:
#
#   keeper-<version>-x86_64-linux.tar.gz
#     keeper-<version>/bin/keeper          the app (Tauri, WebKitGTK)
#     keeper-<version>/bin/keeper-cli      the headless command line
#     keeper-<version>/bin/keeperd         keeper's background service (no window)
#     keeper-<version>/bin/keeper-web-host the browser's native-messaging host
#     keeper-<version>/lib/systemd/user/keeperd.service   its systemd user unit
#     keeper-<version>/lib/systemd/user/keeper-key.service   the unit of the keeper of the key
#     keeper-<version>/share/applications/dev.tgorka.keeper.desktop
#     keeper-<version>/share/applications/dev.tgorka.keeper.companion.desktop
#     keeper-<version>/share/icons/hicolor/{32x32,128x128,256x256}/apps/dev.tgorka.keeper.png
#     keeper-<version>/share/doc/keeper/{NOTICE,LICENSE,build-sha.txt}
#
# The binaries are linked against this host's glibc, GTK3, WebKitGTK 4.1 and
# libsoup 3; the Nix package re-points them at nixpkgs' copies with
# autoPatchelfHook and wraps them with wrapGAppsHook3, so the tarball itself
# carries no library. Reproducible inputs: the tag's commit (stamped into
# build-sha.txt and the binary through scripts/lib/build-sha.sh), bun.lock,
# Cargo.lock and rust-toolchain.toml.
#
# Usage: scripts/build-linux.sh [out-dir]     (default: dist-linux/)
# CARGO_BUILD_JOBS limits parallelism on a small host (e.g. 2).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$REPO_ROOT"

if [ "$(uname -s)" != "Linux" ] || [ "$(uname -m)" != "x86_64" ]; then
  echo "error: build-linux.sh builds the x86_64 Linux app on an x86_64 Linux host" >&2
  exit 1
fi
for tool in bun cargo rustc pkg-config tar sha256sum python3; do
  command -v "$tool" >/dev/null || { echo "error: $tool is required" >&2; exit 1; }
done
for lib in webkit2gtk-4.1 gtk+-3.0 libsoup-3.0 gstreamer-1.0 dbus-1; do
  pkg-config --exists "$lib" || { echo "error: development files for $lib are missing (see docs/linux.md)" >&2; exit 1; }
done

OUT_DIR="$(mkdir -p "${1:-dist-linux}" && cd "${1:-dist-linux}" && pwd)"
CONF="src-tauri/crates/keeper/tauri.conf.json"
LINUX_CONF="src-tauri/crates/keeper/tauri.linux.conf.json"
VERSION="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["version"])' "$CONF")"
NAME="keeper-$VERSION"

# The commit this build is, for the binary and the tarball alike.
. "$SCRIPT_DIR/lib/build-sha.sh"
BUILD_SHA="$(keeper_stamp_build_sha "$REPO_ROOT")"
echo "==> keeper $VERSION for x86_64 Linux, build ${BUILD_SHA:-unknown}"

# keeper-cli and keeper-web-host, packed beside the app (not Tauri sidecars on
# Linux).
bash scripts/build-keeper-cli.sh

# keeperd, keeper's background service: no GTK, no webview (KD/AD-13).
# keeperd reads its build id at compile time (`option_env!`, no build.rs).
if [ -n "${BUILD_SHA:-}" ]; then
  KEEPER_BUILD_SHA="$BUILD_SHA" cargo build --release --manifest-path src-tauri/Cargo.toml -p keeperd
else
  cargo build --release --manifest-path src-tauri/Cargo.toml -p keeperd
fi

# The frontend and the app, without a bundle: the tarball is the package.
# --ignore-scripts: the only lifecycle script is `prepare` (lefthook), which a
# build has no use for and which refuses where core.hooksPath is set.
bun install --frozen-lockfile --ignore-scripts
# The Linux file merged LAST: the CLI already merges tauri.linux.conf.json into
# the default file, but an explicit `--config tauri.conf.json` (what the
# package.json scripts pass) would be merged over it again and bring back the
# macOS sidecar list.
bun run tauri build --no-bundle --config "$CONF" --config "$LINUX_CONF"

TARGET_DIR="$(cargo metadata --manifest-path src-tauri/Cargo.toml --format-version 1 --no-deps \
  | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')"
APP="$TARGET_DIR/release/keeper"
DAEMON="$TARGET_DIR/release/keeperd"
CLI="src-tauri/crates/keeper/binaries/keeper-cli-x86_64-unknown-linux-gnu"
WEB_HOST="src-tauri/crates/keeper/binaries/keeper-web-host-x86_64-unknown-linux-gnu"
for product in "$APP" "$DAEMON" "$CLI" "$WEB_HOST"; do
  [ -x "$product" ] || { echo "error: expected product not found at $product" >&2; exit 1; }
done

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
ROOT="$STAGE/$NAME"
install -Dm755 "$APP" "$ROOT/bin/keeper"
install -Dm755 "$CLI" "$ROOT/bin/keeper-cli"
install -Dm755 "$DAEMON" "$ROOT/bin/keeperd"
install -Dm755 "$WEB_HOST" "$ROOT/bin/keeper-web-host"
# The unit names /usr/bin/keeperd; the Nix package and keeper's Settings switch
# point it at their own keeperd (docs/linux.md § keeper's background service).
install -Dm644 deploy/linux/keeperd.service "$ROOT/lib/systemd/user/keeperd.service"
# The keeper of the key, the same program in a unit of its own. Nothing starts it yet.
install -Dm644 deploy/linux/keeper-key.service "$ROOT/lib/systemd/user/keeper-key.service"
install -Dm644 deploy/linux/dev.tgorka.keeper.desktop "$ROOT/share/applications/dev.tgorka.keeper.desktop"
install -Dm644 deploy/linux/dev.tgorka.keeper.companion.desktop "$ROOT/share/applications/dev.tgorka.keeper.companion.desktop"
ICONS="src-tauri/crates/keeper/icons"
install -Dm644 "$ICONS/32x32.png" "$ROOT/share/icons/hicolor/32x32/apps/dev.tgorka.keeper.png"
install -Dm644 "$ICONS/128x128.png" "$ROOT/share/icons/hicolor/128x128/apps/dev.tgorka.keeper.png"
install -Dm644 "$ICONS/128x128@2x.png" "$ROOT/share/icons/hicolor/256x256/apps/dev.tgorka.keeper.png"
install -Dm644 NOTICE "$ROOT/share/doc/keeper/NOTICE"
install -Dm644 LICENSE "$ROOT/share/doc/keeper/LICENSE"
printf '%s\n' "${BUILD_SHA:-unknown}" >"$ROOT/share/doc/keeper/build-sha.txt"

TARBALL="$OUT_DIR/$NAME-x86_64-linux.tar.gz"
# Deterministic archive: sorted names, fixed owner and mtime (the commit's).
MTIME="$(git log -1 --format=%ct 2>/dev/null || echo 0)"
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$MTIME" \
  -C "$STAGE" -cf - "$NAME" | gzip -n >"$TARBALL"
(cd "$OUT_DIR" && sha256sum "$(basename "$TARBALL")" >"$(basename "$TARBALL").sha256")

# No file of T3 Code, the companion's own program, in what keeper ships: the
# tarball, and the frontend the app carries compressed inside (docs/companion.md).
python3 "$SCRIPT_DIR/check-companion-not-shipped.py" dist "$TARBALL"

# The hash Nix pins (nix/release.json): SRI form of the tarball's sha256.
SRI="$(python3 -c 'import base64,hashlib,sys; print("sha256-" + base64.b64encode(hashlib.sha256(open(sys.argv[1], "rb").read()).digest()).decode())' "$TARBALL")"
echo "==> $TARBALL"
echo "==> sha256 (SRI, for nix/release.json): $SRI"
