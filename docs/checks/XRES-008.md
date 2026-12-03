# XRES-008: `~/.Xresources` overrides Regolith settings the user forgot

| | |
|---|---|
| Area | XRES |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

Regolith keys (`wm.*`, `regolith.*`, `i3xrocks.*`) in `~/.Xresources`. That file loads first in both sessions and is easy to forget: a later file (the Regolith user file or the look) may set the same key again, so the line does nothing, and where it does take effect it is not where Regolith settings are looked for.

## How it is detected

The check runs when `regolith-session-common` is installed and there is a home directory, on the plain keys whose line is in `~/.Xresources` itself. For each session that reads the line, the key's final entry decides: when a file that loads later set it again, the line does nothing there and is a warning; when the line's own value is in effect, it is an info. One finding is made for the sessions of each kind.

## Fix

Move the line to `~/.config/regolith3/Xresources`. Report-only: the doctor changes nothing (`manual` in a fix plan).

## Sources

- https://github.com/regolith-linux/regolith-desktop/issues/997
