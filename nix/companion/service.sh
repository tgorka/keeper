#!/bin/sh
# keeper-companion.service asks this before its server starts (`start`) and
# after it ended (`stopped`): may it use the home $T3CODE_HOME?
#
# T3 Code's database only moves forward. T3 Code itself refuses a home that a
# newer version wrote, but it would bring an older one's up to date, and the
# T3 Code it belongs to could not open it any more. So this service runs only
# where T3 Code has no service of its own, and only on a home it made, or that
# the person handed over (docs/companion.md). It remembers that home in its own
# state directory and writes nothing into T3 Code's.
PATH=$PATH:/run/current-system/sw/bin:/usr/bin:/bin
own=$STATE_DIRECTORY/home

# The unit discards its output, so what a person should read goes to the journal.
# The journal looks up whose line it is while the writer still runs: one that
# ended at once is missing from `journalctl --user -u keeper-companion`.
say() {
  { echo "$1" && sleep 1; } | systemd-cat -t keeper-companion -p warning
}

case $1 in
start)
  # systemd's own answer, over every folder it takes user units from.
  case $(systemctl --user show -p LoadState --value t3code.service) in
  not-found | masked) ;;
  *)
    say "T3 Code has its own service here, t3code.service, so this one does not start. keeper connects to that one."
    exit 1
    ;;
  esac
  if [ "$(cat "$own" 2>/dev/null)" != "$T3CODE_HOME" ]; then
    for database in statev2.sqlite state.sqlite; do
      if [ -e "$T3CODE_HOME/userdata/$database" ]; then
        say "$T3CODE_HOME belongs to another T3 Code, so this one does not start on it. docs/companion.md says how to hand it over."
        exit 1
      fi
    done
    # A new home is for its owner alone, the agents' worktrees in it too.
    [ -e "$T3CODE_HOME" ] || (umask 077 && mkdir -p "$T3CODE_HOME") || exit 1
    echo "$T3CODE_HOME" >"$own" || exit 1
  fi
  ;;
stopped)
  # 78: another server holds this home, so it is no longer this service's.
  if [ "$EXIT_STATUS" = 78 ]; then
    rm -f "$own"
    say "Another T3 Code server owns $T3CODE_HOME, so this one stopped and stays stopped. keeper connects to the one that runs."
  fi
  ;;
esac
