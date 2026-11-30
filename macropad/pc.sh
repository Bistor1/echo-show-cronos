#!/bin/bash
# PC actions for the Echo pad. Absolute paths: the user service PATH has no /usr/sbin.
set -euo pipefail
WP=/usr/sbin/wpctl
LAUNCH=/usr/sbin/gtk-launch
SINK='@DEFAULT_AUDIO_SINK@'
SOURCE='@DEFAULT_AUDIO_SOURCE@'

case "${1:-}" in
  mute) exec "$WP" set-mute "$SINK" 1 ;;
  unmute) exec "$WP" set-mute "$SINK" 0 ;;
  vol-down) exec "$WP" set-volume "$SINK" 5%- ;;
  vol-up) exec "$WP" set-volume "$SINK" 5%+ ;;
  mic-mute) exec "$WP" set-mute "$SOURCE" 1 ;;
  mic-unmute) exec "$WP" set-mute "$SOURCE" 0 ;;
  launch)
    case "${2:-}" in
      spotifast|helium|org.kde.dolphin|horizon|hermes|com.discordapp.Discord) ;;
      *) exit 2 ;;
    esac
    exec "$LAUNCH" "$2"
    ;;
  *) exit 2 ;;
esac
