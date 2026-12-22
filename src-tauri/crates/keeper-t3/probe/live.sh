#!/usr/bin/env bash
# OKR-1: keeper-t3's ignored live test against a throwaway T3 Code 0.1.17 with the stub agent, run
# inside sandbox.sh (no network but its own loopback, no real home, its own process tree). The
# person's own server and ~/.t3 do not exist in there; the test refuses their port and ~/.t3 anyway.
#
#   probe/live.sh --server /path/to/t3 [--port 3792]
#
# The sandbox hides /home, so the server must lie outside it (a Nix store path, a system bin).
# What the server prints is thrown away: it holds pairing codes of wide scope.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
server="" port=3792
while [ $# -gt 0 ]; do
  case "$1" in
    --server) server="$2"; shift 2 ;;
    --port) port="$2"; shift 2 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
[ -n "$server" ] || { echo "--server /path/to/t3 is required" >&2; exit 2; }
[ "$port" != 3773 ] || { echo "port 3773 is the person's own server: pick another" >&2; exit 2; }
case "$server" in /home/*) echo "the server must lie outside /home: the sandbox hides it" >&2; exit 2 ;; esac

# The test binary is built outside, where cargo may write, and copied into the sandbox's home.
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

exec "$here/sandbox.sh" bash -s -- "$server" "$port" <<'INSIDE'
set -euo pipefail
server="$1" port="$2"
home=/home/user base=/home/user/t3-home work=/home/user/work/live
mkdir -p "$base/userdata" "$work" "$home/bin"
for tool in node git bash sh env ls cat; do
  real="$(command -v "$tool" || true)"
  if [ -n "$real" ]; then ln -sf "$real" "$home/bin/$tool"; fi
done
# A disabled entry per built-in provider and the stub, so nothing else is ever started.
disabled=""
for driver in codex claudeAgent cursor fx opencode antigravity kiro pi muse; do
  disabled="$disabled\"$driver\":{\"driver\":\"$driver\",\"enabled\":false},"
done
cat > "$base/userdata/settings.json" <<JSON
{"providerInstances":{${disabled}"stub":{"driver":"acpRegistry","displayName":"Stub","enabled":true,
"config":{"source":"local","commandPath":"$home/bin/node","commandArgs":["/home/probe/stub-acp-agent.mjs"]}}}}
JSON
env -i HOME="$home" USER=user LANG=C.UTF-8 PATH="$home/bin" T3CODE_LAN=false \
  T3CODE_TELEMETRY_ENABLED=false T3CODE_NO_BROWSER=true \
  "$server" serve --host 127.0.0.1 --port "$port" --no-browser --base-dir "$base" "$work" \
  >/dev/null 2>&1 &
pid=$!
trap 'kill "$pid" 2>/dev/null; wait "$pid" 2>/dev/null || true' EXIT
ready=""
for _ in $(seq 600); do
  if [ -f "$base/userdata/server-runtime.json" ] && (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then
    ready=1
    break
  fi
  sleep 0.1
done
[ -n "$ready" ] || { echo "the server did not start" >&2; exit 1; }
KEEPER_T3_LIVE=1 KEEPER_COMPANION_HOME="$base" KEEPER_COMPANION_CLI="$server" \
  "$home/keeper-t3-tests" --ignored --exact live::live_session --nocapture
INSIDE
