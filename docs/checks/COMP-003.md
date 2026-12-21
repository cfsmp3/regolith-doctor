# COMP-003: User compositor config is stale or in a place that is not read

| | |
|---|---|
| Area | COMP |
| Sessions | i3 (X11) |
| Releases | Regolith 3.0, 3.1, 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

Compositor settings have no effect because they are in a file Regolith's compositor does not read.

## How it is detected

The doctor works from its model of each Regolith session that is installed (see the session model in [architecture](../architecture.md) and the `session` command in [cli](../cli.md)); with no Regolith session package installed it reports nothing. One finding per cause names every session it affects. When Regolith's compositor init (`/usr/share/regolith-compositor/init`) is installed and the i3 session exists, each of `~/.config/picom/picom.conf`, `~/.config/picom.conf`, `~/.config/regolith/picom/config` and `~/.config/regolith2/picom/config` that exists is one info finding: the init reads `~/.config/regolith3/picom/config` when it exists, else `/etc/regolith/picom/config`. A literal `regolith.compositor.picom.config` line in `~/.config/regolith3/Xresources` is also an info finding, at its line: the init reads that resource only while `~/.config/regolith3/picom/config` does not exist.

## Fix

Move the settings into `~/.config/regolith3/picom/config`. Report-only: nothing is changed.

## Sources

- https://github.com/regolith-linux/regolith-look-extra/issues/22
- https://github.com/regolith-linux/regolith-desktop/issues/665
- https://github.com/regolith-linux/regolith-desktop/issues/654
- https://github.com/regolith-linux/regolith-compositor-picom-glx/issues/2
