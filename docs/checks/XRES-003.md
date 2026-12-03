# XRES-003: Resource file with the wrong name or in the wrong place

| | |
|---|---|
| Area | XRES |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

Resource files that neither session loads because of their name or place, so their settings do nothing.

## How it is detected

The check runs when `regolith-session-common` is installed and there is a home directory. Each of these regular files is a warning, with the file as evidence:

- in `~/.config/regolith3/`, a file whose name differs from `Xresources` only in letter case or leading dots (`.Xresources`, `xresources`);
- in the home, a file whose name differs from `.Xresources` in letter case or by at most two edits (`.xresources`, `.Xresource`, `Xresources`), editor backups ending in `~` aside;
- `~/.Xdefaults`;
- `~/.Xresources-regolith`, a Regolith 1.x file (Regolith's look selector even deletes it);
- `Xresources` in `~/.config/regolith/` or `~/.config/regolith2/`.

## Fix

The finding names the rename to make: to `~/.Xresources` for the home's near misses and `~/.Xdefaults`, to `~/.config/regolith3/Xresources` for the others. When that file exists already, it says to move the wanted settings into it instead. Report-only: the doctor changes nothing (`manual` in a fix plan).

## Sources

- https://github.com/orgs/regolith-linux/discussions/889
