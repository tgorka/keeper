#!/usr/bin/env bash
# Spike D2.1, macOS controls: the same KeeperSpike bundle (`--show`: the
# shell's window, no pair) started along each launch path, to find which one
# leaves the window off screen and the Dock without an icon.
#
#   open        `open -n -a` (LaunchServices)
#   exec        the inner binary exec'd from this shell
#   agent       a LaunchAgent in gui/<uid> whose program is the inner binary
#   agent-sh    the same agent through /bin/sh -c 'exec …'
#   agent-noxpc the same, with XPC_SERVICE_NAME unset before the exec
#   agent-open  the agent runs `open -n -a` instead of exec'ing the binary
#
# Run on the Mac in the console session (Terminal), after run-macos.sh has
# staged and built: ~/keeper-spike-d21/keeper/spike/keeperd-probe/macos/controls-macos.sh
# [variant …]. Scratch only; the trap removes the agent, its plist, the
# LaunchServices registration, the bundle and every probe process.
set -uo pipefail
ROOT="$HOME/keeper-spike-d21"
SRC="$ROOT/keeper/spike/keeperd-probe"
APP="$ROOT/build/KeeperSpike.app"
BIN="$APP/Contents/MacOS/KeeperSpike"
BUNDLE_ID=dev.tgorka.keeper-spike-d21
LABEL=dev.tgorka.keeper-spike-d21.control
DOMAIN="gui/$(id -u)"
PLIST="$HOME/Library/LaunchAgents/$LABEL.plist"
LSREGISTER=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
LOGS="$ROOT/logs"
OUT="$LOGS/controls.log"
export KEEPER_SPIKE_ROOT="$ROOT"

mkdir -p "$LOGS"
: >"$OUT"
note() { printf '%s\n' "$*" | tee -a "$OUT"; }

stop_all() {
  launchctl bootout "$DOMAIN/$LABEL" 2>/dev/null
  rm -f "$PLIST"
  pkill -f "$BIN" 2>/dev/null
  sleep 1
}
cleanup() {
  stop_all
  "$LSREGISTER" -u "$APP" 2>/dev/null
  rm -rf "$APP"
  note "== cleanup check"
  note "agent: $(launchctl print "$DOMAIN/$LABEL" >/dev/null 2>&1 && echo STILL LOADED || echo gone)"
  note "plist: $(ls "$PLIST" 2>/dev/null || echo absent)"
  note "probe processes: $(pgrep -f KeeperSpike | wc -l | tr -d ' ')"
  note "running bundle: $(lsappinfo find bundleid=$BUNDLE_ID 2>/dev/null)"
  note "LaunchServices entries naming the bundle: $("$LSREGISTER" -dump 2>/dev/null | grep -c "$BUNDLE_ID")"
}
trap cleanup EXIT

agent() { # agent <ProgramArguments…>: bootstrap a LaunchAgent running them
  {
    printf '<?xml version="1.0" encoding="UTF-8"?>\n<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">\n'
    printf '<plist version="1.0"><dict><key>Label</key><string>%s</string><key>ProgramArguments</key><array>' "$LABEL"
    for a in "$@"; do printf '<string>%s</string>' "$a"; done
    printf '</array><key>EnvironmentVariables</key><dict><key>KEEPER_SPIKE_ROOT</key><string>%s</string></dict>' "$ROOT"
    printf '<key>RunAtLoad</key><true/><key>KeepAlive</key><false/>'
    printf '<key>LimitLoadToSessionType</key><string>Aqua</string><key>ProcessType</key><string>Interactive</string></dict></plist>\n'
  } >"$PLIST"
  plutil -lint "$PLIST" >/dev/null && launchctl bootstrap "$DOMAIN" "$PLIST"
}

observe() { # observe <variant>
  local asn pid
  sleep 5
  asn=$(lsappinfo find "bundleid=$BUNDLE_ID" | head -1)
  pid=$(pgrep -f "$BIN --show" | head -1)
  note "lsappinfo: $(lsappinfo info -only name -only pid -only bundlepath -only executablepath -only ApplicationType "$asn" 2>/dev/null | tr -s ' \n' ' ')"
  note "lsappinfo flags: $(lsappinfo info "$asn" 2>/dev/null | grep -oE 'pid = [0-9]+ [^t]*' | head -1)"
  note "self: $(grep 'shell.window' "$LOGS/swift.log" | tail -1 | sed 's/.*shell.window //')"
  note "windows: $("$BIN" --windows "${pid:-0}" | tr '\n' ' ')"
  note "dock: $(osascript -e 'tell application "System Events" to get name of every UI element of list 1 of application process "Dock"' 2>&1 | tr ',' '\n' | grep -ciE 'keeper ?spike') item(s) naming the shell"
  if command -v peekaboo >/dev/null; then
    note "peekaboo: $(peekaboo list windows --app "PID:${pid:-0}" --json 2>&1 | tr -d '\n' | tr -s ' ' | cut -c1-400)"
  fi
}

run() { # run <variant>
  note "== $1"
  : >"$LOGS/swift.log"
  case $1 in
    open) open -n -a "$APP" --args --show ;;
    exec) "$BIN" --show >/dev/null 2>&1 & ;;
    agent) agent "$BIN" --show ;;
    agent-sh) agent /bin/sh -c "exec '$BIN' --show" ;;
    agent-noxpc) agent /bin/sh -c "unset XPC_SERVICE_NAME; exec '$BIN' --show" ;;
    agent-open) agent /usr/bin/open -n -a "$APP" --args --show ;;
    *) note "unknown variant $1"; return ;;
  esac
  observe "$1"
  stop_all
}

note "$(sw_vers -productVersion) ($(sw_vers -buildVersion)); console user $(stat -f %Su /dev/console); bootstrap $(launchctl managername)"
"$SRC/macos/build.sh" "$ROOT/build" >/dev/null
"$LSREGISTER" -f "$APP"
for v in "${@:-open exec agent agent-sh agent-noxpc agent-open}"; do
  for w in $v; do run "$w"; done
done
