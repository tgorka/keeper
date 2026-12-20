#!/bin/bash
# Spike D2.1: the macOS fallback (a designated requirement on the peer's code,
# checked through its audit token) evaluated on hesperia. Throwaway.
# Run from ~/keeper-spike-d21/drcheck. Signs scratch copies with the Mac's
# Apple Development identity; nothing is installed or registered.
set -euo pipefail
cd "$(dirname "$0")"
OUT=build
rm -rf "$OUT"; mkdir -p "$OUT"
swiftc -O -lbsm -o "$OUT/drcheck" DrCheck.swift
cat > "$OUT/inject.c" <<'EOF'
#include <stdio.h>
__attribute__((constructor)) static void injected(void) { fprintf(stderr, "INJECTED dylib ran\n"); }
EOF
clang -dynamiclib -o "$OUT/inject.dylib" "$OUT/inject.c"
codesign -s - -f "$OUT/inject.dylib" 2>/dev/null

IDENTITY=$(security find-identity -v -p codesigning | awk -F'"' '/Apple Development/ {print $2; exit}')
[[ -n "$IDENTITY" ]] || { echo "no Apple Development signing identity on this Mac" >&2; exit 2; }
TEAM=$(security find-certificate -c "$IDENTITY" -p | openssl x509 -noout -subject | sed -nE 's/.*OU ?= ?([A-Z0-9]{10}).*/\1/p')
[[ "$TEAM" =~ ^[A-Z0-9]{10}$ ]] || { echo "could not read the identity's team id" >&2; exit 2; }
ID=dev.tgorka.keeper-spike-d21
REQ="identifier \"$ID\" and anchor apple generic and certificate leaf[subject.OU] = \"$TEAM\""

# A copy that cannot be signed is removed and its client reported as not run:
# never run the unsigned compiler copy in its place (review MED 5).
UNSIGNED=()
sign() { # name identity identifier options...
  local name=$1 who=$2 ident=$3 out; shift 3
  cp "$OUT/drcheck" "$OUT/$name"
  if ! out=$(codesign -f -s "$who" -i "$ident" "$@" "$OUT/$name" 2>&1); then
    echo "sign $name: FAILED: $(grep -v 'replacing existing signature' <<<"$out" | tr '\n' ' ')"
    rm -f "$OUT/$name"
    UNSIGNED+=("$name")
  fi
}
sign shell-team-runtime "$IDENTITY" "$ID" --options runtime
sign cli-same-team "$IDENTITY" dev.tgorka.keeper-cli-spike-d21 --options runtime
sign adhoc-copy - "$ID" --options runtime
sign team-no-runtime "$IDENTITY" "$ID"
cp "$OUT/drcheck" "$OUT/unsigned"; codesign --remove-signature "$OUT/unsigned"
# An exemption entitlement on an otherwise runtime-signed copy: the verdict must name it.
cat >"$OUT/get-task-allow.plist" <<'EOF2'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>com.apple.security.get-task-allow</key><true/></dict></plist>
EOF2
sign adhoc-get-task-allow - "$ID" --options runtime --entitlements "$OUT/get-task-allow.plist"

SOCK=$OUT/dr.sock
"$OUT/drcheck" server "$SOCK" "$REQ" > "$OUT/server.log" 2>&1 &
SERVER=$!
trap 'kill $SERVER 2>/dev/null || true' EXIT
sleep 1
# Each client is allowed to fail (the kernel kills the unsigned one): its exit
# status is printed, and the run goes on.
client() { # label [env…] binary
  local label=$1 bin=${*: -1}
  shift
  printf '%-20s ' "$label"
  if [[ ! -x "$bin" ]]; then echo "NOT RUN: $(basename "$bin") could not be signed"; return; fi
  { env "$@" client "$SOCK" 2>&1 || echo "[exit $?]"; } 2>&1 | tr '\n' ' '
  echo
}
for c in shell-team-runtime cli-same-team adhoc-copy adhoc-get-task-allow team-no-runtime unsigned; do
  client "$c" "$OUT/$c"
done
client inject-runtime DYLD_INSERT_LIBRARIES="$PWD/$OUT/inject.dylib" "$OUT/shell-team-runtime"
client inject-no-runtime DYLD_INSERT_LIBRARIES="$PWD/$OUT/inject.dylib" "$OUT/team-no-runtime"
echo "--- server"
cat "$OUT/server.log"

# Read-only: the installed keeper's signatures, by static codesign inspection.
# Nothing here launches it. The team is printed as <team>.
echo "--- installed keeper (static)"
static_check() {
  set +e
  local app=/Applications/keeper.app
  if [[ ! -d "$app" ]]; then
    echo "$app: absent"
    return
  fi
  # One team, pinned from the app bundle, for every binary in it (review MED 5).
  local pinned
  pinned=$(codesign -dv "$app" 2>&1 | sed -n 's/^TeamIdentifier=//p')
  if [[ ! "$pinned" =~ ^[A-Z0-9]{10}$ ]]; then
    echo "$app: no team identifier"
    return
  fi
  local path info ident team flags req sat ents key val exempt
  for path in "$app" "$app"/Contents/MacOS/*; do
    info=$(codesign -dv --verbose=2 "$path" 2>&1)
    ident=$(sed -n 's/^Identifier=//p' <<<"$info")
    team=$(sed -n 's/^TeamIdentifier=//p' <<<"$info")
    flags=$(sed -n 's/^CodeDirectory .*flags=\([^ ]*\).*/\1/p' <<<"$info")
    req="identifier \"dev.tgorka.keeper\" and anchor apple generic and certificate leaf[subject.OU] = \"$pinned\""
    if codesign -v -R="$req" "$path" >/dev/null 2>&1; then
      sat=yes
    else
      sat=no
    fi
    ents=$(mktemp)
    codesign -d --entitlements - --xml "$path" >"$ents" 2>/dev/null
    exempt=""
    for key in com.apple.security.cs.disable-library-validation \
      com.apple.security.cs.allow-dyld-environment-variables com.apple.security.get-task-allow; do
      val=$(/usr/libexec/PlistBuddy -c "Print :$key" "$ents" 2>/dev/null)
      [[ "$val" == true ]] && exempt="$exempt $key"
    done
    rm -f "$ents"
    if [[ "$team" == "$pinned" ]]; then team="<team>"; elif [[ -n "$team" ]]; then team="other"; fi
    echo "${path#"$app"/}: identifier=${ident:-?} team=${team:-none} flags=${flags:-?}" \
      "satisfies identifier \"dev.tgorka.keeper\" and anchor apple generic and certificate leaf[subject.OU] = \"<team>\": $sat" \
      "exemptions=${exempt:- none}"
  done
}
static_check

if ((${#UNSIGNED[@]})); then
  echo "--- INCOMPLETE: not signed (${UNSIGNED[*]}); unlock the login keychain and run again"
  exit 4
fi
