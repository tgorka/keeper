#!/usr/bin/env bash
# keeper's own test suites with the hook on (D-118): the crates that open databases,
# each test program told before `main` that its data is protected and open, and every
# database it makes closed. On demand; it is no part of the usual gate.
#
#   scripts/test-keyed.sh [nextest arguments]     Linux only
#
# No crate and no test is changed for it: `scripts/keyed-suites/linker.sh` adds the one
# line. It has a target directory of its own (KEEPER_KEYED_TARGET), since another linker
# makes Cargo build everything again. Programs a test starts (keeperd, the graph worker)
# are as they ship and not told; their stores are in `keeperd/tests/closed_stores.rs`.
set -euo pipefail
cd "$(dirname "$0")/.."
[ "$(uname -s)" = Linux ] || { echo "test-keyed: Linux only" >&2; exit 2; }
triple=$(rustc -vV | sed -n 's/^host: //p')
variable=CARGO_TARGET_$(tr 'a-z-' 'A-Z_' <<<"$triple")_LINKER
export "$variable=$PWD/scripts/keyed-suites/linker.sh"
# Not in the environment: tests that run Cargo themselves look in the usual place.
target=${KEEPER_KEYED_TARGET:-$PWD/src-tauri/target/keyed-suites}
# What the linker made is of the keeper-keyed before, and so may that library be.
find "$target" \( -name 'keyed-suites-begin.a' -o -name 'libkeeper_keyed-*.rlib' \) \
  -delete 2>/dev/null || true
home=$(mktemp -d "${TMPDIR:-/tmp}/keeper-keyed-XXXXXX")
trap 'rm -rf "$home"' EXIT
export TMPDIR=$home KEEPER_KEYED_SUITES=$home

crates=(keeper-a2ui keeper-core keeper-core-adapter keeper-daemon keeper-files keeper-graph
  keeper-hq-client keeper-kce keeper-matrix keeper-notes keeper-recordings keeper-replica
  keeper-search keeper-sessions keeper-settings)
packages=()
for crate in "${crates[@]}"; do packages+=(-p "$crate"); done

# Tests whose subject is the plain file itself, each with its reason.
except=$(sed -e 's/#.*//' -e '/^[[:space:]]*$/d' scripts/keyed-suites/plain-by-design.txt | paste -sd'|' | sed 's/|/ + /g')
filter="not package(keeper-keyed)"
[ -z "$except" ] || filter="$filter - ($except)"

cargo nextest run --manifest-path src-tauri/Cargo.toml "${packages[@]}" -p keeper-keyed \
  --target-dir "$target" --no-fail-fast -E "$filter" "$@"
