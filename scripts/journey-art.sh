#!/usr/bin/env bash
# Derive the journey's art (RJ/AD-9; journey E02 S1): `design/art/graph-journey/`'s seven sources
# into `src/assets/graph-journey/` and its `assets.json`, by `scripts/journey-art.ts`.
#
# The encoders are build-time tools, not dependencies: `avifenc` (libavif, BSD-2-Clause) and
# `cwebp` (libwebp, BSD-3-Clause) from the nixpkgs keeper's flake.lock pins. Whenever `nix` is on
# the PATH this re-enters itself inside `nix develop .#art`, even if the host has its own encoders;
# without nix it uses the host's, and `scripts/journey-art.ts` refuses unless their releases are the
# pinned ones (`PINNED_ENCODERS`). `assets.json` records the encoders' version lines.
#
# It refuses (exit 1, naming the file) before writing anything when a source's sha256 differs from
# `design/art/graph-journey/PROVENANCE.md`. Run it twice: the second run changes nothing.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

if [ -z "${KEEPER_JOURNEY_ART_SHELL:-}" ] && command -v nix >/dev/null 2>&1; then
  exec env KEEPER_JOURNEY_ART_SHELL=1 nix develop "$root#art" --command "$root/scripts/journey-art.sh" "$@"
fi

if ! command -v avifenc >/dev/null 2>&1 || ! command -v cwebp >/dev/null 2>&1; then
  if [ -n "${KEEPER_JOURNEY_ART_SHELL:-}" ]; then
    echo "journey-art: avifenc or cwebp is missing even inside nix develop .#art" >&2
  else
    echo "journey-art: needs nix (for nix develop .#art) or avifenc and cwebp at the pinned releases on the PATH" >&2
  fi
  exit 1
fi

cd "$root"
exec bun run scripts/journey-art.ts "$@"
