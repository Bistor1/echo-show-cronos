#!/bin/bash
systemctl --user start echo-macropad.service
xdg-open http://127.0.0.1:8765/edit
