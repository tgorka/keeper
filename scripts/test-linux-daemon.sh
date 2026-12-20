#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# keeperd at login on NixOS and under home-manager (story E03 S1): build the
# keeper package from a release tarball made by scripts/build-linux.sh and run
# the NixOS VM test nix/tests/daemon.nix over it (two VMs; KVM recommended).
#
# Usage: scripts/test-linux-daemon.sh <keeper-<version>-x86_64-linux.tar.gz>
set -euo pipefail

if [ "$#" -ne 1 ] || [ ! -f "$1" ]; then
  echo "usage: scripts/test-linux-daemon.sh <keeper-<version>-x86_64-linux.tar.gz>" >&2
  exit 2
fi
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
TARBALL="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"

LISTING="$(tar -tzf "$TARBALL")"
for entry in bin/keeperd lib/systemd/user/keeperd.service; do
  printf '%s\n' "$LISTING" | grep -qx "[^/]*/$entry" || {
    echo "error: $TARBALL has no $entry; build it with scripts/build-linux.sh" >&2
    exit 1
  }
done

# --impure: the tarball is outside the repository's source tree.
exec nix build --impure -L --no-link \
  --file "$REPO_ROOT/nix/tests/daemon.nix" \
  --argstr tarball "$TARBALL"
