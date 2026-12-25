#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# Build the macOS app of a release on this Mac and put it into the release's draft,
# UNSIGNED for the updater: the app, the dmg and `<app>.tar.gz`.
#
# Signing is not done here, on purpose. Installed apps update themselves into whatever
# is signed with the updater's key, so the key is the owner's alone and never comes near
# a build. The owner signs and publishes with `scripts/sign-release.py <tag>`, which
# also writes the `.sig` and `latest.json`.
#
# Why this exists rather than CI. The release workflow refuses to publish an
# unsigned build and demands seven Apple secrets, three of which are notarization
# credentials from a paid Developer Program this project does not have (decision
# D-1) — so that job can never pass, and every release is produced here.
#
# RUN IT IN A GUI SESSION ON THE MAC — Terminal.app, not a bare ssh shell. Two
# steps reach into the login keychain and a non-GUI session cannot: `codesign`
# fails with `errSecInternalComponent`, and `gh` — whose token lives in the
# keyring — fails with `401 Unauthorized`. Driving the release from another
# machine therefore means landing the command *in* that GUI session:
#
#   ssh mac 'osascript -e '"'"'tell application "Terminal" to do script
#     "cd ~/keeper-check && scripts/release-macos.sh v0.6.5 2>&1 | tee /tmp/release.log"'"'"''
#
# then poll /tmp/release.log over ssh. That is how v0.6.5 was published.
#
# Usage:
#   scripts/release-macos.sh v0.6.5              # build, upload into the draft
#   scripts/release-macos.sh v0.6.5 --no-upload  # build only

set -euo pipefail

TAG="${1:?usage: release-macos.sh <tag> [--no-upload]}"
UPLOAD=1
[ "${2:-}" = "--no-upload" ] && UPLOAD=0
VERSION="${TAG#v}"

# Named, not inferred: this script is usually run from an rsync'd copy of the
# tree with no `.git` (see the ssh recipe above), where `gh` cannot work out the
# repository and reports the misleading "release not found" instead.
REPO="${KEEPER_RELEASE_REPO:-tgorka/keeper}"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$REPO_ROOT"

BUNDLE="src-tauri/target/release/bundle"
APP="$BUNDLE/macos/keeper.app"
DMG="$BUNDLE/dmg/keeper_${VERSION}_aarch64.dmg"
TARBALL="$BUNDLE/macos/keeper_${VERSION}_aarch64.app.tar.gz"

say() { printf '\033[1m==>\033[0m %s\n' "$*"; }
fail() { printf '\033[31mFAIL:\033[0m %s\n' "$*" >&2; exit 1; }

[ "$(uname -s)" = "Darwin" ] || fail "macOS only (host: $(uname -s))"

# The tag names the version; the manifests are the truth. Same check the release
# workflow makes, for the same reason: v0.4.0 once shipped assets named 0.4.0
# around an app that reported 0.3.0, and every updater check re-offered an update
# the machine already had.
CONF_VERSION="$(python3 -c "import json;print(json.load(open('src-tauri/crates/keeper/tauri.conf.json'))['version'])")"
[ "$VERSION" = "$CONF_VERSION" ] ||
  fail "tag $TAG disagrees with tauri.conf.json version $CONF_VERSION"
say "version $VERSION"

# Asked before a 20-minute build, and again before the upload.
has_draft() {
  [ "$(gh release view "$TAG" --repo "$REPO" --json isDraft --jq .isDraft)" = true ] ||
    fail "$TAG has no draft: gh release create $TAG --draft --verify-tag"
}
[ "$UPLOAD" -eq 0 ] || has_draft

# Nothing the build runs may see it, and nobody may think it is needed here.
unset TAURI_SIGNING_PRIVATE_KEY TAURI_SIGNING_PRIVATE_KEY_PASSWORD

# --- Build, signed with a real certificate -----------------------------------
# `build-macos-signed.sh` resolves the login keychain's Apple Development
# identity, builds, and then VERIFIES the designated requirement is identity-based
# rather than a bare cdhash. That verification is the point: an ad-hoc signature
# changes identity on every build, so TCC grants and keychain items stop matching.
say "building (signed, app + dmg)"
# The shared build defaults to `--bundles app` because that is what an install
# wants; a release needs the disk image too and has to ask for it. Without this
# the build succeeds, takes its full time, and the check below fails on an
# artifact that was never requested.
KEEPER_BUNDLES=app,dmg bash "$SCRIPT_DIR/build-macos-signed.sh"
[ -f "$DMG" ] || fail "no dmg at $DMG"

# --- The updater payload -----------------------------------------------------
# A gzipped tar of the .app, which is the shape Tauri's macOS updater expects and
# the shape v0.4.2/v0.5.0/v0.6.1 shipped. Built from the bundle that was just
# verified, so the update installs a properly signed app rather than an ad-hoc one.
#
# `--no-mac-metadata` is load-bearing, and its absence is invisible from this
# machine. macOS `tar` stores extended attributes as sidecar AppleDouble members
# — `._keeper.app`, `keeper.app/._Contents`, one per directory — and then hides
# them again when *it* reads the archive, merging them back into the file they
# describe. So `tar tzf` here lists a clean tree while the archive really holds
# twenty members, ten of them `._`.
#
# Tauri's updater unpacks with the Rust `tar` crate, which does no such merging.
# It meets `._keeper.app` as an ordinary member and dies: "failed to unpack
# `._keeper.app` into …", which is what v0.8.8 shipped. The payload had been
# built this way since v0.4.2 and nobody had seen it, because until v0.6.5 the
# updater could not fetch `latest.json` at all — the fetch failure masked an
# unpack failure waiting behind it.
say "packing the updater payload"
rm -f "$TARBALL"
tar --no-mac-metadata -czf "$TARBALL" -C "$(dirname "$APP")" "$(basename "$APP")"

# Proof, not intent: read the archive with something that does not merge
# AppleDouble members, because the tool that wrote them is exactly the tool that
# would hide them from this check.
say "checking the payload the way the updater will read it"
python3 - "$TARBALL" <<'PY'
import sys, tarfile
names = tarfile.open(sys.argv[1]).getnames()
bad = [n for n in names if n.startswith("._") or "/._" in n]
if bad:
    print(f"FAIL: {len(bad)} AppleDouble member(s) the updater cannot unpack, "
          f"starting with {bad[0]}", file=sys.stderr)
    sys.exit(1)
print(f"    {len(names)} members, no AppleDouble sidecars")
PY

# The dmg and the payload both hold this .app; the app carries dist compressed
# inside. T3 Code, the companion's own program, is in neither (docs/companion.md).
say "checking that no file of T3 Code is in it"
python3 "$SCRIPT_DIR/check-companion-not-shipped.py" dist "$TARBALL"

if [ "$UPLOAD" -eq 0 ]; then
  say "built; not uploading"
  exit 0
fi

# --- Upload, into a draft only -----------------------------------------------
# A published release is what installed apps fetch; without a signature it would give
# every one of them an error, and with somebody else's it must not exist.
has_draft
# `--clobber` because a re-run must replace an asset rather than fail on it.
say "uploading into the draft of $TAG"
gh release upload "$TAG" --repo "$REPO" "$DMG" "$TARBALL" --clobber ||
  fail "upload failed — is gh authenticated?"
shasum -a 256 "$DMG" "$TARBALL"
say "done, unsigned. The owner signs and publishes it: scripts/sign-release.py $TAG"
