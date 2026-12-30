# DISP-010: sway output lines that a kanshi profile overrides

| | |
|---|---|
| Area | DISP |
| Sessions | sway (Wayland) |
| Releases | Regolith 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A user's `output HDMI-A-1 pos …` line in the sway configuration holds only while no kanshi profile for that output applies. Regolith's shipped partial `/usr/share/regolith/sway/config.d/81_gsd_integrations` reloads kanshi at every sway reload (`exec_always systemctl --user reload-or-restart regolith-init-kanshi.service`), because a reload puts the outputs back to the sway configuration; kanshi then applies its first matching profile again, at login, at each hotplug and after each reload, and writes its values over the line's.

## How it is detected

From files, with the run gate of [DISP-001](DISP-001.md) and the kanshi unit gate of [DISP-008](DISP-008.md); nothing is reported while DISP-001 reports a refusal. The reload hook must be in place: the shipped partial is among the files the sway session loads, and no user partial of its name replaces it or switches it off (an empty one does).

One **warning** per `output NAME …` line, one-line or block form, of a user file the sway session loads (the user's root configuration or a user partial in `~/.config/regolith3/common-wm/config.d/` or `~/.config/regolith3/sway/config.d/`), when an output of a profile kanshi reads (see [DISP-009](DISP-009.md) for the reading order and alias resolution) has a criterion that is exactly NAME (quotes removed) and sets at least one parameter the line sets. The parameters compared are mode (`mode`, `resolution`, `res`), position (`position`, `pos`), scale, transform, adaptive_sync, and the on/off state (`enable`, `disable`).

- Only a profile's fixed entries count: never the standalone `*` (and a sway `output *` line is never reported), never an `...output` entry, and, on kanshi 1.8 and newer, never a criterion [DISP-007](DISP-007.md)'s wildcard recognition flags (the profile's other outputs still count).
- A profile output whose criterion a global `output` directive also names is left out: kanshi merges that default into it, so its own directives may not show what kanshi applies.
- A profile output sets what its own directives say: with `enable` the last of its state directives, the on/off state and every layout directive it carries; with `disable` last, the on/off state alone; with neither, nothing (kanshi then keeps the head's current state, and skips the layout of a head that is off).
- Profiles DISP-009 reports as shadowed are passed over.

The evidence is the sway line, then the first matching profile output in reading order whose parameters overlap; the message lists the overlapping parameters in the line's order. `bg`/`background` and parameters kanshi profiles never set are never findings. CFG-012 keeps `output` lines in `common-wm` for i3, and LOOK-005 the wallpaper lines.

The finding holds under the working assumptions of [DISP-008](DISP-008.md).

[DISP-022](DISP-022.md) and [DISP-024](DISP-024.md) use the winning scale to check for doubled X11 scaling in sway and display scales that reach only one session, respectively.

## Fix

Report-only: move the setting into the kanshi profile (Settings ▸ Displays saves layouts there) or drop the line.

## Sources

- https://github.com/regolith-linux/regolith-wm-config/blob/v4.13.1/usr/share/regolith/sway/config.d/81_gsd_integrations
- https://gitlab.freedesktop.org/emersion/kanshi/-/blob/v1.9.0/main.c
- https://gitlab.freedesktop.org/emersion/kanshi/-/blob/v1.9.0/config.c
- https://github.com/regolith-linux/regolith-displayd/blob/v0.6.0/data/regolith-init-kanshi.service
