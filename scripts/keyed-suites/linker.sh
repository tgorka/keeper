#!/usr/bin/env bash
# The linker of `scripts/test-keyed.sh`: `cc`, and for a program with SQLite in it
# `begin.rs` as well. Every crate is built once in that target directory, so there is
# one keeper-keyed, over the very rusqlite the program links.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
case " $* " in
  # Not the graph's worker, which its tests build themselves: it has no key.
  *" "*/debug/build/rusqlite/*/librusqlite-*) ;;
  *) exec cc "$@" ;;
esac
# `<target>/debug/build/rusqlite/<hash>/out/librusqlite-<hash>.rlib`: Cargo keeps
# each crate in a folder of its own.
built=
for arg in "$@"; do
  case $arg in */build/rusqlite/*/librusqlite-*.rlib) built=${arg%/rusqlite/*/librusqlite-*}; break ;; esac
done
if [ -z "$built" ]; then
  echo "keyed suites: this Cargo keeps its libraries elsewhere" >&2
  exit 1
fi
archive=$built/keyed-suites-begin.a
(
  flock 9
  if [ ! -e "$archive" ]; then
    # keeper-keyed is built beside the crate under test; its library is there soon.
    for ((waited = 0; waited < 300; waited++)); do
      keyed=("$built"/keeper-keyed/*/out/libkeeper_keyed-*.rlib)
      [ -e "${keyed[0]}" ] && break
      sleep 1
    done
    if [ ! -e "${keyed[0]}" ] || [ "${#keyed[@]}" != 1 ]; then
      echo "keyed suites: not exactly one keeper-keyed in $built: ${keyed[*]}" >&2
      exit 1
    fi
    folders=()
    for folder in "$built"/*/*/out; do folders+=(-L "dependency=$folder"); done
    "${RUSTC:-rustc}" --edition 2021 --crate-type staticlib --crate-name keyed_suites_begin \
      "${folders[@]}" --extern "keeper_keyed=${keyed[0]}" -o "$archive.new" "$here/begin.rs"
    mv "$archive.new" "$archive"
  fi
) 9>"$archive.lock"
exec cc "$@" -Wl,-u,KEEPER_KEYED_SUITES_BEGIN "$archive"
