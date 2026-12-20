#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# keeper's background service under a per-user LaunchAgent, end to end on a
# Mac (story E03 S2; E03-REQ-09, E03-REQ-13, E03-REQ-14, E03-REQ-15), with
# nothing of the person's touched: a scratch copy of a built keeper.app under
# its own bundle id and URL scheme, an agent with its own label, a scratch
# HOME (so keeperd, keeper-cli and keeper's window use a scratch data
# directory), and a cleanup that removes every job, plist, LaunchServices
# entry and folder it made.
#
#   1. The bundle (E03-REQ-09): Contents/MacOS/keeperd and the agent template
#      Contents/Library/LaunchAgents/dev.tgorka.keeperd.plist are there, and
#      `codesign --verify --deep --strict` passes on it and on the ad-hoc
#      re-signed scratch copy.
#   2. The scratch copy is registered (`lsregister -f`), the agent is the
#      bundle's own template with the scratch label, keeperd path, log and
#      HOME, and the wire is seeded on in wire/state.db.
#   3. bootstrap: keeperd runs; `keeper-cli app health` answers while no
#      keeper process of the scratch bundle exists (E03-REQ-13, OKR-2).
#   4. Idle (E03-REQ-14): keeperd's RSS and idle wakeups over
#      KEEPER_IDLE_SECONDS (default 600) with the wire on.
#   5. The wire switched off, the scratch `Contents/MacOS/keeper` launched as
#      a person would: the launcher hands `open_window` to keeperd and exits,
#      and a window appears whose process's parent is keeperd (E03-REQ-15),
#      polled for at least 10 s (lsappinfo and CGWindowList).
#
# Run it in the Mac's Aqua session (launchctl's gui/<uid> domain and windows
# need it), e.g. from a workstation:
#   osascript -e 'tell application "Terminal" to do script "bash <tree>/scripts/test-macos-launchagent.sh <keeper.app> > <out> 2>&1; exit"'
#
# Usage: scripts/test-macos-launchagent.sh [keeper.app]
#   (default: src-tauri/target/release/bundle/macos/keeper.app)
# KEEPER_SCRATCH: the scratch folder (default ~/keeper-d32/la; keep it short:
# wire.sock's path must fit macOS's 104-byte socket path).
set -euo pipefail

say() { printf '==> %s\n' "$*"; }
fail() { printf 'FAIL: %s\n' "$*"; exit 1; }

[ "$(uname -s)" = "Darwin" ] || fail "macOS only"
[ "$(launchctl managername)" = "Aqua" ] \
  || fail "run this in the Mac's Aqua session (Terminal), not over ssh: launchctl manager is $(launchctl managername)"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SOURCE_APP="${1:-$SCRIPT_DIR/../src-tauri/target/release/bundle/macos/keeper.app}"
[ -d "$SOURCE_APP" ] || fail "no bundle at $SOURCE_APP (build one: tauri build --bundles app)"
SOURCE_APP="$(cd "$SOURCE_APP" && pwd)"
IDLE_SECONDS="${KEEPER_IDLE_SECONDS:-600}"

ID="dev.tgorka.keeper.d32probe"
SCHEME="keeper-d32probe"
LABEL="dev.tgorka.keeperd.d32probe"
DOMAIN="gui/$(id -u)"
LSREGISTER=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
WORK="${KEEPER_SCRATCH:-$HOME/keeper-d32/la}"
APP="$WORK/D32Probe.app"
SCRATCH_HOME="$WORK/h"
DATA="$SCRATCH_HOME/Library/Application Support/dev.tgorka.keeper"
AGENT="$WORK/$LABEL.plist"
LOG="$WORK/keeperd.log"

case "$SOURCE_APP" in
  /Applications/*) say "reading $SOURCE_APP (never changed)";;
esac

# A subshell: its `set +e` never reaches the script.
cleanup() (
  set +e
  pkill -f "$APP/Contents/MacOS/keeper$" 2>/dev/null
  launchctl bootout "$DOMAIN/$LABEL" 2>/dev/null
  # bootout answers once keeperd has its SIGTERM; launchd keeps the job until
  # it exits (ExitTimeOut 45 s).
  for _ in $(seq 1 200); do
    launchctl print "$DOMAIN/$LABEL" >/dev/null 2>&1 || break
    sleep 0.25
  done
  pkill -f "$APP/Contents/MacOS/keeperd" 2>/dev/null
  rm -f "$AGENT"
  [ -d "$APP" ] && "$LSREGISTER" -u "$APP" 2>/dev/null
  rm -rf "$APP" "$SCRATCH_HOME"
  # What macOS keeps per bundle id under the real home (the scratch id's
  # alone).
  rm -rf "$HOME/Library/WebKit/$ID" "$HOME/Library/Caches/$ID" "$HOME/Library/HTTPStorages/$ID" \
    "$HOME/Library/Saved Application State/$ID.savedState" "$HOME/Library/Preferences/$ID.plist"
  for _ in $(seq 1 20); do
    pgrep -f "$APP/Contents/MacOS/" >/dev/null || break
    sleep 0.5
  done
  left=0
  if launchctl print "$DOMAIN/$LABEL" >/dev/null 2>&1; then echo "cleanup: job still loaded"; left=1; fi
  if [ -e "$AGENT" ]; then echo "cleanup: agent still there"; left=1; fi
  if "$LSREGISTER" -dump 2>/dev/null | grep -q "$APP"; then echo "cleanup: LaunchServices still lists $APP"; left=1; fi
  if pgrep -f "$APP/Contents/MacOS/" >/dev/null; then echo "cleanup: a scratch process runs"; left=1; fi
  [ "$left" = 0 ] && echo "cleanup: no scratch job, plist, process or LaunchServices entry left"
  # Its status: 0 only when nothing is left.
  [ "$left" = 0 ]
)

# A run before this one that did not finish.
if ! residue="$(cleanup)"; then
  printf '%s\n' "$residue"
  fail "an earlier run left scratch residue that cleanup could not remove (above); remove it by hand and run again"
fi
# Residue at the end fails the run, whatever it printed before.
trap 'cleanup || { echo "FAIL: the run left scratch residue (above)"; exit 1; }' EXIT
mkdir -p "$WORK"

# --- 1. The bundle ----------------------------------------------------------
say "bundle: $SOURCE_APP"
[ -x "$SOURCE_APP/Contents/MacOS/keeperd" ] || fail "Contents/MacOS/keeperd missing"
[ -s "$SOURCE_APP/Contents/Library/LaunchAgents/dev.tgorka.keeperd.plist" ] \
  || fail "Contents/Library/LaunchAgents/dev.tgorka.keeperd.plist missing"
codesign --verify --deep --strict "$SOURCE_APP" || fail "codesign --verify --deep --strict (the bundle)"
codesign -dv "$SOURCE_APP" 2>&1 | grep -E '^(Identifier|Signature|TeamIdentifier)=' || true
echo "PASS E03-REQ-09: keeperd and the agent template in the bundle; codesign --verify --deep --strict"

# --- 2. The scratch bundle and agent -----------------------------------------
say "scratch bundle $ID ($SCHEME://) at $APP"
cp -R "$SOURCE_APP" "$APP"
plutil -replace CFBundleIdentifier -string "$ID" "$APP/Contents/Info.plist"
plutil -replace CFBundleURLTypes -json \
  "[{\"CFBundleURLName\":\"$ID\",\"CFBundleURLSchemes\":[\"$SCHEME\"]}]" "$APP/Contents/Info.plist"
codesign --force --deep --sign - "$APP" 2>/dev/null
codesign --verify --deep --strict "$APP" || fail "codesign --verify --deep --strict (the scratch copy)"
"$LSREGISTER" -f "$APP"

say "agent $LABEL from the bundle's template"
cp "$APP/Contents/Library/LaunchAgents/dev.tgorka.keeperd.plist" "$AGENT"
plutil -replace Label -string "$LABEL" "$AGENT"
plutil -replace ProgramArguments -json "[\"$APP/Contents/MacOS/keeperd\",\"--service\"]" "$AGENT"
plutil -replace StandardOutPath -string "$LOG" "$AGENT"
plutil -replace StandardErrorPath -string "$LOG" "$AGENT"
plutil -replace AssociatedBundleIdentifiers -string "$ID" "$AGENT"
plutil -insert EnvironmentVariables -json "{\"HOME\":\"$SCRATCH_HOME\"}" "$AGENT"
plutil -lint "$AGENT"

say "the wire seeded on in $DATA/wire/state.db"
mkdir -p -m 700 "$SCRATCH_HOME" "$SCRATCH_HOME/Library" "$SCRATCH_HOME/Library/Application Support"
mkdir -p -m 700 "$DATA" "$DATA/wire"
sqlite3 "$DATA/wire/state.db" \
  "CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY NOT NULL, value TEXT NOT NULL);
   CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY NOT NULL, value TEXT NOT NULL);
   INSERT OR REPLACE INTO settings(key, value) VALUES ('wire.enabled', '1');"
chmod 600 "$DATA/wire/state.db"

# --- 3. keeperd under launchd, keeper-cli with no keeper ---------------------
say "launchctl bootstrap $DOMAIN"
launchctl bootstrap "$DOMAIN" "$AGENT"
keeperd_pid() {
  launchctl print "$DOMAIN/$LABEL" 2>/dev/null | sed -n 's/^\tpid = \([0-9][0-9]*\)$/\1/p'
}
for _ in $(seq 1 80); do
  [ -S "$DATA/wire/wire.sock" ] && [ -n "$(keeperd_pid)" ] && break
  sleep 0.25
done
PID="$(keeperd_pid)"
[ -n "$PID" ] || { tail -20 "$LOG"; fail "keeperd is not running under $LABEL"; }
[ -S "$DATA/wire/wire.sock" ] || { tail -20 "$LOG"; fail "wire.sock not bound"; }
say "keeperd pid $PID"

if pgrep -f "$APP/Contents/MacOS/keeper$" >/dev/null; then fail "a keeper process of the scratch bundle runs"; fi
HOME="$SCRATCH_HOME" "$APP/Contents/MacOS/keeper-cli" app health \
  || fail "keeper-cli app health"
if pgrep -f "$APP/Contents/MacOS/keeper$" >/dev/null; then fail "keeper-cli started a keeper process"; fi
echo "PASS E03-REQ-13: keeper-cli app health answered with no keeper process"

# --- 4. Idle -----------------------------------------------------------------
idle_row() { top -l 1 -pid "$PID" -stats pid,mem,idlew,cpu | tail -1; }
say "idle ${IDLE_SECONDS}s with the wire on"
START_ROW="$(idle_row)"
START_RSS="$(ps -o rss= -p "$PID" | tr -d ' ')"
sleep "$IDLE_SECONDS"
END_ROW="$(idle_row)"
END_RSS="$(ps -o rss= -p "$PID" | tr -d ' ')"
[ "$(keeperd_pid)" = "$PID" ] || fail "keeperd restarted while idle"
START_W="$(echo "$START_ROW" | awk '{print $3}' | tr -dc 0-9)"
END_W="$(echo "$END_ROW" | awk '{print $3}' | tr -dc 0-9)"
echo "idle: top start: $START_ROW"
echo "idle: top end:   $END_ROW"
echo "idle: rss start ${START_RSS} KiB, end ${END_RSS} KiB"
if [ -n "$START_W" ] && [ -n "$END_W" ] && [ "$IDLE_SECONDS" -gt 0 ]; then
  echo "idle: wakeups $((END_W - START_W)) in ${IDLE_SECONDS}s ($(( (END_W - START_W) / IDLE_SECONDS ))/s)"
fi

# --- 5. A launch with the wire off: the window is keeperd's child --------------
say "the wire switched off"
sqlite3 "$DATA/wire/state.db" "INSERT OR REPLACE INTO settings(key, value) VALUES ('wire.enabled', '0');"
sleep 2

cat >"$WORK/windows.swift" <<'SWIFT'
import CoreGraphics
let pid = Int32(CommandLine.arguments[1]) ?? -1
let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID)
  as? [[String: Any]] ?? []
let mine = list.filter {
  ($0[kCGWindowOwnerPID as String] as? Int32) == pid && ($0[kCGWindowLayer as String] as? Int) == 0
}
print(mine.count)
SWIFT
swiftc -O -o "$WORK/windows" "$WORK/windows.swift" 2>/dev/null || fail "the window counter did not build"

say "launching $APP/Contents/MacOS/keeper (the launcher path)"
set +e
HOME="$SCRATCH_HOME" "$APP/Contents/MacOS/keeper" >"$WORK/launcher.log" 2>&1
LAUNCHER_EXIT=$?
set -e
echo "launcher exit $LAUNCHER_EXIT"
[ "$LAUNCHER_EXIT" = 0 ] || { cat "$WORK/launcher.log"; fail "the launcher did not hand the launch to keeperd"; }

WINDOW_PID=""
SEEN=0
START=$(date +%s)
while :; do
  NOW=$(date +%s)
  ELAPSED=$((NOW - START))
  for candidate in $(pgrep -f "$APP/Contents/MacOS/keeper$"); do
    if [ "$(ps -o ppid= -p "$candidate" | tr -d ' ')" = "$PID" ]; then WINDOW_PID="$candidate"; fi
  done
  if [ -n "$WINDOW_PID" ]; then
    COUNT="$("$WORK/windows" "$WINDOW_PID")"
    [ "${COUNT:-0}" -gt 0 ] && SEEN=1
    echo "t+${ELAPSED}s: keeper pid $WINDOW_PID (parent $PID), on-screen windows $COUNT"
  else
    echo "t+${ELAPSED}s: no keeper process yet"
  fi
  if [ "$ELAPSED" -ge 10 ] && [ "$SEEN" = 1 ]; then break; fi
  [ "$ELAPSED" -ge 40 ] && break
  sleep 1
done
lsappinfo info -only bundleID -only pid -app "$ID" 2>/dev/null || true
[ -n "$WINDOW_PID" ] || { tail -30 "$LOG"; fail "no keeper process whose parent is keeperd"; }
[ "$SEEN" = 1 ] || { tail -30 "$LOG"; fail "keeper (pid $WINDOW_PID) showed no window"; }
echo "PASS E03-REQ-15: the launch brought a window whose parent is keeperd ($PID)"

echo "PASS"
