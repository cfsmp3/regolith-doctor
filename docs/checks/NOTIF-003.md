# NOTIF-003: No notification daemon can run in the session

| | |
|---|---|
| Area | NOTIF |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

The session has notification daemon candidates, but none can run in it.

## How it is detected

The doctor skips builtin sessions from Regolith 3.0 and 3.1 with reason `needs-3.2-session`.

The doctor uses the daemons the session starts, or its first D-Bus activation
candidate if it starts none. Mako, SwayNotificationCenter and fnott need
Wayland. Notify OSD and older dunst and xfce4-notifyd releases use X11. Dunst
supports Wayland from 1.6.0 and xfce4-notifyd from 0.9.7. The doctor reads the
version of the installed package that owns the executable. A version it
cannot determine is treated as compatible.

An X11-only daemon can display notifications in sway unless the effective
`wm.xwayland.mode` disables XWayland. When no candidate is compatible, the
doctor points to each place that chose a daemon.

## Fix

Start a daemon that works in the session or remove the configuration that
starts the incompatible daemon.

## Sources

- https://dunst-project.org/changelog/
- https://gitlab.xfce.org/apps/xfce4-notifyd/-/tags/xfce4-notifyd-0.9.7
