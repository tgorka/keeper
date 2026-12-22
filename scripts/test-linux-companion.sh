#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# The companion's server on NixOS and under home-manager (companion 3.1):
# build the T3 Code server pinned in nix/companion/t3.json and run the NixOS VM
# test nix/tests/companion.nix over it (two VMs; KVM recommended). It touches no
# T3 Code of this machine: the servers it starts live in the VMs.
#
# Usage: scripts/test-linux-companion.sh
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# --impure: the test reads the repository's files by path, as test-linux-daemon.sh does.
exec nix build --impure -L --no-link --file "$REPO_ROOT/nix/tests/companion.nix"
