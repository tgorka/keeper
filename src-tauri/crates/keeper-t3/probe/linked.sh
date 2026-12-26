#!/usr/bin/env bash
# The list of the other machines, against two throwaway T3 Codes linked to each other: keeper-t3's
# ignored `live_linked` test inside sandbox.sh (no network but its own loopback, no real home, its own
# process tree). The test starts both servers itself and ends them. It takes some minutes: links are
# read once a minute, and nothing is made faster than keeper is.
#
#   probe/linked.sh --server /path/to/t3
#
# The sandbox hides /home, so the server must lie outside it (a Nix store path, a system bin).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
server=""
while [ $# -gt 0 ]; do
  case "$1" in
    --server) server="$2"; shift 2 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
[ -n "$server" ] || { echo "--server /path/to/t3 is required" >&2; exit 2; }
case "$server" in /home/*) echo "the server must lie outside /home: the sandbox hides it" >&2; exit 2 ;; esac

manifest="$here/../../../Cargo.toml"
bin=$(cargo test --manifest-path "$manifest" -p keeper-t3 --lib --no-run --message-format=json |
  python3 -c '
import json, sys
for line in sys.stdin:
    message = json.loads(line)
    if message.get("reason") == "compiler-artifact" and message.get("executable") and message["target"]["name"] == "keeper_t3":
        print(message["executable"])' | tail -n 1)
[ -n "$bin" ] || { echo "the test binary was not built" >&2; exit 1; }
rm -rf "$here/run"
mkdir -p "$here/run"
cp "$bin" "$here/run/keeper-t3-tests"

exec "$here/sandbox.sh" bash -s -- "$server" <<'INSIDE'
set -euo pipefail
home=/home/user
mkdir -p "$home/bin"
for tool in node git bash sh env ls cat kill; do
  real="$(type -P "$tool" || true)"
  if [ -n "$real" ]; then ln -sf "$real" "$home/bin/$tool"; fi
done
env -i HOME="$home" USER=user LANG=C.UTF-8 PATH="$home/bin" KEEPER_T3_LIVE=1 KEEPER_T3_SERVER="$1" \
  KEEPER_T3_NODE="$home/bin/node" KEEPER_T3_AGENT=/home/probe/stub-acp-agent.mjs \
  "$home/keeper-t3-tests" --ignored --exact live_linked::linked_machines_stand_in_the_list --nocapture
INSIDE
