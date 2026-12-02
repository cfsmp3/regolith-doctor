# LOOK-003: Dark mode does not reach GTK4 and libadwaita apps

| | |
|---|---|
| Area | LOOK |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | guided |
| Status | implemented |

## What it detects

The GTK theme is dark, but `color-scheme` is not `prefer-dark`, so GTK3 apps are dark while GTK4 and libadwaita apps stay light.

## How it is detected

From files, for each installed session (see [the settings model](../architecture.md#gsettings)): the effective `org.gnome.desktop.interface` `gtk-theme` comes from the user's writable database and names a dark theme (its name ends in `-dark` or `-darker`, in any letter case), while the effective `color-scheme` is not `prefer-dark`.

Only a user value counts for the theme: before the first login the look has not written one yet, so a dark theme from an override file is not a finding. The evidence is the user's database, then the layer `color-scheme` comes from. Whether the look itself is dark and what the portal answers are not compared yet.

## Fix

`gsettings set org.gnome.desktop.interface color-scheme 'prefer-dark'`, run in the session (written with the quoting described in [cli.md](../cli.md#fixes)); the undo command restores the user's previous `color-scheme`, or resets it. When `color-scheme` is locked there is no command. Guided.

## Sources

- https://github.com/regolith-linux/xdg-desktop-portal-regolith/issues/21
- https://github.com/regolith-linux/xdg-desktop-portal-regolith/issues/17
- https://github.com/regolith-linux/regolith-desktop/issues/1114
- https://github.com/orgs/regolith-linux/discussions/1044
