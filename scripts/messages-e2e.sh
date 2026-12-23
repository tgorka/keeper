#!/usr/bin/env bash
#
# keeper's messages end to end, on Linux (companion E05): the real keeper-core,
# with three people signed in, against a real Matrix homeserver, and the real
# keeperd and keeper-cli where a program drafts a message.
#
#   scripts/messages-e2e.sh --synapse /path/to/matrix-synapse [--port 8448]
#                           [--strict] [--answers 100]
#
# --strict ends the run at a known fault too: what keeper should do, and does not
# do yet, is otherwise said and passed over. --answers only answers invitations,
# that many times: a sync that crosses the join shows itself once in a while.
#
# --synapse names the folder that holds bin/synapse_homeserver, as the package
# matrix-synapse of nixpkgs has it:
#
#   nix build --no-link --print-out-paths nixpkgs#matrix-synapse
#
# Everything runs in keeper-t3's sandbox (bubblewrap): no network but its own
# loopback, no real home, no socket of this machine's services, its own process
# tree. The server is made in there and goes with it: its accounts, its secrets
# and its database are this run's. It knows no other server and tells nobody
# anything. The run refuses a server under /home, and to start anywhere but in
# that sandbox.
#
# The log, the timings (report.json) and keeper's own logs stay in
# src-tauri/target/messages-e2e/. The driver is
# src-tauri/crates/keeperd/examples/messages_e2e/.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SANDBOX="$REPO_ROOT/src-tauri/crates/keeper-t3/probe/sandbox.sh"
synapse="" port=8448 more=()
while [ $# -gt 0 ]; do
  case "$1" in
    --synapse) synapse="${2:-}"; shift 2 ;;
    --port) port="${2:-}"; shift 2 ;;
    --strict) more+=(--strict); shift ;;
    --answers) more+=(--answers "${2:-}"); shift 2 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
[ -n "$synapse" ] || { echo "--synapse /path/to/matrix-synapse is required" >&2; exit 2; }
[[ "$port" =~ ^[0-9]+$ ]] && [ "$port" -ge 1024 ] && [ "$port" -le 65535 ] ||
  { echo "not a port: $port" >&2; exit 2; }
# The one the path leads to: the sandbox hides /home and what a link there names.
synapse="$(readlink -f -- "$synapse")"
case "$synapse/" in
  /home/* | /root/* | /run/* | /tmp/*) echo "the server must lie outside /home: the sandbox hides it" >&2; exit 2 ;;
esac
for program in synapse_homeserver register_new_matrix_user; do
  [ -x "$synapse/bin/$program" ] || { echo "no $program in $synapse/bin" >&2; exit 2; }
done
command -v bwrap >/dev/null || { echo "bubblewrap (bwrap) is not here: the run needs its sandbox" >&2; exit 2; }

cd "$REPO_ROOT/src-tauri"
kept="$PWD/target/messages-e2e"
run="$kept/home"
rm -rf "$kept"
mkdir -p "$run/bin"

# Everything is built outside, where cargo may write, and copied into the
# sandbox's home, which hides the checkout.
built() {
  python3 -c '
import json, sys
found = ""
for line in sys.stdin:
    try:
        message = json.loads(line)
    except ValueError:
        continue
    if message.get("reason") == "compiler-artifact" and message.get("executable"):
        if message["target"]["name"] == sys.argv[1]:
            found = message["executable"]
print(found)' "$1"
}
cargo build -p keeperd -p keeper-cli --bins --message-format=json >"$kept/bins.json"
cargo build -p keeperd --example messages_e2e --message-format=json >"$kept/driver.json"
cp "$(built keeperd <"$kept/bins.json")" "$run/bin/keeperd"
cp "$(built keeper-cli <"$kept/bins.json")" "$run/bin/keeper-cli"
cp "$(built messages_e2e <"$kept/driver.json")" "$run/bin/messages_e2e"
rm "$kept"/*.json
# keeperd starts its window through it.
ln -s "$(readlink -f "$(command -v bash)")" "$run/bin/bash"

status=0
SANDBOX_HOME="$run" "$SANDBOX" --setenv KEEPER_MESSAGES_E2E sandbox \
  /home/user/bin/messages_e2e --synapse "$synapse" --port "$port" "${more[@]}" || status=$?

# The logs stay; the sandbox's home goes, unless something in it says why the
# run failed.
if [ -d "$run/logs" ]; then cp "$run"/logs/* "$kept/"; fi
if [ "$status" -eq 0 ]; then
  rm -rf "$run"
  echo "the logs and timings: $kept"
else
  echo "failed: the logs are in $kept, and the sandbox's home in $run" >&2
fi
exit "$status"
