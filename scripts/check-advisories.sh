#!/usr/bin/env bash
#
# Whether a crate keeper is built from has a security advisory (RustSec) that nobody
# looked at. Needs the network: the advisories are fetched, since a new one names code
# that did not change. What is waived, and why, stands in src-tauri/deny.toml.
#
#   bun run check:advisories
#
# `cargo deny check licenses bans sources`, the licence firewall in CI, reads none of
# them: six that named matrix-sdk stayed unseen that way in December 2026.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/src-tauri"
manifest="$root/Cargo.toml"

# No waiver lasts for ever.
today="$(date -u +%F)" bad=0
while IFS= read -r waiver; do
  id="$(grep -oE 'RUSTSEC-[0-9]+-[0-9]+' <<<"$waiver" | head -1)"
  ends="$(grep -oE 'EXPIRES [0-9]{4}-[0-9]{2}-[0-9]{2}' <<<"$waiver" | cut -d' ' -f2 || true)"
  if [ -z "$ends" ]; then
    echo "$id is waived without an end (EXPIRES yyyy-mm-dd)" >&2; bad=1
  elif [[ "$today" > "$ends" ]]; then
    echo "$id was waived until $ends" >&2; bad=1
  fi
done < <(grep -E '^ *\{ id = "RUSTSEC' "$root/deny.toml")
[ "$bad" -eq 0 ] || exit 1

check=(cargo deny --manifest-path "$manifest" check --hide-inclusion-graph advisories)

if command -v cargo-deny >/dev/null; then
  exec "${check[@]}"
elif command -v nix-shell >/dev/null; then
  exec nix-shell -p cargo-deny --run "$(printf '%q ' "${check[@]}")"
fi
echo "cargo-deny is not here: cargo install --locked cargo-deny" >&2
exit 2
