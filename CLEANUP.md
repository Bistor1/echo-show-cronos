# Cleanup handoff — Echo Show 5 cronos

Written 2026-11-29. Next session: undo the desk-pad experiment. Do not flash
`preloader`, `lk`, or `tz`. Pin `ANDROID_SERIAL=G091MK08227501W2`. Never run
`adb root` on this Lineage build; a rejected root leaves adbd offline until
the Echo adapter is unplugged for 10 seconds. Reseating the data cable does
not fix that.

## What was done

This unit was unlocked with amonet-cronos 2.0.2 and flashed to LineageOS 18.1
cronos (1 Nov 2026, userdebug, test-keys). It is not stock Fire OS. Volume Up
while applying power still enters TWRP. A buyer can reach that. Do not call
it factory-untouched.

Device, confirmed:

- Echo Show 5 (2nd gen), sticker `C76N8S`, codename `cronos`, serial
  `G091MK08227501W2`, software model `AEOCN`.
- Lineage USB with ADB: `1949:0332`. Stock MTP was `1949:01e1`. First Lineage
  boot before ADB was `1949:0331`.
- Screen 960×480.
- From TWRP, `/system` was remounted read-write. `LineageSetupWizard.apk` was
  renamed to `.apk.bak`. `persist.sys.usb.config=mtp,adb` was appended to
  `/system/build.prop`. An init trigger was appended to
  `/system/etc/init/lineage-system.rc` so boot sets `sys.usb.config=mtp,adb`
  and starts `adbd`. Boot-image `default.prop` was not edited.
- Webview Kiosk `uk.nktnet.webviewkiosk` v0.26.29 was installed from
  `macropad/WebviewKiosk_v0.26.29.apk`. Jelly was force-stopped, not removed.
- These settings were pushed: `policy_control immersive.full=*`,
  `screen_off_timeout 1800000`, `stay_on_while_plugged_in 7`.
- Kiosk home URL was aimed at `http://127.0.0.1:8765/` via the in-app
  "use the current URL" button. Not confirmed on a later screenshot.
- `cmd package set-home-activity uk.nktnet.webviewkiosk/.HomeActivity` failed
  (`No such file or directory`). Do not assume it is the launcher.
- ADB for `G091MK08227501W2` was `offline` on usb `1-4.4.2` while the
  Show was plugged in. Offline is not unplugged. A Pixel 8 Pro
  (`38041FDJG00NAM`, husky) was the only device in `device` state. Never
  run bare `adb`.

Laptop side was removed, then restored when the owner restarted the Show and asked for the pad back. Units, desktop files, the udev rule, and `macropad/` are installed again. Do not delete them unless asked. What was running at the earlier handoff:

- `echo-macropad.service` — python3 `macropad/server.py`, localhost
  `127.0.0.1:8765`. Started 17:44:45 CET, pid 411386.
- `echo-macropad-attach.service` — `macropad/attach.sh`, started 17:29:45 CET,
  pid 404060. Waits for this serial, `adb reverse tcp:8765`, sets immersive,
  starts the kiosk if it is not focused.
- Both are enabled user units (`WantedBy=default.target`).
- `~/.config/autostart/echo-pad.desktop` and
  `~/.local/share/applications/echo-pad.desktop` open `/edit`.
- `/etc/udev/rules.d/99-echo-pad.rules` (root, 644) starts both units when
  this serial enumerates as `1949:0332`.

Pad behavior, verified on the laptop only, never re-checked on the Show
after the last edit:

- `/` is the desk page. `/edit` is the PC editor (launcher name Echo Pad).
- `pad.json` is `{title, pages[]}`. Each button has `w` and `h` (1–3).
  Do not rewrite it as a flat `buttons` array; that drops other pages.
- Two pages were saved: Play (Play is 2×1, the rest 1×1) and More (Mute,
  Window). The Show never confirmed this layout. The user then asked to
  stop and clean up.

## Stop the laptop side

Already done. Do not recreate the units, desktop files, udev rule, or
`macropad/`. Helium's open-window session had already closed the pad tab.
The recently-closed `Tabs_*` entries for `http://127.0.0.1:8765/edit` were
removed so the next Helium launch cannot restore that page. The other open
tabs were left alone.

The commands that were used:

```
systemctl --user disable --now echo-macropad.service echo-macropad-attach.service
rm -f ~/.config/systemd/user/echo-macropad.service \
      ~/.config/systemd/user/echo-macropad-attach.service \
      ~/.config/autostart/echo-pad.desktop \
      ~/.local/share/applications/echo-pad.desktop
systemctl --user daemon-reload
sudo rm -f /etc/udev/rules.d/99-echo-pad.rules
sudo udevadm control --reload
```

Sudo goes through the Hermes password screen. Do not invent an askpass.
Confirm nothing is still listening:

```
ss -ltnp | grep 8765 || true
systemctl --user is-active echo-macropad.service echo-macropad-attach.service
```

`macropad/` can be deleted after that. Keep the parent directory until the
stock image is no longer needed.

## Put Fire OS back

Only if the owner wants the device sellable again. Read `RESTORE.txt` in
this directory first. The image is
`update-kindle-cronos-NS65751_user_8851.bin`, md5
`c74cecfa1cab245fa64ddf4d92350c19`. Check the md5 before installing.

1. Unplug Echo power. Leave USB in the laptop. Hold Volume Up. Plug power.
   Wait until `adb devices -l` shows `recovery`, `product:omni_cronos`,
   `device:cronos`, serial `G091MK08227501W2`.
2. Factory reset in TWRP (Wipe, swipe Factory Reset).
3. Copy the `.bin` to the device renamed `.zip`, then `twrp install` it.
4. Reboot. First Fire OS boot is slow.

TWRP stays. Volume Up on power still enters it. Say that if the device is
sold. Do not cross-flash checkers or crown. The Lineage zip
`lineage-18.1-20261101-UNOFFICIAL-cronos.zip` (sha256
`45f5464ca6ec8b518a66d916de87d8865b73f03c77a487d21155cadcdfe9fa22`) is
cronos-only; leave it unless the owner asks to go back to Lineage.

## Do not carry forward

- Wi-Fi sticker and phone "Share Wi-Fi" photos were sent in chat. Do not
  copy those passwords into a skill, memory, or this file.
- Do not submit tokenized Amazon update URLs to ftvdb.
- The amonet zip is already extracted under `amonet/`. Do not run
  `fastbrick.sh` again. The device is already unlocked.
