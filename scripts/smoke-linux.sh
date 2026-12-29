#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# Start a built Linux keeper on a virtual display, with a fresh home and its
# own session bus, and check it reaches its first window without a panic:
#
#   scripts/smoke-linux.sh <path/to/keeper> [seconds]
#
# Passes when the process is still running after `seconds` (default 30), its
# output and its log hold no panic, and the log says which Linux session it
# saw (`desktop: Linux session`, written once the main window exists).
# SMOKE_SHOT=<file.png> also saves a screenshot of the display (illustration
# only; needs ImageMagick's `import`). Needs Xvfb and dbus-run-session.
set -euo pipefail

BIN="${1:?usage: smoke-linux.sh <keeper binary> [seconds]}"
WAIT="${2:-30}"
command -v Xvfb >/dev/null || { echo "error: Xvfb is required" >&2; exit 1; }
command -v dbus-run-session >/dev/null || { echo "error: dbus-run-session is required" >&2; exit 1; }

WORK="$(mktemp -d)"
APP=""
XVFB=""
cleanup() {
  [ -n "$APP" ] && kill "$APP" 2>/dev/null || true
  [ -n "$XVFB" ] && kill "$XVFB" 2>/dev/null || true
  wait 2>/dev/null || true
  rm -rf "$WORK" 2>/dev/null || true
}
trap cleanup EXIT

# A number nobody has, from 90 up. Left to choose, Xvfb takes :0 from a Wayland
# desktop whose Xwayland has no abstract socket, and the desktop's X11 programs
# go to this screen. Another run may be quicker: then the next number.
DISPLAY_FILE="$WORK/display"
RAW_DISPLAY=""
NUMBER=89
for _ in 1 2 3 4 5; do
  NUMBER=$((NUMBER + 1))
  while [ -e "/tmp/.X$NUMBER-lock" ] || [ -e "/tmp/.X11-unix/X$NUMBER" ]; do
    NUMBER=$((NUMBER + 1))
  done
  : >"$DISPLAY_FILE"
  exec 3>"$DISPLAY_FILE"
  Xvfb ":$NUMBER" -displayfd 3 -screen 0 1280x720x24 -nolisten tcp >"$WORK/xvfb.log" 2>&1 &
  XVFB=$!
  exec 3>&-

  for _ in $(seq 1 50); do
    if [ -s "$DISPLAY_FILE" ]; then
      IFS= read -r RAW_DISPLAY <"$DISPLAY_FILE" || true
      RAW_DISPLAY="${RAW_DISPLAY//$'\r'/}"
      if [ -n "$RAW_DISPLAY" ]; then
        break 2
      fi
    fi
    if ! kill -0 "$XVFB" 2>/dev/null; then
      break
    fi
    sleep 0.1
  done
  kill "$XVFB" 2>/dev/null || true
  wait "$XVFB" 2>/dev/null || true
  XVFB=""
done
if [ -z "$RAW_DISPLAY" ]; then
  echo "error: Xvfb failed to report an allocated display via -displayfd" >&2
  cat "$WORK/xvfb.log" >&2 || true
  exit 1
fi
DISPLAY_NUM=":${RAW_DISPLAY#:}"

export HOME="$WORK/home" XDG_DATA_HOME="$WORK/home/.local/share" \
  XDG_CONFIG_HOME="$WORK/home/.config" XDG_CACHE_HOME="$WORK/home/.cache" \
  XDG_RUNTIME_DIR="$WORK/run" DISPLAY="$DISPLAY_NUM" GDK_BACKEND=x11 \
  WEBKIT_DISABLE_COMPOSITING_MODE=1 RUST_LOG="${RUST_LOG:-info}"
unset WAYLAND_DISPLAY
mkdir -p "$HOME" "$XDG_RUNTIME_DIR" && chmod 700 "$XDG_RUNTIME_DIR"

dbus-run-session -- "$BIN" >"$WORK/stdout.log" 2>&1 &
APP=$!
sleep "$WAIT"

alive=yes
kill -0 "$APP" 2>/dev/null || alive=no
if [ -n "${SMOKE_SHOT:-}" ] && command -v import >/dev/null; then
  import -display "$DISPLAY_NUM" -window root "$SMOKE_SHOT" || true
fi

LOGS=("$WORK/stdout.log")
while IFS= read -r -d '' file; do LOGS+=("$file"); done \
  < <(find "$XDG_DATA_HOME" -name '*.log' -print0 2>/dev/null)

echo "==> output and logs (tail)"
for log in "${LOGS[@]}"; do
  echo "--- $log"
  tail -n 40 "$log"
done

status=0
if [ "$alive" != yes ]; then
  echo "FAIL: keeper exited before ${WAIT}s" >&2
  status=1
fi
if grep -h -i -E 'panicked|thread .* panicked' "${LOGS[@]}" >/dev/null; then
  echo "FAIL: a panic was logged" >&2
  status=1
fi
if ! grep -h -q 'desktop: Linux session' "${LOGS[@]}"; then
  echo "FAIL: keeper never reached its window (no 'desktop: Linux session' line)" >&2
  status=1
fi
[ "$status" -eq 0 ] && echo "PASS: keeper ran ${WAIT}s on $DISPLAY_NUM with no panic"
exit "$status"
