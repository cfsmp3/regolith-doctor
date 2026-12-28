# LNCH-012: A media key opens different applications across sessions

| | |
|---|---|
| Area | LNCH |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

The WWW, Mail, Media or Help key opens a different application in X11 and sway, or opens only in one session.

## How it is detected

The doctor compares keys bound in both sessions. The GNOME settings daemon uses GLib, while sway uses the xdg-utils answer and gtk-launch through the media-key bindings or regolith-inputd. The Help bindings use `ghelp` on X11 and `help` on sway.

Warnings identify the first applicable cause in this order: `hidden`, `scheme`, `parent`, `added-only`, `removed`, `missing-first`, `cache-order`. The evidence traces the cause and the X11 and sway outcomes in that order.

## Fix

The doctor reports the deciding input and leaves any change to you.

## Sources

- https://github.com/regolith-linux/regolith-wm-config
- https://specifications.freedesktop.org/mime-apps-spec/latest/
- https://gitlab.freedesktop.org/xdg/xdg-utils
