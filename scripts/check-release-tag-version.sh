#!/usr/bin/env bash
# The release tag must name the app's real version.
#
#   scripts/check-release-tag-version.sh <tag>
#
# The tag names the version, but the app's real version lives in
# tauri.conf.json and nothing reconciled the two: v0.4.0 published assets
# named 0.4.0 wrapping an app that reported 0.3.0, so every updater check
# re-offered an update the machine had already installed. Every job of
# release.yml that builds a release asset runs this first, so a tag at the
# wrong tree fails in seconds instead of shipping a lie — the companion jobs
# included, which no longer wait for the macOS app job that used to run it
# for them. Run from the repository root.
set -euo pipefail

if [ "$#" -ne 1 ]; then
  echo "usage: $0 <tag>" >&2
  exit 2
fi
ref="$1"
conf="$(python3 -c "import json; print(json.load(open('src-tauri/crates/keeper/tauri.conf.json'))['version'])")"
if [ "${ref#v}" != "$conf" ]; then
  echo "::error::tag $ref disagrees with tauri.conf.json version $conf — bump the manifests or fix the tag"
  exit 1
fi
echo "tag $ref matches the app version"
