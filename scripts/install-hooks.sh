#!/usr/bin/env bash
# `bun install` runs this (package.json "prepare") to install the lefthook hooks.
#
# lefthook refuses to install while core.hooksPath is set, and the agent containers set it
# globally to the fleet's own hooks (git-ai commit attribution, Git LFS). Overriding that path
# would silence those hooks for this repository, and forcing lefthook into it would rewrite them
# for every repository on the machine — so where it is set, install nothing and say so. The
# hooks' checks are `bun run check`, which pre-push would run and CI runs on every pull request.
set -euo pipefail

hooks_path="$(git config --get core.hooksPath || true)"
if [ -n "${hooks_path}" ]; then
  echo "note: core.hooksPath is set to ${hooks_path}; lefthook hooks were not installed."
  echo "note: run 'bun run check' before pushing — CI runs it on every pull request."
  exit 0
fi

exec lefthook install
