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

manifest="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/src-tauri/Cargo.toml"
check=(cargo deny --manifest-path "$manifest" check --hide-inclusion-graph advisories)

if command -v cargo-deny >/dev/null; then
  exec "${check[@]}"
elif command -v nix-shell >/dev/null; then
  exec nix-shell -p cargo-deny --run "$(printf '%q ' "${check[@]}")"
fi
echo "cargo-deny is not here: cargo install --locked cargo-deny" >&2
exit 2
