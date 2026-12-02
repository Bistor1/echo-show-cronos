# Echo Show desk pad

Local desk pad for the Echo Show 5 (cronos, Lineage 18.1). The Show loads `http://127.0.0.1:8765/` through `adb reverse`. The page and the editor never leave this PC.

## Run

User services (copies in `systemd/`):

- `echo-macropad.service` — Rust `bin/echo-pad` on `127.0.0.1:8765`
- `echo-macropad-attach.service` — waits until the Show has finished booting, then keeps `adb reverse` and the kiosk up

`open-editor.sh` starts the server, waits until the port answers, then opens `/edit`.

The Show serial lives in `device.env` (`SERIAL=...`), not in the scripts. Copy `device.env.example` on a new machine. `pad.json` is this desk's layout; `pad.example.json` is the starter.

## Security

The server binds localhost only. The Show reaches it through `adb reverse`, so every app on the Show can open the port. Treat the Show as a trusted device. A POST also needs all of:

- `Host` is `127.0.0.1:8765` or `localhost:8765`
- the per-install token from `ECHO_PAD_TOKEN`, or from `token` if that variable is unset (sent as `X-Echo-Token`, or the `SameSite=Strict` cookie set with the page)
- `Content-Type: application/json` when there is a body
- `Origin`, if the browser sends one, matching this port

Buttons can only run Spotifast actions or `pc.sh` actions. `{pc}` in `pad.json` is expanded to this directory's `pc.sh`. A command you type yourself stays off until you create an empty `allow-shell` file here (or set `ECHO_PAD_ALLOW_SHELL=1`).

`pc.sh` refuses unknown launchers and will not raise the PC volume above 100%.

`/api/lyrics` sends the track title and artist to lrclib.net. `/art` fetches cover art from Spotify's image hosts. Set `ECHO_PAD_LYRICS=0` on the server to stop the lyrics lookup. The page and the editor are not sent anywhere.

## Install

`install.sh` writes the user units with this directory's path and a PATH that includes `/usr/sbin` (that is where `spotifast` lives, and also `/usr/bin`). It then runs `install-udev.sh`, which asks for `sudo` and installs one root-owned rule at mode 0644. That rule matches the serial itself. It must not run a program: udev runs as root, and this directory is writable by your user.

## Plug and unplug

`99-echo-pad.rules` is the only rule template. `@SERIAL@` is not a serial. `install-udev.sh` reads `SERIAL` from `device.env`, accepts only letters and digits, and installs `/etc/udev/rules.d/99-echo-pad.rules` as root, mode 0644. Do not copy the template, and do not keep a generated copy in this directory. The installed rule matches `1949:0332` and that serial on add, tags the device `uaccess` and `adbusers`, sets the device node to mode 0660, and starts both user units. It has no remove rule.

Unplug does not stop the units. `attach.sh` treats three missed `get-state` checks as gone, then waits for the next boot. The server stays up, so the editor still works. If `SERIAL` changes, run `install-udev.sh` again. The installed rule will not follow `device.env` by itself.

`policy_control immersive.full=*` does hide the status and nav bars on this Lineage 18.1 build. The attach script sets it once per connect.

The panel stays on while the Show is plugged in (`stay_on_while_plugged_in` is 7). That setting is left alone. The page itself dims to a clock after 5 minutes with no touch (`desk.html`). While that clock is up, now-playing is polled every 20 seconds instead of every 2. A touch brings the buttons back. The attach script does not relaunch the kiosk while the screen is asleep or the keyguard is up, and it waits for three missed focus checks before a relaunch, so a dark Show or a system dialog is not restarted every few seconds.

## Rotate the token

`token` and `device.env` are gitignored. `token.example` is the tracked template, like `device.env.example`. `token` is mode 0600. `ECHO_PAD_TOKEN` overrides the file. If the file is missing and that variable is unset, the server exits and names the path. It does not write a token.

If either file has been copied off this PC, replace the token and restart:

```
umask 077
od -An -N32 -tx1 /dev/urandom | tr -d ' \n' > token
chmod 600 token
systemctl --user restart echo-macropad.service
```

Reload the kiosk or the open editor, or presses from the old page are rejected. Do not commit `token`, `device.env`, `pad.json`, or `allow-shell`.

## ADB authorization

Pin the serial from `device.env`. Never run bare `adb`, and never `adb root` on this Lineage build. A rejected root leaves adbd offline until the Echo adapter is unplugged for 10 seconds. Reseating the data cable does not fix that. Offline is not the same as unplugged. If the Show says unauthorized, unplug for 10 seconds, plug it back, and accept the RSA prompt on the Show.

## Troubleshooting

- A button does nothing. The page may still have an old token. Reload it. A typed command is refused unless `allow-shell` exists. Spotifast buttons need Spotifast running. `journalctl --user -u echo-macropad.service` shows the non-polling errors.
- The kiosk is stuck on connection refused or a blank page. `adb -s "$SERIAL" reverse --list` should contain `tcp:8765 tcp:8765`. If it does not, `systemctl --user restart echo-macropad-attach.service`.
- The udev rule did not fire. Replug the Show while `udevadm monitor` is running. The installed rule is `/etc/udev/rules.d/99-echo-pad.rules`, owned by root, mode 0644. It must contain the serial from `device.env`, not `@SERIAL@`. If it does not, run `install-udev.sh`. Do not copy the template.

Launchers the pad may open are listed in `launch.allow`. `pc.sh` and the server both read that file. `pc.sh` also adds the Flatpak export directories to `XDG_DATA_DIRS`, because a user service often cannot see `com.discordapp.Discord.desktop`.

The Audio button lists PipeWire speakers and microphones and can set the default. "This Show" is a local sink named Echo_Pad. Choosing it sends that audio to the pad page, which plays it on the Show's speaker. Other choices stay on the PC. Desktop notifications are mirrored as a banner. Tap the banner to dismiss it.

## Boot animation

`bootanimation.zip` is an original 960×480 animation, not a Parrot or Kali logo. This ROM is userdebug, so it will use `/data/local/bootanimation.zip` on the next boot. adb cannot write `/data/local`, and `adb root` must not be used. A copy is on the Show at `/sdcard/Download/bootanimation.zip`. From TWRP:

```
cp /sdcard/Download/bootanimation.zip /data/local/bootanimation.zip
chmod 644 /data/local/bootanimation.zip
```

## Not part of the pad

`../amonet/` is the third-party cronos unlocker (amonet-cronos 2.0.2, sha256 `7d0139c3122f926e4c9cee62013077570aa8d6e1bb00fbd93721810a1a72972d`). Don't treat it as this project's source.
