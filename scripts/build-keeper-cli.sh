#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# Build keeper-cli (story 123.5, MA/AD-7) and stage it under the name Tauri's
# bundle.externalBin expects: binaries/keeper-cli-<target triple>. The app ships
# it as keeper.app/Contents/MacOS/keeper-cli.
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

echo "==> Building keeper-cli (release, $TARGET)"
cargo build --release --manifest-path src-tauri/Cargo.toml -p keeper-cli --target "$TARGET"

TARGET_DIR="$(cargo metadata --manifest-path src-tauri/Cargo.toml --format-version 1 --no-deps \
  | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')"
PRODUCT="$TARGET_DIR/$TARGET/release/keeper-cli"
if [ ! -x "$PRODUCT" ]; then
  echo "error: expected product not found at $PRODUCT" >&2
  exit 1
fi

DEST_DIR="src-tauri/crates/keeper/binaries"
DEST="$DEST_DIR/keeper-cli-$TARGET"
echo "==> Installing to $DEST"
mkdir -p "$DEST_DIR"
cp "$PRODUCT" "$DEST"
chmod +x "$DEST"

# Sign it like keeper-rec when an identity is available (the release always
# has one; it signs again in place before tauri-action bundles). With none, the
# binary stays ad-hoc: CI's --no-bundle build and dev work are unaffected.
if [ "$(uname -s)" = "Darwin" ] && [ -n "${APPLE_SIGNING_IDENTITY:-}" ]; then
  echo "==> Codesigning keeper-cli with: $APPLE_SIGNING_IDENTITY"
  codesign --force --options runtime --sign "$APPLE_SIGNING_IDENTITY" "$DEST"
fi

# Smoke run: the generated command line starts, and on a fresh state of its
# own (nothing listens there) it lists the catalogue it links, in-process.
echo "==> Smoke run"
"$DEST" --help | grep -q 'describe' || { echo "error: keeper-cli --help does not name describe" >&2; exit 1; }
SMOKE_STATE="$(mktemp -d)"
trap 'rm -rf "$SMOKE_STATE"' EXIT
"$DEST" describe --json --state "$SMOKE_STATE/state" | grep -q '"graph.apply"' \
  || { echo "error: keeper-cli describe does not list graph.apply" >&2; exit 1; }

echo "==> keeper-cli ready: $DEST"
