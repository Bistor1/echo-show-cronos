#!/bin/bash
# Install the user units, then the udev rule. The rule matches the serial itself.
# It must not run a script from this directory.
set -euo pipefail
if ! ROOT=$(cd "$(dirname "$0")" && pwd); then
  echo "echo pad: cannot find script directory" >&2
  exit 1
fi
if ! "$ROOT/install-udev.sh" --dry-run >/dev/null; then
  status=$?
  echo "echo pad: udev rule check failed" >&2
  exit "$status"
fi
unit_dir=${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user
mkdir -p "$unit_dir"
if ! sed "s|@ROOT@|$ROOT|g" "$ROOT/systemd/echo-macropad.service" > "$unit_dir/echo-macropad.service"; then
  status=$?
  echo "echo pad: could not write $unit_dir/echo-macropad.service" >&2
  exit "$status"
fi
if ! sed "s|@ROOT@|$ROOT|g" "$ROOT/systemd/echo-macropad-attach.service" > "$unit_dir/echo-macropad-attach.service"; then
  status=$?
  echo "echo pad: could not write $unit_dir/echo-macropad-attach.service" >&2
  exit "$status"
fi
if ! systemctl --user daemon-reload; then
  status=$?
  echo "echo pad: systemctl daemon-reload failed" >&2
  exit "$status"
fi
if ! systemctl --user enable echo-macropad.service echo-macropad-attach.service; then
  status=$?
  echo "echo pad: could not enable the user units" >&2
  exit "$status"
fi
echo "User units installed."
if ! "$ROOT/install-udev.sh"; then
  status=$?
  echo "echo pad: udev rule install failed" >&2
  exit "$status"
fi
