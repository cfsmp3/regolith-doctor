# EXIT-003: The window manager's exit restarts or ends the session

| | |
|---|---|
| Area | EXIT |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A user command exits the window manager.

## How it is detected

This warning checks bindings and user commands and resources. The effective OnSuccess list, including user-unit drop-ins, determines whether exit ends the session or i3 restarts in place. The sway finding applies to unit-based launches carrying the shutdown target.

## Fix

Use Regolith's logout key to request confirmation. On i3, programs in separate systemd user scopes survive an in-place restart.

## Sources

- https://github.com/regolith-linux/regolith-session
- https://www.freedesktop.org/software/systemd/man/latest/systemd.unit.html
