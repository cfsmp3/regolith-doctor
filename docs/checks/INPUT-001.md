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

Touchpad settings have no effect in the i3 session because the X server's synaptics driver, not libinput, drives the touchpad.

## How it is detected

The doctor works from its model of each Regolith session that is installed (see the session model in [architecture](../architecture.md) and the `session` command in [cli](../cli.md)); with no Regolith session package installed it reports nothing. One finding per cause names every session it affects. When `xserver-xorg-input-synaptics` is installed, the doctor reads the `*.conf` files of `/usr/share/X11/xorg.conf.d` in name order. The last `InputClass` section that matches touchpads (`MatchIsTouchpad "on"`) and sets a `Driver` decides; when that driver is `synaptics` (`70-synaptics.conf` sorting after `40-libinput.conf`) it is one warning at its `Driver` line.

## Fix

Remove `xserver-xorg-input-synaptics` unless you rely on synaptics settings. Report-only: nothing is changed.

## Sources

- https://github.com/regolith-linux/regolith-desktop/issues/1076
- https://github.com/regolith-linux/regolith-desktop/issues/592
- https://github.com/regolith-linux/regolith-desktop/issues/389
- https://github.com/regolith-linux/regolith-desktop/issues/360
