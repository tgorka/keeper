#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# Run keeper's device tests (`gen/android/app/src/androidTest`) on one device or
# emulator: every case in a new process, since keeper's Rust half starts once a
# process and a cold start is only cold in a new one (docs/android.md § Device tests).
#
# Usage: test-android.sh <keeper apk> <tests apk> [case …]
#   ADB             the adb to use (default: adb)
#   ANDROID_SERIAL  the device, when several are attached (adb's own variable)
#   PICTURES        a directory for the screenshots the cases take
#   WALK_LINK       a pairing link (keeper://agents/pair?…) of a throwaway agents server
#                   with one drive and no page: runs `KeeperbookWalkTest` instead, on an
#                   emulator only, because it begins with keeper's data cleared
#   WALK_LINK_2     a second such link, for the walk's other device (`h4`)
#   SIZES           for the walk's `f3`: display densities and text sizes, "320:1.0,400:1.3"
#   UPDATE_FROM     with WALK_LINK: an earlier keeper APK. It is paired and written with
#                   first, then <keeper apk> goes over it, and all of it must be there
#
# It installs over a debug build signed with the same key and keeps its data; on an
# emulator two cases clear keeper's data first, and on any other device they are skipped.
set -euo pipefail

APP="${1:?the keeper apk}"
TESTS="${2:?the tests apk}"
shift 2
ADB="${ADB:-adb}"
CLASS=dev.tgorka.keeper.KeeperbookDeviceTest
RUNNER=dev.tgorka.keeper.test/androidx.test.runner.AndroidJUnitRunner

"$ADB" install -r -t "$APP"
"$ADB" install -r -t "$TESTS"

if [ -n "${WALK_LINK:-}" ]; then
  [ "$("$ADB" shell getprop ro.boot.qemu </dev/null | tr -d '\r')" = 1 ] ||
    { echo "the walk clears keeper's data, so it runs on an emulator only" >&2; exit 1; }
  CLASS=dev.tgorka.keeper.KeeperbookWalkTest
  # Cases that are named go on from what the walk before them left.
  [ $# -gt 0 ] || "$ADB" shell pm clear dev.tgorka.keeper </dev/null >/dev/null
  # The shell on the device reads the line again: the link goes in its quotes.
  RUNNER="-e walkLink '${WALK_LINK//\'/}' $RUNNER"
fi
# The word `h2k` writes, `h2l` and `h4` look for: another one where they run again on the same page.
[ -z "${WORD:-}" ] || RUNNER="-e word $WORD $RUNNER"
[ -z "${SIZES:-}" ] || RUNNER="-e sizes '${SIZES//\'/}' $RUNNER"

if [ -n "${UPDATE_FROM:-}" ] && [ -n "${WALK_LINK:-}" ]; then
  "$ADB" uninstall dev.tgorka.keeper </dev/null
  "$ADB" install -t "$UPDATE_FROM"
  for name in a2_aPairingLinkDuringTheSetupPairs b_theIconLeadsToTheShelfAndAPageIsWritten; do
    codes="$("$ADB" shell timeout 200 am instrument -w -r -e older yes -e class "$CLASS#$name" "$RUNNER" </dev/null |
      tr -d '\r' | tee /dev/stderr | sed -n 's/^INSTRUMENTATION_STATUS_CODE: //p' | tr '\n' ' ')"
    [ "$codes" = "1 0 " ] || { echo "FAIL  the earlier keeper: $name"; exit 1; }
    echo "ok    the earlier keeper: $name"
  done
  # An earlier keeper left it to the WebView to write its cookies, up to half a minute later.
  sleep 40
  "$ADB" install -r -t "$APP"
  set -- c_everythingIsThereAfterwards d_aFingerWithTheTextToolOpensABoxOnATapOnly \
    e_theKeyboardComesAndGoesAndTheInkLiesUnderThePen
fi

CASES=("$@")
if [ ${#CASES[@]} -eq 0 ]; then
  while read -r name; do CASES+=("$name"); done < <(
    "$ADB" shell am instrument -w -r -e log true -e class "$CLASS" "$RUNNER" </dev/null |
      tr -d '\r' | sed -n 's/^INSTRUMENTATION_STATUS: test=//p' | LC_ALL=C sort -u
  )
fi
[ ${#CASES[@]} -gt 0 ] || { echo "no cases found" >&2; exit 1; }

# keeper's process ends with its last window: rightly at once and by itself, never
# with an ordinary exit's destructors under Android's running threads. That is a
# race, so it runs four times.
last_window() {
  local round codes how
  "$ADB" shell rm -f /sdcard/Android/data/dev.tgorka.keeper/files/device-test/switch </dev/null
  "$ADB" logcat -b crash -c </dev/null
  for round in 1 2 3 4; do
    "$ADB" shell am force-stop dev.tgorka.keeper </dev/null
    codes="$("$ADB" shell timeout 40 am instrument -w -r -e class "$CLASS#$1" "$RUNNER" </dev/null |
      tr -d '\r' | sed -n 's/^INSTRUMENTATION_STATUS_CODE: //p' | tr '\n' ' ')"
    sleep 1
    how="$("$ADB" shell dumpsys activity exit-info dev.tgorka.keeper </dev/null | tr -d '\r' |
      sed -n 's/.*process=dev\.tgorka\.keeper \(reason=[0-9]*\) .*\(status=-*[0-9]*\).*/\1 \2/p' | head -n 1)"
    # 2 is "ended by a signal", 9 the signal: what `Process.killProcess` leaves.
    if [ "$codes" != "1 " ] || [ "$how" != "reason=2 status=9" ]; then
      echo "round $round: codes $codes, $how"
      return 1
    fi
  done
  if "$ADB" logcat -b crash -d </dev/null | grep -q "destroyed mutex"; then
    echo "a system library ran on after its end"
    return 1
  fi
}

# Clearing keeper's data takes the pictures with it, so they are fetched before that and at the end.
pictures() {
  [ -n "${PICTURES:-}" ] || return 0
  mkdir -p "$PICTURES"
  "$ADB" pull /sdcard/Android/data/dev.tgorka.keeper/files/device-test/. "$PICTURES" </dev/null || true
}

FAILED=0
SKIPPED=0
ROWS=""
for name in "${CASES[@]}"; do
  started=$SECONDS
  if [ "$name" = closingTheLastWindowEndsTheProcess ]; then
    if why="$(last_window "$name")"; then
      echo "ok    $name ($((SECONDS - started)) s)"
    else
      FAILED=$((FAILED + 1))
      echo "FAIL  $name ($((SECONDS - started)) s): $why"
    fi
    continue
  fi
  if [ "$name" = h4_anotherDeviceHasItAll ]; then
    # What it is to find comes from the server alone: a new device, paired as the walk paired the first.
    pictures
    "$ADB" shell pm clear dev.tgorka.keeper </dev/null >/dev/null
    "$ADB" shell timeout 100 am instrument -w -r -e older yes -e walkLink "'${WALK_LINK_2:-}'" \
      -e class "$CLASS#a2_aPairingLinkDuringTheSetupPairs" "${RUNNER##* }" </dev/null >/dev/null || true
  fi
  case "$name" in
    keeperShowsItsFirstPage | theWayFromTheFirstStart*)
      # These want a keeper nobody has used. Its data is cleared only on an emulator.
      if [ "$("$ADB" shell getprop ro.boot.qemu </dev/null | tr -d '\r')" != 1 ]; then
        echo "skip  $name: not on a device with somebody's keeper"
        SKIPPED=$((SKIPPED + 1))
        continue
      fi
      pictures
      "$ADB" shell pm clear dev.tgorka.keeper </dev/null >/dev/null
      ;;
  esac
  if [[ "$name" =~ ^f[3-8] ]] && [ -z "${ROWS:-}" ]; then
    # A throwaway server makes no map: the drive's own folders and pages are put on the device's.
    ADB="$ADB" python3 "$(dirname "$0")/android-map-rows.py"
    ROWS=there
  fi
  "$ADB" shell am force-stop dev.tgorka.keeper </dev/null
  if [ "$name" = g1_keeperStandsStillAfterALine ]; then
    # It never answers: its verdict is what `g2` finds.
    lines=""
    for one in 0:0.1 100:0.2 300:0.3 500:0.4; do
      "$ADB" shell am force-stop dev.tgorka.keeper </dev/null
      "$ADB" shell timeout 120 am instrument -w -r -e freezeAfter "${one%:*}" -e line "${one#*:}" \
        -e class "$CLASS#$name" "$RUNNER" </dev/null >/dev/null || true
      lines="$lines${lines:+,}${one#*:}"
    done
    RUNNER="-e lines $lines $RUNNER"
    echo "done  $name, four times ($((SECONDS - started)) s)"
    continue
  fi
  # Started with no server within reach: the ways to this computer are cut and laid again.
  ways=""
  if [[ "$name" =~ ^h(1|2[kl]?|5)_ ]]; then
    ways="$("$ADB" reverse --list </dev/null | tr -d '\r' | awk 'NF == 3 {print $2 "=" $3}')"
    "$ADB" reverse --remove-all </dev/null
  fi
  answer="$("$ADB" shell timeout "${WALK_LINK:+3}90" am instrument -w -r -e class "$CLASS#$name" "$RUNNER" </dev/null | tr -d '\r')"
  if [[ "$name" =~ ^(h2k|f8a)_ ]]; then
    for way in $ways; do "$ADB" reverse "${way%%=*}" "${way#*=}" </dev/null >/dev/null; done
    # It dies in the middle, so there is no answer: 1 is "it began", and any other word is a fault of its own.
    grep -q "STATUS_CODE: -2" <<<"$answer" && { FAILED=$((FAILED + 1)); echo "FAIL  $name"; grep "stack=" <<<"$answer"; } ||
      echo "done  $name ($((SECONDS - started)) s)"
    continue
  fi
  for way in $ways; do "$ADB" reverse "${way%%=*}" "${way#*=}" </dev/null >/dev/null; done
  # The case's own verdict: 1 when it began, 0 when it passed. The runner then
  # closes keeper's window, and keeper's process ends with its last window, often
  # before the runner's closing words. A case that dies has no verdict, and fails.
  codes="$(sed -n 's/^INSTRUMENTATION_STATUS_CODE: //p' <<<"$answer" | tr '\n' ' ')"
  if [ "$codes" = "1 0 " ]; then
    echo "ok    $name ($((SECONDS - started)) s)"
  else
    FAILED=$((FAILED + 1))
    echo "FAIL  $name ($((SECONDS - started)) s)"
    sed 's/^/      /' <<<"$answer" | head -n 25
  fi
done
pictures
echo "$((${#CASES[@]} - FAILED - SKIPPED)) of ${#CASES[@]} passed, $SKIPPED skipped"
[ "$FAILED" -eq 0 ]
