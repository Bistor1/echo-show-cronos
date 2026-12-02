#!/bin/bash
set -euo pipefail
if ! systemctl --user start echo-macropad.service; then
  status=$?
  echo "echo pad: could not start echo-macropad.service" >&2
  exit "$status"
fi
ok=0
for _ in $(seq 1 50); do
  if curl -fsS -o /dev/null --max-time 0.3 http://127.0.0.1:8765/edit; then
    ok=1
    break
  fi
  sleep 0.1
done
if [ "$ok" != 1 ]; then
  echo "echo pad: did not open http://127.0.0.1:8765/edit" >&2
  exit 1
fi
if ! xdg-open http://127.0.0.1:8765/edit; then
  status=$?
  echo "echo pad: xdg-open failed" >&2
  exit "$status"
fi
