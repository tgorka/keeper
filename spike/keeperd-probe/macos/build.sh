#!/usr/bin/env bash
# Spike D2.1: build the probe shell's bundle (unsigned beyond the linker's
# ad-hoc signature; never a Developer ID or notarised build).
# usage: build.sh <output dir>   -> <output dir>/KeeperSpike.app
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
OUT="${1:-$HERE/build}"
APP="$OUT/KeeperSpike.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS"
cp "$HERE/Info.plist" "$APP/Contents/Info.plist"
swiftc -O -framework AppKit "$HERE/KeeperSpike.swift" -o "$APP/Contents/MacOS/KeeperSpike"
plutil -lint "$APP/Contents/Info.plist" >/dev/null
echo "$APP"
