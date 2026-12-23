#!/usr/bin/env bash
# Run by scripts/atlas-card-e2e.sh inside its sandbox: a virtual display with a
# window manager, then the journey.
set -euo pipefail
export NO_AT_BRIDGE=1 GDK_BACKEND=x11 DISPLAY=:7 WEBKIT_DISABLE_COMPOSITING_MODE=1
if [ -f "$HOME/env" ]; then
  while IFS= read -r variable; do export "${variable?}"; done <"$HOME/env"
fi
mkdir -p /tmp/.X11-unix
# At 96 dots an inch a web view's pixels are the display's, so a click lands.
Xvfb "$DISPLAY" -screen 0 1400x900x24 -dpi 96 -nolisten tcp >/dev/null 2>&1 &
for _ in $(seq 100); do
  [ -S /tmp/.X11-unix/X7 ] && break
  sleep 0.1
done
openbox >/dev/null 2>&1 &
exec node "$HOME/bin/drive.mjs" "$@"
