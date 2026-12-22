#!/usr/bin/env bash
# Runs a command with no network but its own loopback, no real home, and its own process tree.
# The live T3 server and ~/.t3 do not exist inside, nor any socket of this machine's services (its
# buses, its keyring, the Nix daemon); everything started inside dies with it.
#
#   SANDBOX_HOME  the folder that is the home inside; probe/run by default.
#   SANDBOX_PATH  the PATH inside, when a system's programs are elsewhere.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
home="${SANDBOX_HOME:-$here/run}"
mkdir -p "$home" "$here/fixtures"
hidden=()
if [ -d /nix/var ]; then hidden=(--tmpfs /nix/var); fi
exec "$(command -v bwrap)" --ro-bind / / --dev /dev --proc /proc --tmpfs /tmp --tmpfs /home \
  --tmpfs /run --ro-bind-try /run/current-system /run/current-system "${hidden[@]}" \
  --bind "$home" /home/user \
  --ro-bind "$here" /home/probe --bind "$here/fixtures" /home/probe/fixtures \
  --unshare-net --unshare-pid --unshare-uts --unshare-ipc --hostname probe-host \
  --die-with-parent --new-session \
  --clearenv --setenv HOME /home/user --setenv USER user --setenv LANG C.UTF-8 \
  --setenv PATH "${SANDBOX_PATH:-/run/current-system/sw/bin}" --chdir /home/user \
  "$@"
