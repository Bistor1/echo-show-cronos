#!/bin/bash
# Re-open the desk pad whenever the Echo Show is plugged in and booted.
# wait-for-device returns before boot finishes, and adb reverse dies if adbd
# restarts. Cheap checks every 12s. Focus is checked about once a minute,
# and never while the screen is off or the keyguard is up.
# adb being down is the normal wait. Those failures are reported and the loop
# continues. A missing serial or a missing adb exits.
set -euo pipefail
export PATH="${PATH:-}${PATH:+:}${HOME:+$HOME/.local/bin:}/usr/bin:/bin"
if ! ROOT=$(cd "$(dirname "$0")" && pwd); then
  echo "echo pad: cannot find script directory" >&2
  exit 1
fi
ENV_FILE=$ROOT/device.env
SERIAL=${ECHO_SHOW_SERIAL:-}
if [ -z "$SERIAL" ] && [ -f "$ENV_FILE" ]; then
  while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
      SERIAL=*) SERIAL=${line#SERIAL=}; break ;;
    esac
  done < "$ENV_FILE"
  SERIAL=${SERIAL//[[:space:]]/}
  SERIAL=${SERIAL//\"/}
  SERIAL=${SERIAL//\'/}
fi
if [ -z "$SERIAL" ]; then
  echo "echo pad: set SERIAL in $ENV_FILE" >&2
  exit 1
fi
if ! command -v adb >/dev/null; then
  echo "echo pad: adb not found" >&2
  exit 1
fi
URL=http://127.0.0.1:8765/
ADB=(adb -s "$SERIAL")
POLICY_SET=0
LAST_LAUNCH=0
FOCUS_TICK=0
FOCUS_MISS=0

booted() {
  local state boot
  state=$("${ADB[@]}" get-state 2>/dev/null || true)
  boot=$("${ADB[@]}" shell getprop sys.boot_completed 2>/dev/null || true)
  boot=${boot//$'\r'/}
  [ "$state" = "device" ] && [ "$boot" = "1" ]
}

wait_boot() {
  local i
  for i in $(seq 1 90); do
    if booted; then
      return 0
    fi
    if ! "${ADB[@]}" get-state >/dev/null 2>&1; then
      return 1
    fi
    sleep 2
  done
  echo "echo pad: $SERIAL did not finish booting" >&2
  return 1
}

reverse_up() {
  local list
  list=$("${ADB[@]}" reverse --list 2>/dev/null || true)
  list=${list//$'\r'/}
  case "$list" in
    *'tcp:8765 tcp:8765'*) return 0 ;;
  esac
  return 1
}

display_awake() {
  local dump state
  dump=$("${ADB[@]}" shell dumpsys power 2>/dev/null || true)
  dump=${dump//$'\r'/}
  state=
  if [[ "$dump" =~ mWakefulness=([A-Za-z]*) ]]; then
    state=${BASH_REMATCH[1]}
  fi
  [ "$state" = "Awake" ]
}

repair_reverse() {
  if reverse_up; then
    return 0
  fi
  if ! "${ADB[@]}" reverse tcp:8765 tcp:8765 >/dev/null; then
    echo "echo pad: adb reverse tcp:8765 failed" >&2
    return 1
  fi
}

launch_kiosk() {
  local now
  now=$(date +%s)
  if [ $((now - LAST_LAUNCH)) -lt 60 ]; then
    return 0
  fi
  LAST_LAUNCH=$now
  "${ADB[@]}" shell am force-stop org.lineageos.jelly >/dev/null || true
  "${ADB[@]}" shell am force-stop uk.nktnet.webviewkiosk >/dev/null || true
  "${ADB[@]}" shell am start -n uk.nktnet.webviewkiosk/.HomeActivity >/dev/null || true
  if ! "${ADB[@]}" shell am start -n uk.nktnet.webviewkiosk/.MainActivity -a android.intent.action.VIEW -d "$URL" >/dev/null; then
    echo "echo pad: kiosk start failed" >&2
    return 0
  fi
}

has() {
  case "$1" in
    *"$2"*) return 0 ;;
  esac
  return 1
}

kiosk_focused() {
  local line
  while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
      *'mCurrentFocus='*'uk.nktnet.webviewkiosk'*) return 0 ;;
    esac
  done <<< "$1"
  return 1
}

maybe_kiosk() {
  local force=${1:-}
  local dump
  if ! display_awake; then
    FOCUS_MISS=0
    return 0
  fi
  dump=$("${ADB[@]}" shell dumpsys window 2>/dev/null || true)
  dump=${dump//$'\r'/}
  if has "$dump" 'isKeyguardShowing=true'; then
    return 0
  fi
  if has "$dump" 'mDreamingLockscreen=true'; then
    return 0
  fi
  # The pad asked to sit in the background. Do not steal Lineage.
  # Coming back to the kiosk (Home) drops the hold and hides the bars again.
  if [ -f "$ROOT/lineage.hold" ]; then
    if kiosk_focused "$dump"; then
      rm -f "$ROOT/lineage.hold"
      if ! "${ADB[@]}" shell settings put global policy_control 'immersive.full=*' >/dev/null; then
        echo "echo pad: could not set immersive policy" >&2
      fi
    fi
    FOCUS_MISS=0
    return 0
  fi
  if kiosk_focused "$dump"; then
    FOCUS_MISS=0
    return 0
  fi
  if [ "$force" != "now" ]; then
    FOCUS_MISS=$((FOCUS_MISS + 1))
    if [ "$FOCUS_MISS" -lt 3 ]; then
      return 0
    fi
  fi
  FOCUS_MISS=0
  launch_kiosk
}

SEEN_BOOT=""

boot_id() {
  local id
  id=$("${ADB[@]}" shell cat /proc/sys/kernel/random/boot_id 2>/dev/null || true)
  id=${id//$'\r'/}
  id=${id//[[:space:]]/}
  printf '%s\n' "$id"
}

# A dropped adb session is not a Show restart. Only a new boot id may drop the hold.
boot_is_fresh() {
  local id prev
  id=$(boot_id)
  prev=$SEEN_BOOT
  if [ -z "$id" ]; then
    if [ -z "$prev" ]; then
      SEEN_BOOT=unknown
      return 0
    fi
    return 1
  fi
  SEEN_BOOT=$id
  if [ -z "$prev" ]; then
    return 0
  fi
  if [ "$prev" = "unknown" ] || [ "$prev" = "$id" ]; then
    return 1
  fi
  return 0
}

open_if_fresh_boot() {
  if boot_is_fresh; then
    rm -f "$ROOT/lineage.hold"
    LAST_LAUNCH=0
    FOCUS_MISS=0
    maybe_kiosk now
  fi
}

set_policy_once() {
  if [ "$POLICY_SET" = 1 ] || [ -f "$ROOT/lineage.hold" ]; then
    return 0
  fi
  # policy_control immersive.full still hides the bars on this Lineage 18.1 build.
  if ! "${ADB[@]}" shell settings put global policy_control 'immersive.full=*' >/dev/null; then
    echo "echo pad: could not set immersive policy" >&2
    return 0
  fi
  POLICY_SET=1
}

while true; do
  if ! "${ADB[@]}" wait-for-device; then
    echo "echo pad: adb wait-for-device failed for $SERIAL" >&2
    sleep 2
    continue
  fi
  POLICY_SET=0
  FOCUS_TICK=0
  FOCUS_MISS=0
  if wait_boot; then
    set_policy_once
    repair_reverse || true
    open_if_fresh_boot
    state_miss=0
    while true; do
      if ! "${ADB[@]}" get-state >/dev/null 2>&1; then
        state_miss=$((state_miss + 1))
        if [ "$state_miss" -ge 3 ]; then
          echo "echo pad: $SERIAL is gone; waiting for the next boot" >&2
          break
        fi
        sleep 2
        continue
      fi
      state_miss=0
      sleep 12
      booted || continue
      repair_reverse || true
      if boot_is_fresh; then
        rm -f "$ROOT/lineage.hold"
        LAST_LAUNCH=0
        FOCUS_MISS=0
        maybe_kiosk now
        continue
      fi
      FOCUS_TICK=$((FOCUS_TICK + 1))
      if [ "$FOCUS_TICK" -ge 4 ]; then
        FOCUS_TICK=0
        maybe_kiosk
      fi
    done
  fi
  sleep 2
done
