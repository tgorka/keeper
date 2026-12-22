#!/usr/bin/env bash
# Run by scripts/companion-window-live.sh inside its sandbox: a virtual display
# with a window manager, then the tests.
set -euo pipefail
export HOME=/home/user USER=user LANG=C.UTF-8 XDG_RUNTIME_DIR=/run/user/1000
export NO_AT_BRIDGE=1 GDK_BACKEND=x11 DISPLAY=:7
if [ -f "$HOME/env" ]; then
  while IFS= read -r variable; do export "${variable?}"; done <"$HOME/env"
fi
Xvfb "$DISPLAY" -screen 0 1400x900x24 -nolisten tcp >/dev/null 2>&1 &
for _ in $(seq 100); do
  [ -S /tmp/.X11-unix/X7 ] && break
  sleep 0.1
done
openbox >/dev/null 2>&1 &
# No GPU in here; and the page answers the test's questions on the loopback.
export WEBKIT_DISABLE_COMPOSITING_MODE=1 WEBKIT_INSPECTOR_HTTP_SERVER=127.0.0.1:9229
export KEEPER_COMPANION_LIVE="$HOME" KEEPER_COMPANION_LIVE_SERVER="$1"
# Each in a process of its own: a test's core is the process's one core.
for test in the_window_on_a_page_that_tries_everything a_click_opens_one_address_and_soon \
  a_long_address_does_not_deafen_keeper the_window_cannot_be_looked_into \
  a_file_is_saved_where_the_person_says the_window_on_a_real_server; do
  if [ -z "${2:-}" ] || [ "$2" = "$test" ]; then
    "$HOME/bin/tests" --ignored --nocapture --exact "companion_window::live_tests::$test"
  fi
done
