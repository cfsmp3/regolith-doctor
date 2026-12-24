# AUTO-003: A user autostart entry is left off

| | |
|---|---|
| Area | AUTO |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.2 and later |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A user desktop entry fails to start in every installed Regolith session, or its desktop selection lets it start in just one session on a system with both installed.

## How it is detected

The doctor looks at the entry type, `TryExec`, the applicable gnome-session phase and systemd keys, and desktop visibility. It leaves deliberate disables and masks alone and reports false conditions separately under AUTO-001. Evidence points to the setting that explains the finding. The check skips builtin startup layouts.

## Fix

Use the evidence to decide whether the entry should start and adjust the relevant setting. The doctor makes no edit.

## Sources

- [Desktop Entry Specification](https://specifications.freedesktop.org/desktop-entry-spec/latest/)
- [Desktop Application Autostart Specification](https://specifications.freedesktop.org/autostart-spec/latest/)
- [GNOME session autostart implementation](https://gitlab.gnome.org/GNOME/gnome-session/-/blob/gnome-46/gnome-session/gsm-autostart-app.c)
