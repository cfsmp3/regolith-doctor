# LNCH-013: Hidden inputs to xdg-utils change how applications open

| | |
|---|---|
| Area | LNCH |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A helper on the user’s `PATH`, an environment variable, or the legacy generic mode can change how links and the browser shortcut open.

## How it is detected

The doctor reads the packaged xdg-settings program for the override marker and uses the window manager’s environment and `PATH`. Without the marker, the GNOME session variable, the gnome-session marker and the availability of `dbus-send` determine whether xdg-utils uses its legacy generic mode. A generic browser query can prefer the entry for `BROWSER` when its executable matches that entry’s `Exec`.

`generic-mode`, `browser-env` and `shadowed-helper` are warnings. `override-de` is informational and identifies an applicable override assignment. The evidence cites the environment assignment or the helper path when there is one.

## Fix

The doctor reports the deciding input and leaves any change to you.

## Sources

- https://github.com/regolith-linux/regolith-wm-config
- https://specifications.freedesktop.org/mime-apps-spec/latest/
- https://gitlab.freedesktop.org/xdg/xdg-utils
