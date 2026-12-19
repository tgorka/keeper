#!/usr/bin/env bash
# Spike D2.1, Linux evidence: keeperd-probe's daemon under a transient systemd
# user unit hands a shell child one end of a socket pair; the shell maps a
# window Hyprland lists; an impostor outside the unit tries to take the pair;
# a `keeper-spike-d21://` link goes launcher -> wire.sock -> pair event.
#
# Scratch only: a temp data dir, the probe-only scheme, a transient unit.
# Every registration is removed on exit (trap), and the script checks that
# nothing remains. Logs land in $KEEPER_SPIKE_OUT (default a temp dir).
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
UNIT=keeper-spike-d21
SCHEME=keeper-spike-d21
DESKTOP_ID="$SCHEME.desktop"
APPS="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
MIMEAPPS="${XDG_CONFIG_HOME:-$HOME/.config}/mimeapps.list"
SCRATCH="$(mktemp -d /tmp/keeper-spike-d21.XXXXXX)"
chmod 700 "$SCRATCH"
OUT="${KEEPER_SPIKE_OUT:-$SCRATCH/out}"
mkdir -p "$OUT"
DATA="$SCRATCH/data"
BENCH_DATA="$SCRATCH/bench"

say() { printf '== %s\n' "$*" | tee -a "$OUT/run.log"; }
# Every core assertion that fails is recorded here; the script exits 1 at the
# end when any did (review HIGH 2).
FAILED=()
fail() { FAILED+=("$*"); printf 'FAIL: %s\n' "$*" | tee -a "$OUT/run.log"; }
expect_journal() { # expect_journal <label> <extended regex> [count]
  local n
  n=$(grep -cE -- "$2" "$OUT/journal.log" || true)
  if ((n >= ${3:-1})); then
    printf 'ok: %s (%s)\n' "$1" "$n" | tee -a "$OUT/run.log"
  else
    fail "$1: expected ${3:-1}, found $n"
  fi
}
# Desktop Entry spec quoting of one Exec argument: quoted only when it holds a
# reserved character (the spec's rule). xdg-open's generic path checks the
# first word with `which`, so a needlessly quoted program is not found and
# xdg-open falls back to a browser: never quote a plain path.
desktop_quote() {
  if [[ "$1" =~ [[:space:]\"\'\\\>\<~\|\&\;\$\*\?\#\(\)\`] ]]; then
    local a=${1//\\/\\\\}
    a=${a//\"/\\\"}
    a=${a//\`/\\\`}
    a=${a//\$/\\\$}
    printf '"%s"' "$a"
  else
    printf '%s' "$1"
  fi
}
journal() { journalctl --user -u "$UNIT" --since "@$START" -o cat --no-pager 2>/dev/null || true; }
wait_for() { # wait_for <pattern> <seconds>
  local deadline=$((SECONDS + $2))
  while ((SECONDS < deadline)); do
    if journal | grep -q -- "$1"; then return 0; fi
    sleep 0.05
  done
  return 1
}

cleanup() {
  set +e
  systemctl --user stop "$UNIT" "$UNIT-impostor" 2>/dev/null
  systemctl --user reset-failed "$UNIT" "$UNIT-impostor" 2>/dev/null
  rm -f "$APPS/$DESKTOP_ID"
  if [[ -f "$MIMEAPPS" ]] && grep -q "$SCHEME" "$MIMEAPPS"; then
    sed -i "/x-scheme-handler\/$SCHEME=/d" "$MIMEAPPS"
  fi
  if [[ -f "$SCRATCH/mimeapps.list.before" ]]; then
    if cmp -s "$SCRATCH/mimeapps.list.before" "$MIMEAPPS"; then
      echo "== cleanup: mimeapps.list byte-identical to before the run" | tee -a "$OUT/run.log"
    else
      echo "== cleanup: mimeapps.list differs from before the run:" | tee -a "$OUT/run.log"
      diff "$SCRATCH/mimeapps.list.before" "$MIMEAPPS" | tee -a "$OUT/run.log"
    fi
  fi
  pkill -f "$HERE/target/release/keeperd-probe" 2>/dev/null
  {
    echo "== cleanup check"
    echo "units: $(systemctl --user list-units --all --no-legend "$UNIT*" | wc -l)"
    echo "probe processes: $(pgrep -fc "keeperd-probe (daemon|shell|bench|launch|impostor)" || true)"
    echo "desktop entry: $(ls "$APPS/$DESKTOP_ID" 2>/dev/null || echo absent)"
    echo "mime lines: $(grep -c "$SCHEME" "$MIMEAPPS" 2>/dev/null || true)"
  } | tee -a "$OUT/run.log"
  rm -rf "$DATA" "$BENCH_DATA" "$SCRATCH/mimeapps.list.before"
  # Keep only the logs: the whole scratch dir goes when they live elsewhere.
  if [[ "$OUT" != "$SCRATCH"/* ]]; then rm -rf "$SCRATCH"; fi
  echo "logs: $OUT"
}
trap cleanup EXIT

say "build"
cargo build --release --manifest-path "$HERE/Cargo.toml" 2>&1 | tail -1
BIN="$HERE/target/release/keeperd-probe"

say "environment"
{
  uname -srm
  hyprctl version -j 2>/dev/null | jq -r '"Hyprland " + .tag' || true
  echo "ptrace_scope=$(cat /proc/sys/kernel/yama/ptrace_scope)"
  echo "user manager environment:"
  systemctl --user show-environment | grep -E '^(WAYLAND_DISPLAY|DISPLAY|XDG_CURRENT_DESKTOP|HYPRLAND_INSTANCE_SIGNATURE)=' | sed 's/^/  /'
} | tee -a "$OUT/run.log"

say "register the probe scheme's handler"
cp -p "$MIMEAPPS" "$SCRATCH/mimeapps.list.before" 2>/dev/null || touch "$SCRATCH/mimeapps.list.before"
mkdir -p "$APPS"
cat >"$APPS/$DESKTOP_ID" <<EOF
[Desktop Entry]
Type=Application
Name=keeper spike D2.1 launcher
Exec=$(desktop_quote "$BIN") launch --data-dir $(desktop_quote "$DATA") %u
NoDisplay=true
Terminal=false
MimeType=x-scheme-handler/$SCHEME;
EOF
xdg-mime default "$DESKTOP_ID" "x-scheme-handler/$SCHEME"
echo "handler: $(xdg-mime query default "x-scheme-handler/$SCHEME")" | tee -a "$OUT/run.log"

say "start the daemon under a transient systemd user unit"
START=$(date +%s)
T0=$(date +%s%N)
systemd-run --user --unit="$UNIT" --collect --quiet \
  --description="keeper spike D2.1 probe daemon" \
  "$BIN" daemon --data-dir "$DATA" --child shell --child-arg --window-cmd --child-arg "$(readlink -f "$(command -v zenity)")"
wait_for "shell.ready" 20 || { say "the shell never became ready"; journal; exit 1; }
T1=$(date +%s%N)
echo "unit start -> shell.ready: $(((T1 - T0) / 1000000)) ms" | tee -a "$OUT/run.log"

MAIN=$(systemctl --user show -p MainPID --value "$UNIT")
SHELL_PID=$(pgrep -P "$MAIN" -f "keeperd-probe shell" | head -1)
WINDOW_PID=$(pgrep -P "$SHELL_PID" | head -1 || true)
{
  echo "daemon pid=$MAIN shell pid=$SHELL_PID window pid=${WINDOW_PID:-none}"
  echo "shell cgroup: $(cut -d: -f3 "/proc/$SHELL_PID/cgroup")"
  [[ -n "${WINDOW_PID:-}" ]] && echo "window cgroup: $(cut -d: -f3 "/proc/$WINDOW_PID/cgroup")"
} | tee -a "$OUT/run.log"

say "Hyprland: the shell's window"
listed=""
for _ in $(seq 1 50); do
  listed=$(hyprctl clients -j | jq -c --argjson pid "${WINDOW_PID:-0}" \
    '.[] | select(.pid == $pid) | {pid, class, title, mapped, hidden, workspace: .workspace.name}')
  [[ -n "$listed" ]] && break
  sleep 0.1
done
echo "hyprctl clients: ${listed:-NOT LISTED}" | tee -a "$OUT/run.log"
if [[ -z "$listed" ]] || ! jq -e '.mapped == true' <<<"$listed" >/dev/null; then
  fail "Hyprland lists no mapped window for the shell's child"
fi
echo "hyprctl activewindow: $(hyprctl activewindow -j | jq -c '{pid, class, title}')" | tee -a "$OUT/run.log"

# The impostor and the second link start from the user manager and from the
# compositor, in the host's namespaces: an agent's sandboxed shell (a user
# namespace mapping one uid) cannot even read another process's /proc/<pid>/fd,
# which would make every refusal below the sandbox's and not the kernel's rule.
echo "caller's uid_map: $(tr -s ' ' <"/proc/self/uid_map")" | tee -a "$OUT/run.log"

say "impostor: same uid, a sibling unit of the user manager, not a descendant of the daemon"
set +e
systemd-run --user --unit="$UNIT-impostor" --collect --quiet --wait --pipe \
  "$BIN" impostor --pid "$SHELL_PID" --data-dir "$DATA" 2>&1 | tee -a "$OUT/impostor.log"
IMPOSTOR=${PIPESTATUS[0]}
set -e
echo "impostor exit=$IMPOSTOR (0 = every attempt refused, 1 = taken, 3 = inconclusive)" | tee -a "$OUT/run.log"
((IMPOSTOR == 0)) || fail "impostor exit $IMPOSTOR"

link() { # link <how> <url> <command…>
  local how=$1 url=$2
  shift 2
  local l0 l1
  l0=$(date +%s%N)
  "$@" >>"$OUT/launch.log" 2>&1 || true
  if wait_for "link delivered to the shell.*$url" 10; then
    l1=$(date +%s%N)
    echo "$how -> link on the shell's pair: $(((l1 - l0) / 1000000)) ms ($url)" | tee -a "$OUT/run.log"
  else
    fail "$how: link NOT delivered ($url)"
  fi
}

say "deep links: launcher -> wire.sock (probe.link) -> event on the shell's pair"
link "xdg-open (from this script)" "$SCHEME://x/from-xdg-open" xdg-open "$SCHEME://x/from-xdg-open"
link "hyprctl dispatch hl.dsp.exec_cmd xdg-open (from the compositor)" "$SCHEME://x/from-hyprland" \
  hyprctl dispatch "hl.dsp.exec_cmd(\"xdg-open $SCHEME://x/from-hyprland\")"
cat "$OUT/launch.log" | tee -a "$OUT/run.log"

say "stop the unit"
systemctl --user stop "$UNIT"
sleep 0.5
journal >"$OUT/journal.log"
grep -E "daemon.ready|started the shell|adopted|over the pair|over wire.sock|handler counts|child of the shell|window child|shell.ready|probe.link ran|link delivered|daemon.summary" \
  "$OUT/journal.log" | tee -a "$OUT/run.log"

say "assertions over the daemon's journal"
expect_journal "the daemon started the shell, its own copy of the end close-on-exec (read)" \
  'daemon started the shell with one end of a socket pair .*fd=[0-9]+ parent_cloexec=Some\(true\)'
expect_journal "shell adopted its end, close-on-exec again, variable unset" \
  'shell adopted its end of the pair .*fd=[0-9]+ cloexec=true env_unset=true'
expect_journal "probe.decide over the pair as Local" 'shell call over the pair .*operation="probe.decide".*"caller": String\("local"\).*local=true'
expect_journal "probe.secret over the pair as Local" 'shell call over the pair .*operation="probe.secret".*"caller": String\("local"\).*local=true'
expect_journal "decide/secret over wire.sock answer NOT_FOUND on Cli and Mcp" \
  'shell call over wire.sock .*operation="probe.(decide|secret)" answer=Err\("NOT_FOUND' 4
expect_journal "no wire.sock decide/secret ran a handler" 'handler counts .*"decide": Number\(1\).*"secret": Number\(1\)'
expect_journal "a child of the shell sees neither the fd nor the variable" 'child_sees=fd[0-9]+=closed KEEPER_SHELL_FD=unset'
expect_journal "launcher path: links reached the daemon over wire.sock" 'probe.link ran: handing the link to the shell caller=wire:cli' 2

say "spawn-check: a shell path that cannot be executed makes spawn fail (fd 0 and fd 3 free)"
if "$BIN" spawn-check 2>&1 | tee -a "$OUT/run.log" | grep -q 'spawn-check.summary .*preserved_answers_err=true'; then
  echo "ok: preserved_fds spawn of a missing shell answers Err" | tee -a "$OUT/run.log"
else
  fail "spawn-check: preserved_fds spawn of a missing shell did not answer Err"
fi

say "bench: 1000 probe.ping round trips over the pair and over wire.sock"
"$BIN" daemon --data-dir "$BENCH_DATA" --child bench --exit-with-child 2>&1 |
  grep -E "bench:" | tee -a "$OUT/run.log" || fail "bench printed no result"

if ((${#FAILED[@]})); then
  say "FAILED: ${#FAILED[@]} assertion(s)"
  printf '  - %s\n' "${FAILED[@]}" | tee -a "$OUT/run.log"
  exit 1
fi
say "PASS: every assertion held"
