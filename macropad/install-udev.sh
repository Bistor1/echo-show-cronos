#!/bin/bash
# Install /etc/udev/rules.d/99-echo-pad.rules from the template in this directory.
# 99-echo-pad.rules is the only rule source. This substitutes @SERIAL@ and installs
# a root-owned mode 0644 copy. It does not leave a generated rule here, and it
# refuses a rule that runs a program: udev is root, and this directory is not.
set -euo pipefail

run() {
  if ! "$@"; then
    status=$?
    echo "echo pad: command failed ($status): $*" >&2
    exit "$status"
  fi
}

if ! ROOT=$(cd "$(dirname "$0")" && pwd); then
  echo "echo pad: cannot find script directory" >&2
  exit 1
fi
TEMPLATE=$ROOT/99-echo-pad.rules
ENV_FILE=${ECHO_PAD_DEVICE_ENV:-$ROOT/device.env}
DEST=${ECHO_PAD_UDEV_DEST:-/etc/udev/rules.d/99-echo-pad.rules}
DRY=0
if [ "${1:-}" = "--dry-run" ]; then
  DRY=1
elif [ -n "${1:-}" ]; then
  echo "echo pad: unknown argument: $1" >&2
  exit 1
fi

if [ ! -f "$ENV_FILE" ]; then
  echo "echo pad: set SERIAL in $ENV_FILE" >&2
  exit 1
fi
serial=
while IFS= read -r line || [ -n "$line" ]; do
  case "$line" in
    SERIAL=*) serial=${line#SERIAL=}; break ;;
  esac
done < "$ENV_FILE"
serial=${serial//[[:space:]]/}
serial=${serial//\"/}
serial=${serial//\'/}
if [[ ! "$serial" =~ ^[A-Za-z0-9]+$ ]]; then
  echo "echo pad: SERIAL must be ASCII letters and digits" >&2
  exit 1
fi

if [ ! -f "$TEMPLATE" ]; then
  echo "echo pad: missing $TEMPLATE" >&2
  exit 1
fi
template=$(<"$TEMPLATE")
case "$template" in
  *"@SERIAL@"*) ;;
  *) echo "echo pad: template has no @SERIAL@" >&2; exit 1 ;;
esac

refuses_program() {
  local text=$1
  [[ "$text" == *"RUN+="* || "$text" == *"PROGRAM="* || "$text" == *"IMPORT{"* || "$text" == *"udev-match.sh"* || "$text" == *"udev-detach.sh"* ]]
}
if refuses_program "$template"; then
  echo "echo pad: refusing a template that runs a program" >&2
  exit 1
fi

rendered=${template//@SERIAL@/$serial}
needle="ATTR{serial}==\"${serial}\""
if [[ "$rendered" == *"@SERIAL@"* || "$rendered" != *"$needle"* ]]; then
  echo "echo pad: serial was not substituted" >&2
  exit 1
fi
if refuses_program "$rendered"; then
  echo "echo pad: refusing a rule that runs a program" >&2
  exit 1
fi

if [ "$DRY" = 1 ]; then
  printf '%s\n' "$rendered"
  exit 0
fi

case "$DEST" in
  "$ROOT"|"$ROOT"/*)
    echo "echo pad: refusing to write the rule inside $ROOT" >&2
    exit 1
    ;;
esac

tmp=$(mktemp)
chmod 644 "$tmp"
printf '%s\n' "$rendered" > "$tmp"
trap 'rm -f "$tmp"' EXIT

if ! getent group adbusers >/dev/null 2>&1; then
  echo "echo pad: group adbusers is missing; the device node rule still names it" >&2
fi

if [ "$(id -u)" -eq 0 ]; then
  run install -m 644 -o root -g root "$tmp" "$DEST"
  run udevadm control --reload-rules
  run udevadm trigger --subsystem-match=usb --attr-match=idVendor=1949 --attr-match=idProduct=0332 --action=add
else
  run sudo install -m 644 -o root -g root "$tmp" "$DEST"
  run sudo udevadm control --reload-rules
  run sudo udevadm trigger --subsystem-match=usb --attr-match=idVendor=1949 --attr-match=idProduct=0332 --action=add
fi
rm -f "$ROOT/99-echo-pad.rules.generated"
echo "Installed $DEST as root, mode 0644."
