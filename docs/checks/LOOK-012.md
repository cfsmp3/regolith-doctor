# LOOK-012: Cursor theme names and sizes are unavailable

| | |
|---|---|
| Area | LOOK |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.5 and later |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

An installed cursor theme lacks common shapes or its closest arrow size is more than one fifth away from a requested size. On X11 a home `default` alias can also lead to an absent theme or a different theme from GNOME's.

## How it is detected

The doctor selects each session's effective theme and searches its cursor directories and inheritance chain. The paths come from `XCURSOR_PATH` when configured, otherwise from the two home icon locations and the system icon and pixmap locations. X11 also searches `default`. Requested sizes use the effective X11 scale or the scales from sway and Kanshi output settings. The Xcursor file supplies nominal sizes in preference order for ties.

## Fix

Choose a theme that provides the named shapes and useful sizes for your outputs. Review the home `default` alias if fallback cursors should use GNOME's theme.

## Sources

- [libXcursor](https://gitlab.freedesktop.org/xorg/lib/libxcursor)
- [wlroots cursor loader](https://gitlab.freedesktop.org/wlroots/wlroots)
