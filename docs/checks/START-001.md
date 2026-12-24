# START-001: A start file runs a removed launcher or a plain window manager

| | |
|---|---|
| Area | START |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | all |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A remote or xinit start can bypass the Regolith session setup or name a launcher missing from the root.

## How it is detected

The final starting command in each reachable script decides. The classic
`/usr/bin/regolith-session` accepts exactly one argument, either
`regolith-x11` or `regolith-wayland`, when the file is installed. The
other legacy names count as removed when their file in `/usr/bin` is
absent. The X11 names are `regolith-session-init`,
`regolith-session-trixie-x11` and `i3-gnome-flashback`. The Wayland names
are `regolith-session-wayland` and `regolith-session-trixie-wayland`.

A plain i3 uses `~/.config/i3/config`, `~/.i3/config`, `i3/config` under
each directory in the earlier `XDG_CONFIG_DIRS` assignment (default
`/etc/xdg`), then `/etc/i3/config`. Sway tries `~/.sway/config`,
`~/.config/sway/config`, `~/.i3/config`, `~/.config/i3/config`,
`/etc/sway/config`, then `/etc/i3/config`. These calls and an
unqualified `regolith-session` use the installed session packages to
choose which launchers to recommend.

## Fix

Use the X11 or Wayland session launcher named by the finding.

## Sources

- https://i3wm.org/docs/userguide.html#configuring
