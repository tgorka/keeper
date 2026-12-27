#!/usr/bin/env bash
#
# The companion end to end, on Linux (companion E01 S9): the real T3 Code
# server with a stand-in agent, the real keeperd as systemd starts it with a
# drive it may write, and the person's part of it through the dispatch
# keeper's window uses. It proves, in this order: off; found and connected;
# a conversation followed and organised; saved in its session; what agents begin
# (ids of `mcp:launch:…`, and with a `%` in them) the same; T3 and keeperd each
# restarted; the doors; the companion window; given back; nothing left, and no
# title, project or folder in keeperd's logs at trace.
#
#   scripts/companion-e2e.sh --server /path/to/t3 [--port 3792]
#                            [--no-window | --keeper /path/to/keeper]
#
# Everything runs in keeper-t3's sandbox (bubblewrap): no network but its own
# loopback, no real home, no socket of this machine's services, its own
# process tree, and for the window a display of its own. The person's own T3,
# ~/.t3, keeper and desktop do not exist in there, and the run refuses their
# port, a server under /home, and any home that is not the sandbox's. The only
# agent is keeper-t3's `stub-acp-agent.mjs`, which contacts nobody. What T3
# prints is thrown away: it holds pairing codes.
#
# The log, the timings (report.json) and keeperd's own logs stay in
# src-tauri/target/companion-e2e/. The driver is
# src-tauri/crates/keeperd/examples/companion_e2e/.
#
# The window's steps run when keeper has the companion window's process
# (crates/keeper-companion-host/src/companion_process): keeper itself is then built, in the
# nix-shell of docs/linux.md, and shown under Xvfb. --keeper names one already
# built instead.
#
#   KEEPER_NIX_PKGS  the nix packages of the shell crate's build, when they
#                    differ from the default list below.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PKGS="${KEEPER_NIX_PKGS:-pkg-config webkitgtk_4_1 gtk3 libsoup_3 glib openssl librsvg gnumake perl}"
PROBE="$REPO_ROOT/src-tauri/crates/keeper-t3/probe"
server="" port=3792 window=1 keeper=""
while [ $# -gt 0 ]; do
  case "$1" in
    --server) server="${2:-}"; shift 2 ;;
    --port) port="${2:-}"; shift 2 ;;
    --no-window) window=0; shift ;;
    --keeper) keeper="${2:-}"; shift 2 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
[ -n "$server" ] || { echo "--server /path/to/t3 is required" >&2; exit 2; }
[[ "$port" =~ ^[0-9]+$ ]] && [ "$port" -ge 1024 ] && [ "$port" -le 65535 ] ||
  { echo "not a port: $port" >&2; exit 2; }
[ "$port" -ne 3773 ] || { echo "port 3773 is the person's own server's: pick another" >&2; exit 2; }
# The one the path leads to: the sandbox hides /home and what a link there names.
server="$(readlink -f -- "$server")"
case "$server" in
  /home/* | /root/* | /run/*) echo "the server must lie outside /home: the sandbox hides it" >&2; exit 2 ;;
esac
[ -x "$server" ] || { echo "no program at $server" >&2; exit 2; }
if [ -n "$keeper" ]; then
  keeper="$(readlink -f -- "$keeper")"
  [ -x "$keeper" ] || { echo "no program at $keeper" >&2; exit 2; }
fi

cd "$REPO_ROOT/src-tauri"
kept="$PWD/target/companion-e2e"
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
cargo build -p keeperd --example companion_e2e --message-format=json >"$kept/driver.json"
cp "$(built keeperd <"$kept/bins.json")" "$run/bin/keeperd"
cp "$(built keeper-cli <"$kept/bins.json")" "$run/bin/keeper-cli"
cp "$(built companion_e2e <"$kept/driver.json")" "$run/bin/companion_e2e"
rm "$kept"/*.json

# What T3 and its agent may find by name.
for tool in node git bash sh env ls cat; do
  real="$(command -v "$tool" || true)"
  if [ -n "$real" ]; then ln -s "$(readlink -f "$real")" "$run/bin/$tool"; fi
done

status=0
driver=(/home/user/bin/companion_e2e --server "$server" --port "$port"
  --agent /home/probe/stub-acp-agent.mjs)
if [ "$window" = 1 ] && { [ -n "$keeper" ] || [ -d crates/keeper-companion-host/src/companion_process ]; }; then
  # shellcheck disable=SC2086 # the package list is words
  KEPT="$kept" KEEPER="$keeper" nix-shell -p $PKGS --run '
    set -euo pipefail
    [ -n "$KEEPER" ] || cargo build -p keeper --bin keeper --message-format=json > "$KEPT/keeper.json"
    # What a web view finds its parts by, as the build shell names it.
    env | grep -E "^(XDG_DATA_DIRS|GIO_EXTRA_MODULES|GST_PLUGIN_SYSTEM_PATH_1_0)=" > "$KEPT/home/bin/web-view.env" || true
  '
  [ -n "$keeper" ] || keeper="$(built keeper <"$kept/keeper.json")"
  cp "$keeper" "$run/bin/keeper"
  rm -f "$kept/keeper.json"
  cat >"$run/bin/on-a-display" <<'INSIDE'
#!/usr/bin/env bash
# A display of its own, then what it is asked to run.
set -euo pipefail
export DISPLAY=:7 GDK_BACKEND=x11 WEBKIT_DISABLE_COMPOSITING_MODE=1
while IFS= read -r variable; do export "${variable?}"; done <"$HOME/bin/web-view.env"
mkdir -p /tmp/.X11-unix
Xvfb "$DISPLAY" -screen 0 1400x900x24 -nolisten tcp >/dev/null 2>&1 &
for _ in $(seq 100); do
  [ -S /tmp/.X11-unix/X7 ] && break
  sleep 0.1
done
exec "$@"
INSIDE
  chmod +x "$run/bin/on-a-display"
  driver=(/home/user/bin/on-a-display "${driver[@]}" --window-program /home/user/bin/keeper)
  RUN="$run" SANDBOX="$PROBE/sandbox.sh" nix-shell -p bubblewrap xvfb --run "
    SANDBOX_HOME=\"\$RUN\" SANDBOX_PATH=\"\$PATH\" exec \"\$SANDBOX\" \
      --setenv KEEPER_COMPANION_E2E sandbox $(printf '%q ' "${driver[@]}")" || status=$?
else
  SANDBOX_HOME="$run" "$PROBE/sandbox.sh" --setenv KEEPER_COMPANION_E2E sandbox \
    "${driver[@]}" || status=$?
fi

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
