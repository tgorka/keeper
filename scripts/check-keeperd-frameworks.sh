#!/usr/bin/env bash
#
# keeperd's frameworks on macOS (story E02 S3; owner decision 2026-12-19,
# answer "b"): keeperd `fork`s to start keeper's window (command-fds
# `preserved_fds`), so it must never link AppKit/Cocoa, and links no
# framework this list does not name with the crate that pulls it in.
# `docs/constraints-and-limitations.md` (the command-fds row) holds the
# fork-safety invariant this guards.
#
# Three checks:
#   --spawn   (any host): the shell's one spawn path (`start.rs`, one
#             `preserved_fds` call) is the only fork-to-exec work in keeperd
#             and keeper-daemon (no other pre_exec, before_exec,
#             fd_mappings, preserved_fds, CommandFdExt or posix_spawn; a
#             call split over lines or made by path counts).
#   --tree    (any host): keeperd's macOS dependency tree has no
#             objc2-app-kit, cocoa, tauri*, tao or wry.
#   <binary>  (macOS): `otool -L` on the built keeperd; fails on AppKit, UIKit, Cocoa
#             or any framework outside the allowlist below.
#
# Usage:
#   scripts/check-keeperd-frameworks.sh --spawn [crates dir]
#   scripts/check-keeperd-frameworks.sh --tree
#   scripts/check-keeperd-frameworks.sh src-tauri/target/debug/keeperd

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# Each framework keeperd may link, and the crate that pulls it in. None is
# called before keeperd starts the shell (the command-fds row says how that
# was checked); a new one needs a reason here and in that row.
ALLOWED=(
  "CoreFoundation:core-foundation-sys (rustls-platform-verifier <- reqwest <- keeper-core) and objc2-core-foundation (objc2-foundation <- keeper-folder)"
  "Security:security-framework-sys (rustls-platform-verifier <- reqwest <- keeper-core)"
  "Foundation:objc2-foundation (keeper-folder <- keeper-files <- keeper-hq-client)"
  "CoreServices:fsevent-sys (notify <- keeper-folder)"
  "IOKit:objc2-io-kit (sysinfo <- keeper-daemon, src/device_figures.rs)"
)

fail() { printf 'check-keeperd-frameworks: %s\n' "$*" >&2; exit 1; }

if [ "${1:-}" = "--spawn" ]; then
  # Invariant 1 and 2 of the command-fds row: one spawn path for the shell,
  # and no other fork-to-exec work in keeperd's own crates. `--spawn <dir>`
  # checks a crates directory laid out as `src-tauri/crates` (the seeded
  # proofs in the command-fds row use it).
  crates="${2:-$REPO_ROOT/src-tauri/crates}"
  starter="$crates/keeper-daemon/src/start.rs"
  [ -f "$starter" ] || fail "no $starter"
  command -v perl >/dev/null || fail "perl is needed to read calls across lines"
  # `posix_spawnp?`: a bare `\bposix_spawn\b` misses `posix_spawnp`.
  names='pre_exec|before_exec|fd_mappings|preserved_fds|CommandFdExt|posix_spawnp?'
  # Anywhere else, any mention at all, comments included.
  others="$(grep -rnE "\b($names)\b" --include='*.rs' "$crates/keeperd" "$crates/keeper-daemon" |
    grep -v "^$starter:" || true)"
  if [ -n "$others" ]; then
    printf '%s\n' "$others" >&2
    fail "only keeper-daemon/src/start.rs may fork with work before exec"
  fi
  # start.rs: its code (whole-line comments dropped; a trailing or block
  # comment naming the API fails closed) read as one text, so a call split
  # over lines (`.pre_exec` then `(` below), a path call
  # (`CommandExt::pre_exec(&mut c, …)`) or a renamed import is still seen.
  # Exactly one `preserved_fds` call, and no other mention of the API
  # (`posix_spawn` and `posix_spawnp` included).
  # shellcheck disable=SC2016
  calls="$(perl -0777 -ne '
    s{^[ \t]*//[^\n]*\n}{}mg;
    my @calls = m{(?:::|\.)\s*(preserved_fds|fd_mappings|pre_exec|before_exec|posix_spawnp?)\s*\(}g;
    my @named = m{\b(preserved_fds|fd_mappings|pre_exec|before_exec|posix_spawnp?)\b}g;
    print join(" ", scalar(@named), @calls), "\n";
  ' "$starter")"
  read -r named first rest <<<"$calls"
  [ -z "${rest:-}" ] && [ -n "${first:-}" ] ||
    fail "start.rs's fork-to-exec calls are [${calls#"$named"}]; exactly one preserved_fds call is allowed"
  [ "$first" = "preserved_fds" ] || fail "start.rs's one fork-to-exec call is $first, not preserved_fds"
  [ "$named" = "1" ] || fail "start.rs names the fork-to-exec API $named times in code; only its one preserved_fds call may"
  echo "check-keeperd-frameworks: one spawn path (start.rs, preserved_fds) and no other pre_exec in keeperd"
  exit 0
fi

if [ "${1:-}" = "--tree" ]; then
  tree="$(cargo tree --manifest-path "$REPO_ROOT/src-tauri/Cargo.toml" -p keeperd \
    --target aarch64-apple-darwin -e normal --prefix none)"
  # Not through a pipe: grep -q ends at its first match, and under pipefail the writer it cut off
  # then counts. The first test would fail at random, and the second pass over what it found.
  grep -qE '^keeperd v' <<<"$tree" || fail "no keeperd in the macOS tree"
  if grep -qE '^(objc2-app-kit|objc2-ui-kit|cocoa(-[a-z]+)?|tauri(-[a-z]+)*|tao|wry) v' <<<"$tree"; then
    printf '%s' "$tree" | grep -E '^(objc2-app-kit|objc2-ui-kit|cocoa(-[a-z]+)?|tauri(-[a-z]+)*|tao|wry) v' | sort -u >&2
    fail "keeperd's macOS tree holds an AppKit, Cocoa or window crate"
  fi
  echo "check-keeperd-frameworks: keeperd's macOS tree holds no AppKit, UIKit, Cocoa, tauri, tao or wry"
  exit 0
fi

BINARY="${1:?usage: $0 --spawn | --tree | <path to keeperd>}"
[ -f "$BINARY" ] || fail "$BINARY does not exist; build keeperd first"
command -v otool >/dev/null || fail "otool is macOS's; run --tree elsewhere"

status=0
while read -r path; do
  case "$path" in
    */System/Library/Frameworks/*.framework/*) ;;
    *) continue ;;
  esac
  name="${path#*/Frameworks/}"
  name="${name%%.framework/*}"
  case "$name" in
    AppKit | Cocoa | UIKit)
      echo "check-keeperd-frameworks: keeperd links $name: $path" >&2
      status=1
      continue
      ;;
  esac
  allowed=""
  for entry in "${ALLOWED[@]}"; do
    [ "${entry%%:*}" = "$name" ] && allowed="${entry#*:}"
  done
  if [ -z "$allowed" ]; then
    echo "check-keeperd-frameworks: keeperd links $name, which the allowlist does not name" >&2
    status=1
  else
    echo "  $name — $allowed"
  fi
done < <(otool -L "$BINARY" | tail -n +2 | awk '{print $1}')

[ "$status" -eq 0 ] || fail "keeperd links a framework it must not"
echo "check-keeperd-frameworks: keeperd links no AppKit, Cocoa or unlisted framework"
