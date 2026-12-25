#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# Build keeper-cli (story 123.5, MA/AD-7) and keeper-web-host (story E04 S1,
# KD/AD-6, the browser's native-messaging host) and, on macOS, keeperd
# (story E03 S2, KD/AD-13: keeper's background service, started by the
# LaunchAgent the Settings switch writes), and stage each under the name
# Tauri's bundle.externalBin expects: binaries/<name>-<target triple>. The app
# ships them as keeper.app/Contents/MacOS/keeper-cli, keeper-web-host and
# keeperd. On Linux keeperd is not a sidecar (tauri.linux.conf.json empties
# externalBin): scripts/build-linux.sh builds and packs it itself.
#
# One script, called beside build-keeper-rec.sh at every site that stages the
# shell's sidecars (XR-5): CI's `rust` job, `tauri:build` (CI's `build` job),
# `tauri:dev`, the release, scripts/build-macos-signed.sh and
# scripts/check-macos.sh. tauri-build refuses to run while an externalBin is
# missing, so this runs before anything compiles the shell.
#
# KEEPER_CLI_TARGET overrides the target triple (default: the host's).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$REPO_ROOT"

TARGET="${KEEPER_CLI_TARGET:-$(rustc -vV | sed -n 's/^host: //p')}"
if [ -z "$TARGET" ]; then
  echo "error: could not read the host's target triple from rustc -vV" >&2
  exit 1
fi

echo "==> Building keeper-cli and keeper-web-host (release, $TARGET)"
cargo build --release --manifest-path src-tauri/Cargo.toml -p keeper-cli -p keeper-web-host \
  --target "$TARGET"

NAMES="keeper-cli keeper-web-host"
if [ "$(uname -s)" = "Darwin" ]; then
  # keeperd reads its build id at compile time (`option_env!`, no build.rs):
  # KEEPER_BUILD_SHA when the caller set it, else the stamp the gate and the
  # signed build write before they build (scripts/lib/build-sha.sh).
  DAEMON_SHA="${KEEPER_BUILD_SHA:-}"
  STAMP="src-tauri/crates/keeper/build-sha.txt"
  if [ -z "$DAEMON_SHA" ] && [ -s "$STAMP" ]; then
    DAEMON_SHA="$(cat "$STAMP")"
  fi
  echo "==> Building keeperd (release, $TARGET, build ${DAEMON_SHA:-dev})"
  if [ -n "$DAEMON_SHA" ]; then
    KEEPER_BUILD_SHA="$DAEMON_SHA" cargo build --release --manifest-path src-tauri/Cargo.toml \
      -p keeperd --target "$TARGET"
  else
    cargo build --release --manifest-path src-tauri/Cargo.toml -p keeperd --target "$TARGET"
  fi
  NAMES="$NAMES keeperd"
fi

TARGET_DIR="$(cargo metadata --manifest-path src-tauri/Cargo.toml --format-version 1 --no-deps \
  | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')"
DEST_DIR="src-tauri/crates/keeper/binaries"
mkdir -p "$DEST_DIR"
for name in $NAMES; do
  PRODUCT="$TARGET_DIR/$TARGET/release/$name"
  if [ ! -x "$PRODUCT" ]; then
    echo "error: expected product not found at $PRODUCT" >&2
    exit 1
  fi
  STAGED="$DEST_DIR/$name-$TARGET"
  echo "==> Installing to $STAGED"
  cp "$PRODUCT" "$STAGED"
  chmod +x "$STAGED"

  # Sign it like keeper-rec when an identity is available (the release always
  # has one; it signs again in place before tauri-action bundles). With none,
  # the binary stays ad-hoc: CI's --no-bundle build and dev work are
  # unaffected.
  if [ "$(uname -s)" = "Darwin" ] && [ -n "${APPLE_SIGNING_IDENTITY:-}" ]; then
    echo "==> Codesigning $name with: $APPLE_SIGNING_IDENTITY"
    codesign --force --options runtime --sign "$APPLE_SIGNING_IDENTITY" "$STAGED"
  fi
done
DEST="$DEST_DIR/keeper-cli-$TARGET"
WEB_HOST="$DEST_DIR/keeper-web-host-$TARGET"

# Smoke run: the generated command line starts, and on a fresh state of its
# own (nothing listens there) it lists the catalogue it links, in-process.
echo "==> Smoke run"
# `grep` reads to the end here: with -q it leaves early, and the program's broken pipe fails the line.
"$DEST" --help | grep 'describe' >/dev/null || { echo "error: keeper-cli --help does not name describe" >&2; exit 1; }
SMOKE_STATE="$(mktemp -d)"
trap 'rm -rf "$SMOKE_STATE"' EXIT
"$DEST" describe --json --state "$SMOKE_STATE/state" | grep '"graph.apply"' >/dev/null \
  || { echo "error: keeper-cli describe does not list graph.apply" >&2; exit 1; }

# keeper-web-host answers keeper's extension only: any other caller is exit 2,
# before it dials anything.
set +e
"$WEB_HOST" chrome-extension://smoke/ </dev/null >/dev/null 2>&1
web_host_exit=$?
set -e
[ "$web_host_exit" -eq 2 ] \
  || { echo "error: keeper-web-host did not refuse another origin (exit $web_host_exit)" >&2; exit 1; }

# keeperd refuses an argument it does not know (exit 2) before it touches any
# data directory.
if [ "$(uname -s)" = "Darwin" ]; then
  DAEMON="$DEST_DIR/keeperd-$TARGET"
  set +e
  "$DAEMON" --bogus </dev/null >/dev/null 2>&1
  daemon_exit=$?
  set -e
  [ "$daemon_exit" -eq 2 ] \
    || { echo "error: keeperd --bogus did not exit 2 (exit $daemon_exit)" >&2; exit 1; }
fi

echo "==> keeper-cli ready: $DEST"
echo "==> keeper-web-host ready: $WEB_HOST"
if [ "$(uname -s)" = "Darwin" ]; then
  echo "==> keeperd ready: $DAEMON"
fi
