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
#
# It installs over a debug build signed with the same key and keeps its data.
set -euo pipefail

APP="${1:?the keeper apk}"
TESTS="${2:?the tests apk}"
shift 2
ADB="${ADB:-adb}"
CLASS=dev.tgorka.keeper.KeeperbookDeviceTest
RUNNER=dev.tgorka.keeper.test/androidx.test.runner.AndroidJUnitRunner

"$ADB" install -r -t "$APP"
"$ADB" install -r -t "$TESTS"

CASES=("$@")
if [ ${#CASES[@]} -eq 0 ]; then
  while read -r name; do CASES+=("$name"); done < <(
    "$ADB" shell am instrument -w -r -e log true -e class "$CLASS" "$RUNNER" </dev/null |
      tr -d '\r' | sed -n 's/^INSTRUMENTATION_STATUS: test=//p' | sort -u
  )
fi
[ ${#CASES[@]} -gt 0 ] || { echo "no cases found" >&2; exit 1; }

# How Android says keeper's process ended last, as `reason=… status=…`.
ended() {
  "$ADB" shell dumpsys activity exit-info dev.tgorka.keeper </dev/null | tr -d '\r' |
    sed -n 's/.*\(reason=[0-9]* ([^)]*)\).*\(status=-*[0-9]*\).*/\1 \2/p' | head -n 1
}

FAILED=0
for name in "${CASES[@]}"; do
  "$ADB" shell am force-stop dev.tgorka.keeper </dev/null
  started=$SECONDS
  answer="$("$ADB" shell timeout 90 am instrument -w -r -e class "$CLASS#$name" "$RUNNER" </dev/null | tr -d '\r')"
  # The case's own verdict: 1 when it began, 0 when it passed. The runner then
  # closes keeper's window, and keeper's process ends with its last window, often
  # before the runner's closing words. A case that dies has no verdict, and fails.
  codes="$(sed -n 's/^INSTRUMENTATION_STATUS_CODE: //p' <<<"$answer" | tr '\n' ' ')"
  if [ "$name" = closingTheLastWindowEndsTheProcess ]; then
    # This one ends with the process: rightly by itself, never by a crash.
    sleep 1
    how="$(ended)"
    if [ "$codes" = "1 " ] && [ "$how" = "reason=1 (EXIT_SELF) status=0" ]; then
      echo "ok    $name ($((SECONDS - started)) s)"
    else
      FAILED=$((FAILED + 1))
      echo "FAIL  $name: codes $codes, $how"
    fi
  elif [ "$codes" = "1 0 " ]; then
    echo "ok    $name ($((SECONDS - started)) s)"
  else
    FAILED=$((FAILED + 1))
    echo "FAIL  $name ($((SECONDS - started)) s)"
    sed 's/^/      /' <<<"$answer" | head -n 25
  fi
done
if [ -n "${PICTURES:-}" ]; then
  mkdir -p "$PICTURES"
  "$ADB" pull /sdcard/Android/data/dev.tgorka.keeper/files/device-test/. "$PICTURES" </dev/null || true
fi
echo "$((${#CASES[@]} - FAILED)) of ${#CASES[@]} passed"
[ "$FAILED" -eq 0 ]
