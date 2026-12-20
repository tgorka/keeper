#!/usr/bin/env bash
# Spike D2.1, macOS evidence: keeperd-probe's daemon as a LaunchAgent in the
# Aqua session execs the KeeperSpike bundle with one end of a socket pair;
# lsappinfo lists it as a foreground app; a same-uid impostor tries
# task_for_pid and wire.sock; `open keeper-spike-d21://…` reaches the shell
# (Apple event), and with no shell it reaches the launcher path.
#
# On Linux:  spike/keeperd-probe/macos/run-macos.sh --stage <ssh host>
#            (copies the probe and the keeper crates it links to
#            ~/keeper-spike-d21 on the Mac, this script beside them, and
#            macos/drcheck/ to ~/keeper-spike-d21/drcheck/)
# On macOS:  ~/keeper-spike-d21/run-macos.sh
#
# Scratch only: ~/keeper-spike-d21, the probe-only scheme and bundle id. The
# LaunchAgent, its plist, the LaunchServices registration, the bundle and
# every probe process are removed on exit (trap), and the script checks.
set -euo pipefail

if [[ "$(uname -s)" != Darwin ]]; then
  [[ "${1:-}" == --stage && -n "${2:-}" ]] || {
    echo "usage on Linux: $0 --stage <ssh host>" >&2
    exit 2
  }
  HOST=$2
  REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
  ssh -o BatchMode=yes "$HOST" \
    'mkdir -p ~/keeper-spike-d21/keeper/src-tauri ~/keeper-spike-d21/keeper/syncular ~/keeper-spike-d21/keeper/spike ~/keeper-spike-d21/drcheck'
  rsync -a "$REPO/src-tauri/Cargo.toml" "$HOST:keeper-spike-d21/keeper/src-tauri/"
  rsync -a --delete --exclude target "$REPO/src-tauri/crates/" "$HOST:keeper-spike-d21/keeper/src-tauri/crates/"
  rsync -a "$REPO/syncular/limits.json" "$HOST:keeper-spike-d21/keeper/syncular/"
  rsync -a --delete --exclude target --exclude macos/build \
    "$REPO/spike/keeperd-probe/" "$HOST:keeper-spike-d21/keeper/spike/keeperd-probe/"
  rsync -a "$REPO/spike/keeperd-probe/macos/run-macos.sh" "$HOST:keeper-spike-d21/run-macos.sh"
  # The fallback check, where its evidence names it: ~/keeper-spike-d21/drcheck/run-drcheck.sh.
  rsync -a --exclude build "$REPO/spike/keeperd-probe/macos/drcheck/" "$HOST:keeper-spike-d21/drcheck/"
  echo "staged on $HOST:~/keeper-spike-d21; run: ssh $HOST '~/keeper-spike-d21/run-macos.sh'"
  exit 0
fi

ROOT="$HOME/keeper-spike-d21"
SRC="$ROOT/keeper/spike/keeperd-probe"
export CARGO_TARGET_DIR="$ROOT/target"
PROBE="$CARGO_TARGET_DIR/release/keeperd-probe"
APP="$ROOT/build/KeeperSpike.app"
BUNDLE_ID=dev.tgorka.keeper-spike-d21
SCHEME=keeper-spike-d21
LABEL=dev.tgorka.keeper-spike-d21.daemon
DOMAIN="gui/$(id -u)"
PLIST="$HOME/Library/LaunchAgents/$LABEL.plist"
LSREGISTER=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
LOGS="$ROOT/logs"
OUT="$LOGS/run.log"

rm -rf "$LOGS" "$ROOT/data" "$ROOT/bench"
mkdir -p "$LOGS"
: >"$LOGS/swift.log"

say() { printf '== %s\n' "$*" | tee -a "$OUT"; }
note() { printf '%s\n' "$*" | tee -a "$OUT"; }
# Every core assertion that fails is recorded; the script exits 1 at the end
# when any did (review HIGH 2): this script is the owed HITL leg's evidence.
FAILED=()
fail() { FAILED+=("$*"); printf 'FAIL: %s\n' "$*" | tee -a "$OUT"; }
expect_log() { # expect_log <label> <file> <extended regex> [count]
  local n
  n=$(grep -cE -- "$3" "$2" 2>/dev/null || true)
  if ((n >= ${4:-1})); then note "ok: $1 ($n)"; else fail "$1: expected ${4:-1}, found $n"; fi
}
ms() { perl -MTime::HiRes=time -e 'printf "%d\n", time*1000'; }
wait_for() { # wait_for <file> <pattern> <seconds>
  local deadline=$((SECONDS + $3))
  while ((SECONDS < deadline)); do
    if grep -q -- "$2" "$1" 2>/dev/null; then return 0; fi
    sleep 0.05
  done
  return 1
}

cleanup() {
  set +e
  launchctl bootout "$DOMAIN/$LABEL" 2>/dev/null
  rm -f "$PLIST"
  pkill -f "$APP/Contents/MacOS/KeeperSpike" 2>/dev/null
  pkill -f "$PROBE" 2>/dev/null
  sleep 0.5
  "$LSREGISTER" -u "$APP" 2>/dev/null
  rm -rf "$APP" "$ROOT/data" "$ROOT/bench"
  {
    echo "== cleanup check"
    if launchctl print "$DOMAIN/$LABEL" >/dev/null 2>&1; then echo "agent: STILL LOADED"; else echo "agent: gone"; fi
    echo "plist: $(ls "$PLIST" 2>/dev/null || echo absent)"
    echo "probe processes: $(pgrep -f "KeeperSpike|keeperd-probe (daemon|shell|bench|launch|impostor)" | wc -l | tr -d ' ')"
    echo "running bundle: $(lsappinfo find bundleid=$BUNDLE_ID 2>/dev/null || true)"
    echo "LaunchServices entries naming the bundle: $("$LSREGISTER" -dump 2>/dev/null | grep -c "$BUNDLE_ID" || true)"
    echo "bundle on disk: $(ls -d "$APP" 2>/dev/null || echo absent)"
  } | tee -a "$OUT"
  echo "logs: $LOGS"
}
trap cleanup EXIT

say "environment"
note "$(sw_vers -productName) $(sw_vers -productVersion) ($(sw_vers -buildVersion)) $(uname -m)"
note "ssh session: $(launchctl managername 2>/dev/null || echo '?') bootstrap; console user: $(stat -f %Su /dev/console)"
note "console locked: $(ioreg -n Root -d1 | grep -o 'CGSSessionScreenIsLocked"=[A-Za-z]*' | cut -d= -f2 || echo no)"

say "build"
cargo build --release --manifest-path "$SRC/Cargo.toml" 2>&1 | tail -1 | tee -a "$OUT"
"$SRC/macos/build.sh" "$ROOT/build" | tee -a "$OUT"

say "register the bundle with LaunchServices"
"$LSREGISTER" -f "$APP"
note "registered: $APP"

# The Dock's item names, one per line, trimmed; the shell's is
# CFBundleName (KeeperSpike) or its display name, matched whole.
dock_items() {
  osascript -e 'tell application "System Events" to get name of every UI element of list 1 of application process "Dock"' 2>/dev/null |
    tr ',' '\n' | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//' | grep -ixE 'keeperspike|keeper spike d2\.1' || true
}

say "baseline: no probe shell running and no Dock item for it before the launch"
BASE_PROCS=$(pgrep -f "$APP/Contents/MacOS/KeeperSpike" | tr '\n' ' ' || true)
BASE_DOCK=$(dock_items | tr '\n' ' ')
note "probe shell processes: ${BASE_PROCS:-none}; Dock items naming the shell: ${BASE_DOCK:-none}"
if [[ -n "$BASE_PROCS" || -n "$BASE_DOCK" ]]; then
  fail "the baseline is not clean: a window or Dock item seen later could be a stranger's"
  exit 1
fi

say "bootstrap the daemon as a LaunchAgent into $DOMAIN"
mkdir -p "$(dirname "$PLIST")"
sed -e "s|@ROOT@|$ROOT|g" -e "s|@PROBE@|$PROBE|g" -e "s|@APP@|$APP|g" \
  "$SRC/macos/$LABEL.plist.in" >"$PLIST"
plutil -lint "$PLIST" >/dev/null
T0=$(ms)
launchctl bootstrap "$DOMAIN" "$PLIST"
if ! wait_for "$LOGS/swift.log" "shell.ready" 20; then
  say "the shell never became ready"
  cat "$LOGS/daemon.log" "$LOGS/swift.log" 2>/dev/null
  exit 1
fi
note "bootstrap -> shell.ready: $(($(ms) - T0)) ms"
DAEMON_PID=$(launchctl print "$DOMAIN/$LABEL" | awk '$1 == "pid" {print $3; exit}')
SHELL_PID=$(pgrep -P "$DAEMON_PID" -f KeeperSpike | head -1)
note "daemon pid=$DAEMON_PID shell pid=$SHELL_PID (ppid $(ps -o ppid= -p "$SHELL_PID" | tr -d ' '))"
note "launchd job: $(launchctl print "$DOMAIN/$LABEL" | grep -E '^\s*(state|domain|type|session) =' | tr -s ' \n' ' ')"

say "LaunchServices: the shell as an application"
ASN=$(lsappinfo find "bundleid=$BUNDLE_ID" | head -1)
note "lsappinfo find bundleid=$BUNDLE_ID -> ${ASN:-NOT FOUND}"
if [[ -n "$ASN" ]]; then
  INFO=$(lsappinfo info -only name -only pid -only bundleid -only ApplicationType -only LSBackgroundOnly "$ASN")
  note "$INFO"
  grep -q 'Foreground' <<<"$INFO" || fail "LaunchServices does not list the shell as a foreground app"
else
  fail "LaunchServices does not know the running bundle"
fi
note "front: $(lsappinfo info -only name -only pid "$(lsappinfo front)" | tr -s '\n' ' ')"
# AppKit orders the window in after shell.ready, and on a loaded Mac that
# lags by seconds: the first run read the window list ~0.5 s after
# shell.ready, found onscreen=false, and the shell was killed ~1.4 s later,
# before its window or Dock icon could appear. Wait for each, up to 20 s:
# the shell's own titled window (layer 0) on screen, and the Dock item.
W0=$(ms)
WINDOW_MS='' DOCK_MS=''
DEADLINE=$((SECONDS + 20))
while ((SECONDS < DEADLINE)); do
  if [[ -z "$WINDOW_MS" ]] && "$APP/Contents/MacOS/KeeperSpike" --windows "$SHELL_PID" | grep -q 'name=keeper-spike-d21 layer=0 onscreen=true'; then
    WINDOW_MS=$(($(ms) - W0))
  fi
  if [[ -z "$DOCK_MS" ]] && [[ -n "$(dock_items)" ]]; then DOCK_MS=$(($(ms) - W0)); fi
  [[ -n "$WINDOW_MS" && -n "$DOCK_MS" ]] && break
  sleep 0.2
done
note "$("$APP/Contents/MacOS/KeeperSpike" --windows "$SHELL_PID" | grep -E 'name=keeper-spike-d21|windows owned')"
if [[ -n "$ASN" ]]; then
  note "lsappinfo now: $(lsappinfo info -only bundlepath -only executablepath -only ApplicationType "$ASN" | tr -s ' \n' ' ')"
fi
note "dock items naming the shell: $(dock_items | tr '\n' ' ')"
if command -v peekaboo >/dev/null; then
  note "peekaboo: $(peekaboo list windows --app "PID:$SHELL_PID" --json 2>/dev/null |
    grep -E '"(title|isOnScreen|isFrontmost|isKeyWindow|subrole)"' | tr -d ' \n')"
fi
if [[ -n "$WINDOW_MS" ]]; then note "shell.ready -> window on screen: <= $WINDOW_MS ms after the first check"; else
  fail "the window server lists no on-screen window for the shell after 20 s"
fi
if [[ -n "$DOCK_MS" ]]; then note "shell.ready -> Dock item: <= $DOCK_MS ms after the first check"; else
  fail "the Dock lists no item for the shell after 20 s"
fi
if wait_for "$LOGS/swift.log" "shell.window" 10; then
  note "the shell's own view, 2 s after shell.ready: $(grep 'shell.window' "$LOGS/swift.log" | tail -1 | sed 's/.*shell.window //')"
fi

say "impostor: same uid (this ssh session), not a descendant of the daemon"
set +e
"$PROBE" impostor --pid "$SHELL_PID" --data-dir "$ROOT/data" 2>&1 | tee -a "$LOGS/impostor.log" | tee -a "$OUT"
IMPOSTOR_WIRE=${PIPESTATUS[0]}
"$APP/Contents/MacOS/KeeperSpike" --impostor "$SHELL_PID" 2>&1 | tee -a "$OUT"
IMPOSTOR_TASK=${PIPESTATUS[0]}
set -e
note "impostor exits: wire=$IMPOSTOR_WIRE task_for_pid=$IMPOSTOR_TASK (0 = refused, 1 = taken, 3 = inconclusive)"
((IMPOSTOR_WIRE == 0)) || fail "wire impostor exit $IMPOSTOR_WIRE"
((IMPOSTOR_TASK == 0)) || fail "task_for_pid impostor exit $IMPOSTOR_TASK"

say "deep link with the shell running: open $SCHEME://x/from-open"
L0=$(ms)
open "$SCHEME://x/from-open" 2>&1 | tee -a "$OUT" || true
if wait_for "$LOGS/swift.log" "link delivered to the shell.*from-open" 10; then
  note "open -> link in the shell: $(($(ms) - L0)) ms"
else
  fail "link NOT delivered to the running shell"
fi

say "deep link with no shell: the launcher path"
kill "$SHELL_PID"
wait_for "$LOGS/daemon.log" "the shell exited" 10 || fail "the shell did not exit on SIGTERM"
L0=$(ms)
open "$SCHEME://x/no-shell" 2>&1 | tee -a "$OUT" || true
if wait_for "$LOGS/swift.log" "launcher: link sent.*no-shell" 10; then
  note "open -> launcher -> wire.sock: $(($(ms) - L0)) ms"
else
  fail "launcher path NOT taken"
fi

say "boot the agent out"
launchctl bootout "$DOMAIN/$LABEL"
sleep 1

say "excerpts"
grep -E "adopted|over the pair|over wire.sock|handler counts|child of the shell|shell.ready|via Apple event|launcher|impostor" \
  "$LOGS/swift.log" | tee -a "$OUT"
grep -E "daemon.ready|started the shell|probe.link ran|pair call answered|the shell exited|no shell attached|daemon.summary" \
  "$LOGS/daemon.log" | tee -a "$OUT"

say "assertions over the logs"
SW="$LOGS/swift.log"
expect_log "shell adopted its end, close-on-exec again, variable unset" "$SW" \
  'shell adopted its end of the pair fd=[0-9]+ cloexec=true env_unset=true'
expect_log "probe.decide over the pair as Local" "$SW" 'shell call over the pair operation=probe.decide .*"caller":"local".* local=true'
expect_log "probe.secret over the pair as Local" "$SW" 'shell call over the pair operation=probe.secret .*"caller":"local".* local=true'
expect_log "decide/secret over wire.sock answer NOT_FOUND on cli and mcp" "$SW" \
  'shell call over wire.sock door=(cli|mcp) operation=probe.(decide|secret) answer=error NOT_FOUND' 4
expect_log "a child of the shell sees neither the fd nor the variable" "$SW" 'child_sees=fd[0-9]+=closed KEEPER_SHELL_FD=unset'
expect_log "the daemon started the shell, its own copy of the end close-on-exec (read)" "$LOGS/daemon.log" \
  'daemon started the shell with one end of a socket pair .*fd=[0-9]+ parent_cloexec=Some\(true\)'
expect_log "launcher path: the link reached the daemon over wire.sock" "$LOGS/daemon.log" \
  'probe.link ran: handing the link to the shell caller=wire:cli'

say "spawn-check: a shell path that cannot be executed makes spawn fail (fd 0 and fd 3 free)"
if "$PROBE" spawn-check 2>&1 | tee -a "$OUT" | grep -q 'spawn-check.summary .*preserved_answers_err=true'; then
  note "ok: preserved_fds spawn of a missing shell answers Err"
else
  fail "spawn-check: preserved_fds spawn of a missing shell did not answer Err"
fi

say "bench: 1000 probe.ping round trips over the pair and over wire.sock"
"$PROBE" daemon --data-dir "$ROOT/bench" --child bench --exit-with-child 2>&1 | grep -E "bench:" | tee -a "$OUT" ||
  fail "bench printed no result"

if ((${#FAILED[@]})); then
  say "FAILED: ${#FAILED[@]} assertion(s)"
  printf '  - %s\n' "${FAILED[@]}" | tee -a "$OUT"
  exit 1
fi
say "PASS: every assertion held"
