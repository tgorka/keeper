#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# Build keeper's debug APK for Android and sign it with one kept debug key, so
# that each build installs over the last one (docs/android.md § Debug build).
# Never a release: `scripts/install-android.sh` builds and signs that one.
#
# Reads the environment from the file KEEPER_ANDROID_ENV names, when it is set
# or when ~/android/env.sh is there; otherwise from the shell. It must give:
#
#   JAVA_HOME, ANDROID_HOME, NDK_HOME
#   KEEPER_ANDROID_DEBUG_KEYSTORE   a keystore outside this repository with
#                                   Android's usual debug alias and password
#                                   (androiddebugkey / android); made when absent
#
# Usage: build-android-debug.sh [aarch64|x86_64|both] [--tests] [--out <directory>]
#   --tests also builds the device tests' APK (scripts/test-android.sh runs it),
#   --tests-only nothing else
#   aarch64 (the default) is a tablet or a phone, x86_64 an emulator on a PC.
set -euo pipefail

say() { printf '\033[1m==>\033[0m %s\n' "$*"; }
fail() { printf '\033[31mFAIL:\033[0m %s\n' "$*" >&2; exit 1; }

TARGETS=(aarch64)
OUT=""
TESTS=0
while [ $# -gt 0 ]; do
  case "$1" in
    aarch64 | x86_64) TARGETS=("$1") ;;
    both) TARGETS=(aarch64 x86_64) ;;
    --tests) TESTS=1 ;;
    --tests-only) TESTS=1; TARGETS=() ;;
    --out) shift; OUT="${1:?--out needs a directory}" ;;
    *) fail "unknown option: $1" ;;
  esac
  shift
done

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
GEN="$REPO_ROOT/src-tauri/crates/keeper/gen/android"

ENV_FILE="${KEEPER_ANDROID_ENV:-$HOME/android/env.sh}"
if [ -r "$ENV_FILE" ]; then
  # shellcheck source=/dev/null
  . "$ENV_FILE"
fi
: "${JAVA_HOME:?set JAVA_HOME to a JDK 17}"
: "${ANDROID_HOME:?set ANDROID_HOME to the Android SDK}"
: "${NDK_HOME:?set NDK_HOME to the Android NDK}"
: "${KEEPER_ANDROID_DEBUG_KEYSTORE:?set KEEPER_ANDROID_DEBUG_KEYSTORE to a keystore outside the repository}"
case "$(realpath -m "$KEEPER_ANDROID_DEBUG_KEYSTORE")" in
  "$REPO_ROOT"/*) fail "the debug keystore must lie outside the repository" ;;
esac

BUILD_TOOLS="$(ls -d "$ANDROID_HOME"/build-tools/*/ 2>/dev/null | sort -V | tail -n 1)"
[ -n "$BUILD_TOOLS" ] || fail "no build-tools under $ANDROID_HOME/build-tools"

if [ ! -f "$KEEPER_ANDROID_DEBUG_KEYSTORE" ]; then
  say "making a debug key at $KEEPER_ANDROID_DEBUG_KEYSTORE"
  "$JAVA_HOME/bin/keytool" -genkeypair -keystore "$KEEPER_ANDROID_DEBUG_KEYSTORE" \
    -storepass android -keypass android -alias androiddebugkey \
    -keyalg RSA -keysize 2048 -validity 10950 -dname "CN=Android Debug,O=Android,C=US"
fi

# Line tables of the whole app would make the library more than a gigabyte.
export CARGO_PROFILE_DEV_DEBUG="${CARGO_PROFILE_DEV_DEBUG:-0}"
# No Gradle daemon stays behind to hold memory on a shared machine.
export GRADLE_OPTS="${GRADLE_OPTS:-} -Dorg.gradle.daemon=false"

# Align and sign $1 as $2.
finish() {
  mkdir -p "$(dirname "$2")"
  "${BUILD_TOOLS}zipalign" -P 16 -f 4 "$1" "$2.aligned"
  "${BUILD_TOOLS}apksigner" sign --ks "$KEEPER_ANDROID_DEBUG_KEYSTORE" \
    --ks-pass pass:android --ks-key-alias androiddebugkey --out "$2" "$2.aligned"
  "${BUILD_TOOLS}apksigner" verify "$2" || fail "apksigner could not verify $2"
  rm -f "$2.aligned" "$2.idsig"
  say "$2 ($(du -h "$2" | cut -f1)) after $SECONDS s"
}

# Not in `outputs/`: every target's build starts by emptying it.
DEST="${OUT:-$GEN/app/build/keeper-debug}"

cd "$REPO_ROOT"
for TARGET in ${TARGETS[@]+"${TARGETS[@]}"}; do
  say "building the debug APK ($TARGET)"
  rm -rf "$GEN/app/build/outputs/apk"
  bun run tauri android build --debug --apk --target "$TARGET" --ci
  BUILT="$(find "$GEN/app/build/outputs/apk" -name '*-debug.apk' | head -n 1)"
  [ -n "$BUILT" ] || fail "the build left no *-debug.apk under $GEN/app/build/outputs/apk"
  finish "$BUILT" "$DEST/keeper-debug-$TARGET.apk"
done

if [ "$TESTS" = 1 ]; then
  say "building the device tests"
  # The Rust tasks run only under the Tauri CLI, and the tests' APK holds no library.
  (cd "$GEN" && ./gradlew :app:assembleUniversalDebugAndroidTest \
    -x rustBuildArm64Debug -x rustBuildArmDebug -x rustBuildX86Debug -x rustBuildX86_64Debug)
  BUILT="$(find "$GEN/app/build/outputs/apk/androidTest" -name '*-androidTest.apk' | head -n 1)"
  [ -n "$BUILT" ] || fail "the build left no *-androidTest.apk"
  finish "$BUILT" "$DEST/keeper-debug-tests.apk"
fi
