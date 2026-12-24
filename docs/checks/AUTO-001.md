# AUTO-001: A user autostart entry has a false condition

| | |
|---|---|
| Area | AUTO |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.2 and later |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A condition on a user's winning desktop file evaluates to false in a session where the entry otherwise qualifies. Classic gnome-session leaves the entry off. Current gnome-session starts it because it ignores the condition key.

## How it is detected

The session model checks `AutostartCondition` against effective GSettings, paths inside the inspected root, or the Regolith session name. The finding points to the condition and includes the resolved path or GSettings layer when relevant. The check skips builtin startup layouts.

## Fix

Review the condition and the mechanism that the installed gnome-session supports. The doctor makes no edit.

## Sources

- [GNOME session autostart implementation](https://gitlab.gnome.org/GNOME/gnome-session/-/blob/gnome-46/gnome-session/gsm-autostart-app.c)
- [GSettings API](https://docs.gtk.org/gio/class.Settings.html)
