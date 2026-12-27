#!/usr/bin/env bash
# Shared by CI and the on-disk red/green acceptance run (--ci).
set -euo pipefail
cd "$(dirname "$0")/.."
bun run check:core-frozen
bun run check:crate-boundaries
bun run check:catalogue
bun run check:sync-retired
bun run check:sqlcipher-pin
bun run check:a2ui-api-lean
bun run check:graph-boundary
bun run check:facts-overlay
bun run check:companion-not-shipped
bun run check:locator-parsers
bun run check:measure-levels
bun run check:one-listener
bun run check:pure-client
bun run check:keeperd-frameworks
