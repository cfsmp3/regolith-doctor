# NOTIF-001: Another notification daemon takes the notifications

| | |
|---|---|
| Area | NOTIF |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | guided |
| Status | implemented |

## What it detects

Notifications go to another daemon instead of Regolith's, or nowhere at all.

## How it is detected

The doctor skips builtin sessions from Regolith 3.0 and 3.1 with reason `needs-3.2-session`.

The doctor works from its model of each Regolith session that is installed (see the session model in [architecture](../architecture.md) and the `session` command in [cli](../cli.md)); with no Regolith session package installed it reports nothing. One finding per cause names every session it affects. The candidates for `org.freedesktop.Notifications` in a session are the D-Bus service files declaring that name under `~/.local/share/dbus-1/services`, `/usr/local/share/dbus-1/services` and `/usr/share/dbus-1/services` (for each file name the first folder wins), started autostart entries whose program is `dunst`, `mako`, `xfce4-notifyd` or `notify-osd`, and Regolith's `rofication-daemon` when a partial that starts it is installed: `/usr/share/regolith/common/config.d/82_rofication-ilia` (regolith-wm-rofication-ilia, the default) in both sessions, or `/usr/share/regolith/i3/config.d/82_rofication` (regolith-i3-rofication, with rofi's notification viewer) in the i3 session only. Rofication has no service file, so a notification sent before the window manager started it activates another daemon, which keeps the name. In a session where Regolith's daemon starts, each other candidate is one warning at its file; a session with no candidate at all is one error.

## Fix

An autostart entry is hidden for the user with the same file COMP-002 creates, and, as there, skipped (`occupied` or `through-link`, exit status 2) when something sits at that path or a folder on the way is a link. A service file is left to you, with the package that ships it to remove. Guided: applied after you confirm.

## Sources

- https://github.com/regolith-linux/regolith-desktop/issues/1068
- https://github.com/regolith-linux/regolith-desktop/issues/1025
- https://github.com/regolith-linux/regolith-desktop/issues/723
- https://github.com/regolith-linux/regolith-desktop/issues/621
