#!/bin/bash
# PC actions for the Echo pad.
# PATH is extended because the user service has no /usr/sbin.
# Existing PATH stays first so a test can put a stub ahead of the real tools.
# Flatpak .desktop files are not on the default service data path.
set -euo pipefail
export PATH="${PATH:-}:/usr/sbin:/usr/bin:/sbin:/bin"
FLATPAK_USER="${XDG_DATA_HOME:-${HOME:-}/.local/share}/flatpak/exports/share"
FLATPAK_SYS="/var/lib/flatpak/exports/share"
export XDG_DATA_DIRS="${FLATPAK_USER}:${FLATPAK_SYS}:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"
ROOT=$(cd "$(dirname "$0")" && pwd)
WP=$(command -v wpctl) || { echo "wpctl not found" >&2; exit 1; }
LAUNCH=$(command -v gtk-launch) || { echo "gtk-launch not found" >&2; exit 1; }
SINK='@DEFAULT_AUDIO_SINK@'
SOURCE='@DEFAULT_AUDIO_SOURCE@'
ALLOW=$ROOT/launch.allow

launch_ok() {
  local app=$1
  [ -n "$app" ] && [ -f "$ALLOW" ] && grep -Fxq -- "$app" "$ALLOW"
}

run_cmd() {
  if ! "$@"; then
    status=$?
    echo "echo pad: command failed ($status): $*" >&2
    exit "$status"
  fi
}

case "${1:-}" in
  mute) run_cmd "$WP" set-mute "$SINK" 1 ;;
  unmute) run_cmd "$WP" set-mute "$SINK" 0 ;;
  mute-toggle) run_cmd "$WP" set-mute "$SINK" toggle ;;
  vol-down) run_cmd "$WP" set-volume "$SINK" 5%- ;;
  vol-up) run_cmd "$WP" set-volume -l 1.0 "$SINK" 5%+ ;;
  mic-mute) run_cmd "$WP" set-mute "$SOURCE" 1 ;;
  mic-unmute) run_cmd "$WP" set-mute "$SOURCE" 0 ;;
  mic-toggle) run_cmd "$WP" set-mute "$SOURCE" toggle ;;
  status)
    if ! sink=$("$WP" get-volume "$SINK"); then
      status=$?
      echo "echo pad: could not read sink volume" >&2
      exit "$status"
    fi
    if ! source=$("$WP" get-volume "$SOURCE"); then
      status=$?
      echo "echo pad: could not read source volume" >&2
      exit "$status"
    fi
    printf '%s\n%s\n' "$sink" "$source"
    ;;
  launch)
    if ! launch_ok "${2:-}"; then
      echo "echo pad: launcher refused: ${2:-}" >&2
      exit 2
    fi
    run_cmd "$LAUNCH" "$2"
    ;;
  malvo)
    APP="${HOME}/Schreibtisch/MALVO-Chat-Linux-x64.AppImage"
    CACHE="${XDG_CACHE_HOME:-$HOME/.cache}/malvo-chat"
    BIN="$CACHE/squashfs-root/malvo-chat"
    if [ ! -x "$APP" ]; then
      echo "echo pad: malvo appimage missing" >&2
      exit 1
    fi
    if [ ! -x "$BIN" ]; then
      mkdir -p "$CACHE"
      (cd "$CACHE" && "$APP" --appimage-extract)
    fi
    if [ ! -x "$BIN" ]; then
      echo "echo pad: malvo extract failed" >&2
      exit 1
    fi
    systemctl --user stop echo-malvo.service >/dev/null 2>&1 || true
    systemd-run --user --collect --unit=echo-malvo "$BIN" --no-sandbox
    ;;
  *)
    echo "echo pad: unknown action: ${1:-}" >&2
    exit 2
    ;;
esac
