#!/bin/bash
# Re-open the desk pad whenever the Echo Show is plugged in and booted.
set -u
SERIAL=G091MK08227501W2
URL=http://127.0.0.1:8765/
ADB=(adb -s "$SERIAL")

while true; do
  "${ADB[@]}" wait-for-device
  state=$("${ADB[@]}" get-state 2>/dev/null || true)
  booted=$("${ADB[@]}" shell getprop sys.boot_completed 2>/dev/null | tr -d '\r')
  if [ "$state" = "device" ] && [ "$booted" = "1" ]; then
    "${ADB[@]}" reverse tcp:8765 tcp:8765 >/dev/null
    "${ADB[@]}" shell settings put global policy_control 'immersive.full=*' >/dev/null
    "${ADB[@]}" shell am force-stop org.lineageos.jelly >/dev/null
    "${ADB[@]}" shell am force-stop uk.nktnet.webviewkiosk >/dev/null
    "${ADB[@]}" shell am start -n uk.nktnet.webviewkiosk/.MainActivity -a android.intent.action.VIEW -d "$URL" >/dev/null
  fi
  while "${ADB[@]}" get-state >/dev/null 2>&1; do
    sleep 8
  done
  sleep 2
done
