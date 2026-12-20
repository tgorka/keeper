#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# Build keeper-cli (story 123.5, MA/AD-7) and keeper-web-host (story E04 S1,
# KD/AD-6, the browser's native-messaging host) and stage each under the name
# Tauri's bundle.externalBin expects: binaries/<name>-<target triple>. The app
# ships them as keeper.app/Contents/MacOS/keeper-cli and keeper-web-host.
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

TARGET_DIR="$(cargo metadata --manifest-path src-tauri/Cargo.toml --format-version 1 --no-deps \
  | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')"
DEST_DIR="src-tauri/crates/keeper/binaries"
mkdir -p "$DEST_DIR"
for name in keeper-cli keeper-web-host; do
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
"$DEST" --help | grep -q 'describe' || { echo "error: keeper-cli --help does not name describe" >&2; exit 1; }
SMOKE_STATE="$(mktemp -d)"
trap 'rm -rf "$SMOKE_STATE"' EXIT
"$DEST" describe --json --state "$SMOKE_STATE/state" | grep -q '"graph.apply"' \
  || { echo "error: keeper-cli describe does not list graph.apply" >&2; exit 1; }

# keeper-web-host answers keeper's extension only: any other caller is exit 2,
# before it dials anything.
set +e
"$WEB_HOST" chrome-extension://smoke/ </dev/null >/dev/null 2>&1
web_host_exit=$?
set -e
[ "$web_host_exit" -eq 2 ] \
  || { echo "error: keeper-web-host did not refuse another origin (exit $web_host_exit)" >&2; exit 1; }

echo "==> keeper-cli ready: $DEST"
echo "==> keeper-web-host ready: $WEB_HOST"
