#!/usr/bin/env bash
# Shared-space journeys (testing/android-journeys.md S1, S2, S4, S11, S12, S12b) on the shared emulator: the phone is
# Carlos's, one host desktop is Ana's and the other Carlos's, and every journey gets a cleared app, a fresh fake cloud
# and fresh desktops.
#
#   flock "$HOME/.cache/bento-android-emulator.lock" feature/spaces/e2e/run_journeys.sh [s1_joinByInvitation …]
#
# Needs the debug app + androidTest APKs, the AVD, and bun plus the Rust engine (apps/engine target or PATH) for the
# host side. Starts the emulator headless, the host harness (spaces_host.ts) on free host ports (or
# BENTO_E2E_{RELAY,FAKE,DESKTOP,DESKTOP2}_PORT) mapped to the phone's fixed ones with `adb reverse`, turns shared
# spaces on through dev-options.json (debug builds only), runs the journeys, saves screenshots under $OUT, and stops
# what it started (also on failure or Ctrl-C). S4 and S12b take over ten minutes each: that is how long a phone needs
# to believe it was removed.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
android="$(cd "$here/../../.." && pwd)"
repo="$(cd "$android/../.." && pwd)"
# shellcheck source=../../../scripts/e2e_host.sh
source "$android/scripts/e2e_host.sh"
OUT="${OUT:-$android/build/spaces-journeys}"
AVD="${AVD:-bento_spike_api35}"
SDK="${ANDROID_HOME:-$HOME/Android/Sdk}"
adb="$SDK/platform-tools/adb"
mkdir -p "$OUT"
all="s1_joinByInvitation s2_newPhoneBringsSpace s11_sameEmojisOnBothSides s12_folderGoesToFamily"
all+=" s4_removedInBackground s12b_removedMemberPausesFolder"
journeys=("${@:-$all}")
read -r -a journeys <<< "${journeys[*]}"

app_apk="$android/app/build/outputs/apk/debug/app-debug.apk"
test_apk="$android/app/build/outputs/apk/androidTest/debug/app-debug-androidTest.apk"

# Phone-side ports: fixed (the androidTest HostDevice and dev options use them); host-side: free or given.
phone_relay=8788 phone_fake=8790 phone_desktop=8791 phone_desktop2=8792
host_relay="$(e2e_port "${BENTO_E2E_RELAY_PORT:-}")"
host_fake="$(e2e_port "${BENTO_E2E_FAKE_PORT:-}")"
host_desktop="$(e2e_port "${BENTO_E2E_DESKTOP_PORT:-}")"
host_desktop2="$(e2e_port "${BENTO_E2E_DESKTOP2_PORT:-}")"

cleanup() {
  e2e_stop_host
  [[ -n "${emu_pid:-}" ]] && { "$adb" emu kill >/dev/null 2>&1 || kill "$emu_pid" 2>/dev/null || true; }
}
trap cleanup EXIT
trap 'exit 130' INT TERM HUP

"$SDK/emulator/emulator" -avd "$AVD" -no-window -no-audio -no-snapshot-save -no-boot-anim -gpu "${BENTO_EMULATOR_GPU:-swiftshader_indirect}" -memory "${EMU_MEMORY:-2048}" >"$OUT/emulator.log" 2>&1 &
emu_pid=$!
# Fail fast when the emulator cannot start (never hold the shared lock on a dead `wait-for-device`).
until "$adb" get-state >/dev/null 2>&1; do sleep 2; kill -0 "$emu_pid" 2>/dev/null || { tail -5 "$OUT/emulator.log"; exit 1; }; done
until [[ "$("$adb" shell getprop sys.boot_completed 2>/dev/null | tr -d '\r')" == "1" ]]; do sleep 2; done
for scale in window_animation_scale transition_animation_scale animator_duration_scale; do "$adb" shell settings put global "$scale" 0; done
# S4 and S12b wait with nobody touching the screen.
"$adb" shell svc power stayon true || true
"$adb" install -r -t "$app_apk" >/dev/null
"$adb" install -r -t "$test_apk" >/dev/null
e2e_validated_network
seeded_media='/sdcard/DCIM/Camera "/sdcard/Pictures/Family photos"'

status=0
for j in "${journeys[@]}"; do
  rm -rf "$OUT/host-$j"
  cd "$repo"
  e2e_start_host "$OUT/host-$j/pgids" bun "$here/spaces_host.ts" --root "$OUT/host-$j" \
    --relay-port "$host_relay" --fake-port "$host_fake" \
    --desktop-port "$host_desktop" --desktop2-port "$host_desktop2" >"$OUT/host-$j.out" 2>&1
  cd "$android"
  until grep -q SPACES_HOST_READY "$OUT/host-$j.out"; do sleep 1; kill -0 "$e2e_host_pid" 2>/dev/null || { cat "$OUT/host-$j.out"; exit 1; }; done
  e2e_reverse "$phone_relay" "$host_relay"
  e2e_reverse "$phone_fake" "$host_fake"
  e2e_reverse "$phone_desktop" "$host_desktop"
  e2e_reverse "$phone_desktop2" "$host_desktop2"
  "$adb" shell pm clear dev.bento.app >/dev/null
  "$adb" shell "rm -rf $seeded_media" || true
  "$adb" shell svc wifi enable || true
  # The text size persists in the AVD: S11 changes it.
  "$adb" shell settings put system font_scale 1.0 || true
  "$adb" logcat -c || true
  "$adb" shell cmd locale set-app-locales dev.bento.app --locales "${APP_LOCALE:-es-ES}" >/dev/null 2>&1 || true
  options="{\"relay_url\":\"ws://127.0.0.1:$phone_relay\",\"fake_telegram_url\":\"http://127.0.0.1:$phone_fake\",\"manual_login\":\"true\",\"spaces\":\"true\"}"
  "$adb" shell "run-as dev.bento.app sh -c 'mkdir -p files && echo '\''$options'\'' > files/dev-options.json'"
  echo "== $j"
  if ! "$adb" shell am instrument -w -r -e class "dev.bento.app.SpacesJourneysTest#$j" dev.bento.app.test/androidx.test.runner.AndroidJUnitRunner | tee "$OUT/$j.txt" | grep -E "OK \(|FAILURES|Tests run|AssertionError|Exception" ; then status=1; fi
  grep -q "OK (1 test)" "$OUT/$j.txt" || status=1
  "$adb" logcat -d > "$OUT/$j.logcat" 2>/dev/null || true
  mkdir -p "$OUT/screens-${APP_LOCALE:-es-ES}"
  "$adb" pull /sdcard/Android/data/dev.bento.app/files/journeys/. "$OUT/screens-${APP_LOCALE:-es-ES}" >/dev/null 2>&1 || true
  e2e_stop_host
done
exit $status
