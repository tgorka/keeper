#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# Pin a published Linux release tarball in nix/release.json (docs/linux.md
# § Releasing): download the tag's keeper-<version>-x86_64-linux.tar.gz from
# GitHub, check it against the release's .sha256, and write the version, URL
# and SRI hash the flake's `keeper` package fetches. Run after the release's
# `linux-app` job has attached the tarball; commit the file on its own.
#
#   scripts/pin-linux-release.sh v0.13.2
set -euo pipefail

TAG="${1:?usage: pin-linux-release.sh <tag, e.g. v0.13.2>}"
VERSION="${TAG#v}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
NAME="keeper-$VERSION-x86_64-linux.tar.gz"
URL="https://github.com/tgorka/keeper/releases/download/$TAG/$NAME"

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
curl -fsSL --retry 3 -o "$WORK/$NAME" "$URL"
curl -fsSL --retry 3 -o "$WORK/$NAME.sha256" "$URL.sha256"
(cd "$WORK" && sha256sum -c "$NAME.sha256")

python3 - "$WORK/$NAME" "$VERSION" "$URL" "$REPO_ROOT/nix/release.json" <<'EOF'
import base64, hashlib, json, sys
tarball, version, url, out = sys.argv[1:]
digest = hashlib.sha256(open(tarball, "rb").read()).digest()
pin = {"version": version, "url": url, "hash": "sha256-" + base64.b64encode(digest).decode()}
with open(out, "w") as f:
    json.dump(pin, f, indent=2)
    f.write("\n")
print(f"pinned {version}: {pin['hash']}")
EOF
