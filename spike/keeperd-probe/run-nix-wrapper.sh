#!/usr/bin/env bash
# Spike D2.1 (audit I6 b): does the inherited pair survive keeper's Nix
# wrapping? Builds nix-wrapper.nix (wrapGApp, as nix/package.nix wraps keeper)
# around target/debug/keeperd-probe, writes an outer bash layer shaped like the
# installed ~/.local/bin/keeper (`#!bash -e`, `export GTK_MODULES`, `exec`),
# and has the probe daemon exec the shell through each: the wrapper, then the
# outer layer. Prints the adoption, pair-decide and wire-decide lines; exits
# non-zero when a run has no pair `probe.decide` line.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SCRATCH="$(mktemp -d /tmp/keeper-spike-d21-wrap.XXXXXX)"
chmod 700 "$SCRATCH"
trap 'pkill -f "$HERE/target/debug/keeperd-probe daemon --data-dir $SCRATCH" 2>/dev/null || true; rm -rf "$SCRATCH"' EXIT

cargo build --manifest-path "$HERE/Cargo.toml" 2>&1 | tail -1
BIN="$HERE/target/debug/keeperd-probe"

WRAPPED=$(nix build --impure --no-link --print-out-paths --expr \
  "(import $HERE/nix-wrapper.nix { probe = builtins.path { path = $BIN; name = \"keeperd-probe\"; }; })")
WRAPPER="$WRAPPED/bin/keeper"
echo "wrapper: $WRAPPER ($(head -c 2 "$WRAPPER" | grep -q '#!' && echo script || echo binary))"

OUTER="$SCRATCH/outer.sh"
cat >"$OUTER" <<EOF
#! $(command -v bash) -e
GTK_MODULES=\${GTK_MODULES:+':'\$GTK_MODULES':'}
export GTK_MODULES
exec "$WRAPPER"  "\$@"
EOF
chmod +x "$OUTER"

failed=0
for exe in "$WRAPPER" "$OUTER"; do
  data="$SCRATCH/data.$RANDOM"
  log="$SCRATCH/run.log"
  echo "== shell exec'd through $exe"
  timeout 30 "$BIN" daemon --data-dir "$data" --child-exe "$exe" --child-arg shell \
    --child-arg --data-dir --child-arg "$data" --child-arg --no-window --exit-with-child >"$log" 2>&1 &
  daemon=$!
  for _ in $(seq 1 200); do
    grep -q "shell.ready" "$log" && break
    kill -0 "$daemon" 2>/dev/null || break
    sleep 0.1
  done
  kill -TERM "$daemon" 2>/dev/null || true
  wait "$daemon" 2>/dev/null || true
  grep -E "shell adopted|shell call over the pair.*probe\.decide|shell call over wire\.sock.*probe\.decide" "$log" || true
  expect() { # expect <label> <extended regex> [count]
    local n
    n=$(grep -cE -- "$2" "$log" || true)
    if ((n >= ${3:-1})); then
      echo "ok: $1 ($n)"
    else
      echo "MISSING: $1 through $exe (expected ${3:-1}, found $n)"
      failed=1
    fi
  }
  expect "shell adopted its end, close-on-exec again, variable unset" \
    'shell adopted its end of the pair .*fd=[0-9]+ cloexec=true env_unset=true'
  expect "pair probe.decide as Local" 'shell call over the pair .*operation="probe.decide".*local=true'
  expect "wire.sock decide/secret NOT_FOUND on Cli and Mcp" \
    'shell call over wire.sock .*operation="probe.(decide|secret)" answer=Err\("NOT_FOUND' 4
  ((failed == 0)) || grep -E "ERROR|failed" "$log" || true
done
exit "$failed"
