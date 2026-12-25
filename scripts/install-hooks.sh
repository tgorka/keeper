#!/usr/bin/env bash
# `bun install` runs this (package.json "prepare") to install the lefthook hooks.
#
# lefthook refuses to install while core.hooksPath is set, and managed dev containers or
# shared git setups often configure it globally (for commit attribution, Git LFS, etc.).
# Overriding that path would silence those hooks for this repository, and forcing lefthook
# into it would rewrite them for every repository on the machine — so where it is set,
# install nothing and say so. The hooks' checks are `bun run check`, which pre-push would
# run and CI runs on every pull request.
set -euo pipefail

hooks_path="$(git config --get core.hooksPath || true)"
if [ -n "${hooks_path}" ]; then
  echo "note: core.hooksPath is set to ${hooks_path}; lefthook hooks were not installed."
  echo "note: run 'bun run check' before pushing — CI runs it on every pull request."
  exit 0
fi

# Source tarballs or non-git directories have no .git/hooks to install into.
if ! git rev-parse --git-dir >/dev/null 2>&1; then
  exit 0
fi

if command -v lefthook >/dev/null 2>&1; then
  exec lefthook install
fi

exec bunx lefthook install
