#!/usr/bin/env bash
#
# The companion window's live tests (E01-REQ-12/13/14), on Linux: keeper's own
# program as the window's process, in a real WebKitGTK web view under a virtual
# X display, with real pointer and key events.
#
#   scripts/companion-window-live.sh [--server /path/to/t3] [--shots <dir>]
#
# Two tests of `companion_window::live_tests`:
#   - on a page the test serves, which signs in as T3 Code's client does and
#     then tries everything the window must refuse, ask about or let through;
#   - with --server, on a real T3 Code 0.1.17: signing in, a conversation, a
#     session taken back, disconnecting and connecting again, light and dark.
#
# Everything runs in a sandbox (bubblewrap): no network but its own loopback,
# no real home, its own process tree and display. The person's own server,
# ~/.t3 and desktop do not exist in there; the only agent is
# `companion-live/agent.mjs`, which contacts nobody. What the server prints is
# thrown away: it holds pairing codes. The server must lie outside /home,
# which the sandbox hides (a Nix store path, a system directory).
#
#   KEEPER_NIX_PKGS  the nix packages of the shell crate's build, when they
#                    differ from the default list below.
#   KEEPER_LIVE_ONLY one test's name, to run it alone.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PKGS="${KEEPER_NIX_PKGS:-pkg-config webkitgtk_4_1 gtk3 libsoup_3 glib openssl librsvg gnumake perl}"
server="" shots=""
while [ $# -gt 0 ]; do
  case "$1" in
    --server) server="$2"; shift 2 ;;
    --shots) shots="$2"; shift 2 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
case "$server" in
  /home/*) echo "the server must lie outside /home: the sandbox hides it" >&2; exit 2 ;;
esac
if [ -n "$server" ] && [ ! -x "$server" ]; then
  echo "no program at $server" >&2
  exit 2
fi

run="$(mktemp -d)"
trap 'rm -rf "$run"' EXIT
mkdir -p "$run/bin" "$run/shots"
cp "$REPO_ROOT"/scripts/companion-live/* "$run/bin/"

# Both programs are built outside, where cargo may write: keeper itself, which
# is the window's process, and the tests, which are keeper's side of it.
cd "$REPO_ROOT/src-tauri"
# shellcheck disable=SC2086 # the package list is words
RUN="$run" nix-shell -p $PKGS --run '
  set -euo pipefail
  cargo build -p keeper --bin keeper --message-format=json > "$RUN/keeper.json"
  cargo test -p keeper-companion-host --lib --no-run --message-format=json > "$RUN/tests.json"
  # What a web view finds its parts by, as the build shell names it.
  env | grep -E "^(XDG_DATA_DIRS|GIO_EXTRA_MODULES|GST_PLUGIN_SYSTEM_PATH_1_0)=" > "$RUN/env" || true
'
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
cp "$(built keeper <"$run/keeper.json")" "$run/bin/keeper"
cp "$(built keeper_companion_host <"$run/tests.json")" "$run/bin/tests"
rm "$run"/*.json

status=0
RUN="$run" T3="$server" ONLY="${KEEPER_LIVE_ONLY:-}" nix-shell \
  -p bubblewrap xvfb openbox xdotool xprop imagemagick python3 nodejs git --run '
  exec bwrap --ro-bind / / --dev /dev --proc /proc --tmpfs /tmp --tmpfs /home --tmpfs /run/user \
    --dir /run/user/1000 --chmod 0700 /run/user/1000 --dir /tmp/.X11-unix --bind "$RUN" /home/user \
    --unshare-all --hostname live-host --die-with-parent --new-session \
    --clearenv --setenv PATH "$PATH" --setenv SHELL /bin/sh --chdir /home/user \
    bash /home/user/bin/inside.sh "$T3" $ONLY' || status=$?
if [ -n "$shots" ]; then
  mkdir -p "$shots"
  cp -f "$run"/shots/*.png "$shots"/ 2>/dev/null || true
fi
exit "$status"
