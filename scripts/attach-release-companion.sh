#!/usr/bin/env bash
# Attach companion assets (keeper-syncd, keeper-cli and their .sha256) to the
# tag's DRAFT release, from release.yml's companion jobs.
#
#   scripts/attach-release-companion.sh <tag> <file>...
#
# The release is created by hand as a draft (`gh release create <tag> --draft
# --verify-tag`, docs/release.md § How to cut a release). --verify-tag needs
# the tag on the remote, so the draft can appear only after the tag push that
# started this workflow: wait for it, bounded, rather than racing it. There is
# no fallback creator, and anything other than a draft is refused — a
# published (or published-prerelease) release is past its human review and
# must not grow or lose assets behind it.
#
# Draft-only mutation. GitHub has no conditional ("only while a draft")
# upload or delete, and `gh release upload --clobber` deletes a same-named
# asset with no draft check of its own, so it is never used. Instead, per
# file: read the release (draft flag and asset ids in one GET); if it is not
# a draft, stop. A same-named asset left by an earlier run is deleted by its
# id (DELETE /repos/{owner}/{repo}/releases/assets/<id>), straight after that
# read; the release is read again, and only if it is still a draft is the
# file uploaded, without --clobber. A release found published at any read
# stops the job with an error and nothing further is touched.
#
# Residual window: the owner publishing between a read and the request after
# it (one bounded `gh` call: a few seconds, normally one or two) is not seen
# — a delete or upload can land on the just-published release. Publishing
# during an upload (bounded by ATTACH_UPLOAD_TIMEOUT) adds that asset to the
# published release; the final read reports it as an error. Only the server
# can close this (GitHub's immutable releases refuse asset changes after
# publication); until then the rule is docs/release.md's: do not publish
# before the companion jobs have finished.
#
# Time: the wait for the draft ends at a monotonic deadline,
# ATTACH_WAIT_SECONDS (default 1200, 20 minutes) after it starts; every `gh`
# call in it is killed at that deadline, so neither a slow lookup nor a
# hanging one extends it (by more than a second of process start-up).
# Afterwards each read or delete is bounded by ATTACH_GH_TIMEOUT (default
# 60 s) and each upload by ATTACH_UPLOAD_TIMEOUT (default 900 s), apart from
# that wait. ATTACH_POLL_SECONDS (default 20) is the pause between lookups.
#
# Environment: GH_TOKEN (and GH_REPO outside a checkout). Needs python3 (the
# monotonic clock and the process-group kill; coreutils `timeout` is not on
# the macOS runner).
set -euo pipefail

if [ "$#" -lt 2 ]; then
  echo "usage: $0 <tag> <file>..." >&2
  exit 2
fi
tag="$1"
shift

wait_total="${ATTACH_WAIT_SECONDS:-1200}"
poll="${ATTACH_POLL_SECONDS:-20}"
call_limit="${ATTACH_GH_TIMEOUT:-60}"
upload_limit="${ATTACH_UPLOAD_TIMEOUT:-900}"
for n in "$wait_total" "$poll" "$call_limit" "$upload_limit"; do
  case "$n" in
    '' | *[!0-9]* | 0) echo "::error::timing settings must be positive whole seconds, got '$n'" >&2; exit 2 ;;
  esac
done

for f in "$@"; do
  test -f "$f" || { echo "::error::$f was not produced"; exit 1; }
done

# bounded <seconds> <command...>: run the command in its own process group and
# kill the whole group at the limit (exit 124), so a hung `gh` — or anything
# it started — cannot outlive it or hold the caller's output pipe open.
BOUNDED_PY='
import os, signal, subprocess, sys
child = subprocess.Popen(sys.argv[2:], start_new_session=True)
def stop(code):
    try:
        os.killpg(child.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    try:
        os.waitpid(child.pid, 0)
    except ChildProcessError:
        pass
    os._exit(code)
for s in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
    signal.signal(s, lambda n, _f: stop(128 + n))
try:
    code = child.wait(timeout=float(sys.argv[1]))
except subprocess.TimeoutExpired:
    stop(124)
sys.exit(code if code >= 0 else 128 - code)
'
bounded() {
  python3 -I -c "$BOUNDED_PY" "$@"
}
now() {
  python3 -I -c 'import time; print(int(time.monotonic()))'
}
smaller() {
  if [ "$1" -lt "$2" ]; then echo "$1"; else echo "$2"; fi
}

err="$(mktemp)"
trap 'rm -f "$err"' EXIT

# --- wait for the draft, up to the deadline --------------------------------
deadline=$(($(now) + wait_total))
release_id=""
draft=""
attempt=0
while :; do
  attempt=$((attempt + 1))
  left=$((deadline - $(now)))
  [ "$left" -gt 0 ] || break
  # `gh release view` exits non-zero while no release exists for the tag.
  if line="$(bounded "$(smaller "$left" "$call_limit")" \
    gh release view "$tag" --json databaseId,isDraft --jq '"\(.databaseId) \(.isDraft)"' 2>"$err")"; then
    read -r release_id draft <<<"$line"
    break
  fi
  left=$((deadline - $(now)))
  [ "$left" -gt 0 ] || break
  nap="$(smaller "$left" "$poll")"
  echo "no release for $tag yet (attempt $attempt, ${left}s left); waiting ${nap}s for the hand-created draft"
  sleep "$nap"
done

if [ -z "$release_id" ]; then
  echo "::error::no release for $tag within ${wait_total}s — create the draft (gh release create $tag --draft --verify-tag) and re-run this job"
  if [ -s "$err" ]; then
    echo "last lookup said: $(tail -n 3 "$err")"
  fi
  exit 1
fi
case "$release_id" in
  *[!0-9]*) echo "::error::unexpected release id '$release_id' for $tag"; exit 1 ;;
esac
if [ "$draft" != true ]; then
  echo "::error::the $tag release is not a draft; companion assets attach only to the human-reviewed draft"
  exit 1
fi

# --- attach, draft-only ----------------------------------------------------
# read_release <asset name>: one GET of the release; sets rel_draft and
# rel_asset (the id of the asset of that name, empty when there is none).
read_release() {
  local out kind a b
  rel_draft=""
  rel_asset=""
  if ! out="$(bounded "$call_limit" gh api "repos/{owner}/{repo}/releases/$release_id" \
    --jq '"draft\t\(.draft)", (.assets[] | "asset\t\(.id)\t\(.name)")')"; then
    echo "::error::could not read the $tag release (id $release_id); nothing further was changed"
    exit 1
  fi
  while IFS=$'\t' read -r kind a b; do
    if [ "$kind" = draft ]; then
      rel_draft="$a"
    elif [ "$kind" = asset ] && [ "$b" = "$1" ]; then
      rel_asset="$a"
    fi
  done <<<"$out"
}
# require_draft <what would happen next>
require_draft() {
  if [ "$rel_draft" != true ]; then
    echo "::error::the $tag release is no longer a draft (published while this job ran?); stopped before $1 — nothing further was changed"
    exit 1
  fi
}

for f in "$@"; do
  name="$(basename "$f")"
  read_release "$name"
  require_draft "attaching $name"
  if [ -n "$rel_asset" ]; then
    echo "replacing $name (asset $rel_asset) left on draft $tag by an earlier run"
    case "$rel_asset" in
      *[!0-9]*) echo "::error::unexpected asset id '$rel_asset' for $name"; exit 1 ;;
    esac
    if ! bounded "$call_limit" gh api -X DELETE "repos/{owner}/{repo}/releases/assets/$rel_asset" >/dev/null; then
      echo "::error::could not delete the earlier $name from draft $tag"
      exit 1
    fi
    read_release "$name"
    require_draft "uploading $name"
    if [ -n "$rel_asset" ]; then
      echo "::error::$name is still on draft $tag after its delete"
      exit 1
    fi
  fi
  if ! bounded "$upload_limit" gh release upload "$tag" "$f"; then
    echo "::error::uploading $name to draft $tag failed or exceeded ${upload_limit}s"
    exit 1
  fi
done

read_release ""
if [ "$rel_draft" != true ]; then
  echo "::error::the $tag release was published while assets were uploading; check its assets ($*) — they may now be on the published release"
  exit 1
fi
echo "attached to draft $tag: $*"
