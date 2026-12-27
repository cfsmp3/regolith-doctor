# INPUT-001: Touchpad settings not applied

| | |
|---|---|
| Area | INPUT |
| Sessions | i3 (X11) |
| Releases | Regolith 3.0, 3.1, 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

Touchpad settings have no effect in the i3 session when synaptics or evdev takes the touchpad from libinput. With `regolith-i3-touchpad-gestures` installed, the warning also explains why i3 swipes fail.

## How it is detected

The check requires an i3 session and an installed synaptics or evdev driver package. It reads the `*.conf` files in `/usr/share/X11/xorg.conf.d`, then those in `/etc/X11/xorg.conf.d`, each in bytewise name order. It reads `/etc/X11/xorg.conf` last. The last `InputClass` with a true `MatchIsTouchpad` and a `Driver` decides which driver handles the touchpad. A warning points to the winning `Driver` line.

## Fix

Review the winning section and remove the driver package if it is no longer needed. The doctor reports the configuration and leaves the files intact.

## Sources

- https://github.com/regolith-linux/regolith-desktop/issues/1076
- https://github.com/regolith-linux/regolith-desktop/issues/592
- https://github.com/regolith-linux/regolith-desktop/issues/389
- https://github.com/regolith-linux/regolith-desktop/issues/360
