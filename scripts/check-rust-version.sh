#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# Is the rustc that builds here the one rust-toolchain.toml names? RUSTUP_TOOLCHAIN, or a toolchain's own bin folder early
# in PATH, wins over that file without a word, and a gate would be green with another version than CI's.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

want="$(sed -n 's/^channel = "\(.*\)"$/\1/p' rust-toolchain.toml)"
have="$(rustc --version | cut -d' ' -f2)"
if [ "$have" != "$want" ]; then
  echo "error: rust-toolchain.toml names Rust $want, and rustc here is $have ($(command -v rustc))." >&2
  echo "error: unset RUSTUP_TOOLCHAIN and take a toolchain's bin folder out of PATH; see docs/rust-version.md." >&2
  exit 1
fi
echo "rustc $have, as rust-toolchain.toml names it"
