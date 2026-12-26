#!/usr/bin/env bash
#
# T3 Code's client inside keeper's own window (AA/AD-1 to AA/AD-8), live, on
# Linux: keeper's own program under a virtual X display, a real T3 Code 0.1.17
# server of the test's, real pointer and key events.
#
#   scripts/companion-inside-live.sh --keeper <keeper> --server <t3>
#       --seed <seed_drive>
#       [--shots <dir>] [--only <scenario>[,<scenario>…]] [--jobs <n>]
#       [--soak <minutes>]
#
# <keeper> is a debug build with the frontend in it, whose pages answer the
# test's questions (WebKitGTK's inspector):
#
#   bunx vite build
#   cargo build -p keeper --bin keeper --features tauri/custom-protocol
#
# The scenarios of `companion-live/inside.py` try the shell alone, over a page
# of one colour that covers keeper's. Those of `companion-live/joint.py` try the
# whole keeper: its own menu, map, list and slot, pressed as a person presses
# them; those of `companion-live/stone.py` try it on the map's stone;
# those of `companion-live/linked.py` open the conversations of a second server,
# linked to the first. Their map needs a drive, which <seed_drive> writes without a server:
#
#   cargo build -p keeper-replica --example seed_drive
#
# Each scenario has a keeper, a server, a display and a home of its own and
# needs none of the others, so --jobs of them run at once. --soak runs no
# scenario: it records what the view costs, shown and hidden, while a
# conversation goes on, into <shots>/soak.tsv.
#
# It runs without a sandbox, where bubblewrap has none to give. So nothing of
# the person's is named to it: the environment is emptied, HOME and T3's base
# directory are in a folder of the test's own that goes afterwards, every port
# is one nobody listens on, and never 3773. Its server knows one agent,
# `companion-live/agent.mjs`, which contacts nobody. What the server prints is
# thrown away: it holds pairing codes.
#
# Needs: Xvfb, openbox, xdotool, xclip, ImageMagick, node, python3 with
# PyGObject and GTK 3 (what a file is dragged from), dbus-daemon.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
for tool in Xvfb openbox xdotool xclip import convert node python3 dbus-daemon; do
  command -v "$tool" >/dev/null || { echo "$tool is not installed" >&2; exit 2; }
done
exec python3 "$here/companion-live/inside.py" "$@"
