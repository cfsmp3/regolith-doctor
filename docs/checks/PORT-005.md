# PORT-005: Screen-share picker is unavailable or bypassed

| | |
|---|---|
| Area | PORT |
| Sessions | sway (Wayland) |
| Releases | Regolith 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A missing picker can break screen sharing or cause automatic monitor selection. Only requests that reach the picker are affected. A successful restore skips it.

## How it is detected

The `xdg-desktop-portal-wlr` backend searches the session's `XDG_CONFIG_HOME` (default `$HOME/.config`) followed by `/etc/xdg`, trying desktop names in order and then `config`. The first readable regular file supplies the settings. A user configuration may shadow a system file. The backend skips the Regolith-specific `XDG_CONFIG_DIRS` location.

Simple chooser commands resolve on the session PATH or at an absolute path. Before 0.8, the defaults are `slurp`, `wofi` and `bemenu`. Version 0.8 adds `wmenu` and `rofi`; 0.8.2 adds `mew` and `fuzzel`. A missing default picker before 0.8 can cause arbitrary monitor selection. That finding and the explicit none case require multiple output criteria in the kanshi configuration. From 0.8, a missing default picker fails requests that reach it.

Backend choice belongs to [PORT-001](PORT-001.md), [PORT-003](PORT-003.md) and [PORT-004](PORT-004.md). Explicit backend config arguments and saved selections are outside the check.

## Fix

Provide a working picker, or explicitly configure the desired output. Keep settings in a searched configuration file.

## Sources

- https://github.com/emersion/xdg-desktop-portal-wlr
