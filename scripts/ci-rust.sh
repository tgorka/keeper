#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# Install the Rust that rust-toolchain.toml names, with its components and targets: on a CI runner, whose own Rust is
# whatever is newest, and on the Mac of scripts/install-ios.sh. Without it rustup would fetch it in the middle of the first
# cargo call. The machine's default toolchain stays as it is.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

for attempt in 1 2 3; do
  rustup toolchain install --no-self-update && break
  [ "$attempt" = 3 ] && exit 1
  sleep $((attempt * 15))
done

bash scripts/check-rust-version.sh
rustc --version --verbose
rustup target list --installed
