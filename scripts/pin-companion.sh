#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# Pin a release of T3 Code for keeper's companion (docs/companion.md): download
# the standalone server of each platform nix/companion/t3.json names from
# T3 Code's release page, check it against that release's SHA256SUMS, and write
# the version, addresses and hashes to t3.json and the archives' file hashes to
# nix/companion/t3-files.txt. Commit both files together, after
# scripts/test-linux-companion.sh passed on them.
#
# The archives are read and thrown away: no file of T3 Code enters keeper.
# Needs `bun install` (scripts/check-companion-not-shipped.py says why).
#
#   scripts/pin-companion.sh 0.1.17
set -euo pipefail

VERSION="${1:?usage: pin-companion.sh <T3 Code version, e.g. 0.1.17>}"
VERSION="${VERSION#v}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PIN="$SCRIPT_DIR/../nix/companion/t3.json"
RELEASE="https://github.com/pingdotgg/t3code/releases/download/v$VERSION"
# A platform of the pin, and T3 Code's name for it.
ARCHIVES=(x86_64-linux:linux-x64 aarch64-darwin:darwin-arm64)

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
curl -fsSL --retry 3 -o "$WORK/SHA256SUMS" "$RELEASE/SHA256SUMS"
files=()
for entry in "${ARCHIVES[@]}"; do
  file="t3-$VERSION-${entry#*:}.tar.gz"
  curl -fL --progress-bar --retry 3 -o "$WORK/$file" "$RELEASE/$file"
  (cd "$WORK" && grep -E "[ *]$file\$" SHA256SUMS | sha256sum -c -)
  files+=("$WORK/$file")
done

python3 - "$PIN" "$VERSION" "$RELEASE" "$WORK" "${ARCHIVES[@]}" <<'EOF'
import base64, hashlib, json, sys
path, version, release, work, *entries = sys.argv[1:]
pin = json.load(open(path))
pin["version"] = version
pin["archives"] = {}
for entry in entries:
    system, name = entry.split(":")
    file = f"t3-{version}-{name}.tar.gz"
    digest = hashlib.sha256(open(f"{work}/{file}", "rb").read()).digest()
    pin["archives"][system] = {
        "url": f"{release}/{file}",
        "hash": "sha256-" + base64.b64encode(digest).decode(),
    }
with open(path, "w") as out:
    json.dump(pin, out, indent=2)
    out.write("\n")
print(f"pinned T3 Code {version}, orchestration protocol {pin['orchestrationProtocolVersion']} as before")
EOF
python3 "$SCRIPT_DIR/check-companion-not-shipped.py" --write-list "${files[@]}"
echo "now run scripts/test-linux-companion.sh: it compares version and protocol with the server's own answer"
