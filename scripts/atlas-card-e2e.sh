#!/usr/bin/env bash
#
# An atlas card in a real T3 Code conversation, end to end, on Linux (companion
# E04 S5): the real T3 Code server and its web client in a real browser, a real
# agent program, the real `keeper-cli mcp` and the real keeper with its window.
# The journey: the agent shows a card; the card asks for what it may not have; a
# stone is picked and the agent told; a stone is opened and keeper stands on it;
# the session ends, T3 starts again and the card is still there; then the card
# in keeper's companion window, dark and light.
#
#   scripts/atlas-card-e2e.sh --server /path/to/t3 --agent claude|codex
#                             [--program /path/to/agent] [--port 3793]
#                             [--shots <dir>] [--no-window]
#
# What stands in for something: the model (`atlas-card-live/model.mjs`, on
# loopback, reached the way each program documents for a server of one's own)
# and keeper-hq (the stand-in server of keeper-cli's tests, with a made-up
# domain). The agent program runs unmodified, as T3 starts it; it has no key, no
# account and no configuration of the person's.
#
# Everything runs in keeper-t3's sandbox (bubblewrap): no network but its own
# loopback, no real home, no socket of this machine's services, its own process
# tree and display. The person's own T3, ~/.t3, ~/.claude, ~/.codex, keeper and
# desktop do not exist in there. What T3 prints is thrown away: it holds pairing
# codes. The programs must lie outside /home, which the sandbox hides.
#
# The log, the records and the pictures stay in src-tauri/target/atlas-card-e2e/.
#
#   KEEPER_NIX_PKGS  the nix packages of the shell crate's build, when they
#                    differ from the default list below.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PKGS="${KEEPER_NIX_PKGS:-pkg-config webkitgtk_4_1 gtk3 libsoup_3 glib openssl librsvg gnumake perl}"
server="" agent="" program="" port=3793 shots="" window=1
while [ $# -gt 0 ]; do
  case "$1" in
    --server) server="${2:-}"; shift 2 ;;
    --agent) agent="${2:-}"; shift 2 ;;
    --program) program="${2:-}"; shift 2 ;;
    --port) port="${2:-}"; shift 2 ;;
    --shots) shots="${2:-}"; shift 2 ;;
    --no-window) window=0; shift ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
case "$agent" in
  claude | codex) ;;
  *) echo "--agent claude or --agent codex is required: T3 draws cards for these two" >&2; exit 2 ;;
esac
[[ "$port" =~ ^[0-9]+$ ]] && [ "$port" -ge 1024 ] && [ "$port" -le 65535 ] ||
  { echo "not a port: $port" >&2; exit 2; }
[ "$port" -ne 3773 ] || { echo "port 3773 is the person's own server's: pick another" >&2; exit 2; }
outside() {
  local found
  found="$(readlink -f -- "$1")"
  case "$found" in
    /home/* | /root/* | /run/*) echo "$1 must lie outside /home: the sandbox hides it" >&2; exit 2 ;;
  esac
  [ -x "$found" ] || { echo "no program at $1" >&2; exit 2; }
  echo "$found"
}
[ -n "$server" ] || { echo "--server /path/to/t3 is required" >&2; exit 2; }
server="$(outside "$server")"
program="$(outside "${program:-$(command -v "$agent" || echo "$agent")}")"
browser="$(outside "$(command -v chromium || command -v google-chrome || echo chromium)")"

kept="$REPO_ROOT/src-tauri/target/atlas-card-e2e/$agent"
run="$kept/home"
rm -rf "$kept"
mkdir -p "$run/bin" "$run/logs" "$run/shots"
chmod 700 "$run"
cp "$REPO_ROOT"/scripts/atlas-card-live/* "$REPO_ROOT/scripts/companion-live/page.py" "$run/bin/"
cp -r "$REPO_ROOT/catalogue/modules" "$run/bin/catalogue-modules"

# Everything is built outside, where cargo may write, and copied into the
# sandbox's home, which hides the checkout. keeper carries its own page, as a
# release does: a plain debug build asks a dev server for it.
(cd "$REPO_ROOT" && bun run build >"$kept/frontend.log" 2>&1) ||
  { tail -40 "$kept/frontend.log" >&2; exit 1; }
rm "$kept/frontend.log"
cd "$REPO_ROOT/src-tauri"
# shellcheck disable=SC2086 # the package list is words
KEPT="$kept" WINDOW="$window" nix-shell -p $PKGS --run '
  set -euo pipefail
  cargo build -p keeper-cli --bins --message-format=json > "$KEPT/built.json"
  cargo build -p keeper --bin keeper --features tauri/custom-protocol \
    --message-format=json >> "$KEPT/built.json"
  cargo test -p keeper-cli --test atlas_card_live --no-run --message-format=json >> "$KEPT/built.json"
  if [ "$WINDOW" = 1 ]; then
    cargo test -p keeper-companion-host --lib --no-run --message-format=json >> "$KEPT/built.json"
  fi
  # What a web view finds its parts by, as the build shell names it.
  env | grep -E "^(XDG_DATA_DIRS|GIO_EXTRA_MODULES|GST_PLUGIN_SYSTEM_PATH_1_0)=" > "$KEPT/home/env" || true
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
print(found)' "$1" <"$kept/built.json"
}
cp "$(built keeper)" "$run/bin/keeper"
cp "$(built keeper-cli)" "$run/bin/keeper-cli"
cp "$(built atlas_card_live)" "$run/bin/keepers-side"
if [ "$window" = 1 ]; then cp "$(built keeper_companion_host)" "$run/bin/window-tests"; fi
rm "$kept/built.json"

status=0
RUN="$run" SANDBOX="$REPO_ROOT/src-tauri/crates/keeper-t3/probe/sandbox.sh" nix-shell \
  -p bubblewrap xvfb openbox xdotool imagemagick python3 nodejs git --run "
    SANDBOX_HOME=\"\$RUN\" SANDBOX_PATH=\"\$PATH\" exec \"\$SANDBOX\" \
      --setenv KEEPER_ATLAS_CARD_E2E sandbox bash /home/user/bin/inside.sh \
      $(printf '%q ' --server "$server" --port "$port" --agent "$agent" --program "$program" \
        --browser "$browser" --window "$window")" || status=$?

# The records and pictures stay; the sandbox's home goes, unless something in it
# says why the run failed.
cp -r "$run/logs" "$run/shots" "$kept/"
if [ -n "$shots" ]; then
  mkdir -p "$shots"
  cp -f "$run"/shots/cards-*.png "$shots"/ 2>/dev/null || true
fi
if [ "$status" -eq 0 ]; then
  rm -rf "$run"
  echo "the log, the records and the pictures: $kept"
else
  echo "failed: see $kept/logs, and the sandbox's home in $run" >&2
fi
exit "$status"
