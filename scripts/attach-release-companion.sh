#!/usr/bin/env bash
# Attach companion assets (keeper-syncd, keeper-cli and their .sha256) to the
# tag's DRAFT release, from release.yml's Linux-side jobs.
#
#   scripts/attach-release-companion.sh <tag> <file>...
#
# The release is created by hand as a draft (`gh release create <tag> --draft
# --verify-tag`, docs/release.md § How to cut a release). --verify-tag needs
# the tag on the remote, so the draft can appear only after the tag push that
# started this workflow: wait for it, bounded, rather than racing it. There is
# no fallback creator, and anything other than a draft is refused — a
# published (or published-prerelease) release is past its human review and
# must not grow assets behind it.
#
# Environment: GH_TOKEN (and GH_REPO outside a checkout). Tunables for a dry
# run: ATTACH_WAIT_ATTEMPTS (default 60), ATTACH_WAIT_SECONDS (default 20) —
# 20 minutes in all, longer than a hand-created draft should ever take.
set -euo pipefail

if [ "$#" -lt 2 ]; then
  echo "usage: $0 <tag> <file>..." >&2
  exit 2
fi
tag="$1"
shift

attempts="${ATTACH_WAIT_ATTEMPTS:-60}"
pause="${ATTACH_WAIT_SECONDS:-20}"

for f in "$@"; do
  test -f "$f" || { echo "::error::$f was not produced"; exit 1; }
done

draft=""
for ((i = 1; i <= attempts; i++)); do
  # `gh release view` exits non-zero while no release exists for the tag.
  if draft="$(gh release view "$tag" --json isDraft --jq '.isDraft' 2>/dev/null)"; then
    break
  fi
  draft=""
  if [ "$i" -lt "$attempts" ]; then
    echo "no release for $tag yet ($i/$attempts); waiting ${pause}s for the hand-created draft"
    sleep "$pause"
  fi
done

if [ -z "$draft" ]; then
  echo "::error::no release exists for $tag — create the draft (gh release create $tag --draft --verify-tag) and re-run this job"
  exit 1
fi
if [ "$draft" != true ]; then
  echo "::error::the $tag release is not a draft; companion assets attach only to the human-reviewed draft"
  exit 1
fi

# --clobber so re-running a release replaces the asset instead of failing on a
# name collision.
gh release upload "$tag" "$@" --clobber
echo "attached to draft $tag: $*"
