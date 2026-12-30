# DISP-021: A text scaling factor derived for the X11 session enlarges sway too

| | |
|---|---|
| Area | DISP |
| Sessions | sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A Large Text factor that the X11 session derived from an `Xft.dpi` pinned for i3, and that sway applies on top of its own output scales. When the X11 session logs in, its session script reads the pinned `Xft.dpi` from the home resource layers, converts it into GNOME's `org.gnome.desktop.interface text-scaling-factor` (the pinned DPI over 96, divided by GNOME Flashback's UI scale), stores the factor in the user's dconf database and records it in `~/.local/state/regolith/xft-dpi-text-scaling-factor`. sway's native applications read the same factor and multiply it with every output's own scale; with the Large Text follower installed, sway's window titles and bar scale by it as well. A HiDPI user who already scales the sway outputs therefore gets text enlarged twice in sway.

## How it is detected

From files, when the sway session is installed. Kind `i3-dpi`, warning, sway session. All of these must hold:

- the effective `text-scaling-factor` of the sway session, from the GSettings model over the plain dconf profile, comes from the user's writable database `~/.config/dconf/user`;
- it agrees with the number in the record file within [DISP-002](DISP-002.md)'s tolerance, the record read exactly as DISP-002 reads it;
- it is greater than 1;
- a home resource layer still pins `Xft.dpi`. The layers are `~/.Xdefaults`, `~/.Xresources`, each administrator `<XDG_CONFIG_DIRS entry>/regolith3/Xresources` (weakest first) and `~/.config/regolith3/Xresources`, each preprocessed on its own (the two home files with the home on their include path, so an included file counts as part of its includer); only `Xft.dpi` lines whose value is a plain number (digits, at most one dot, no leading dot) count, and the last such line wins. System resource files and the look never count. Without a pin, the next X11 login takes the factor back, and nothing is reported.

The message states the factor and that sway's native applications multiply it with every output's scale. It names sway's window titles and bar only when [A11Y-004](A11Y-004.md)'s follower test passes (the shipped partial `/usr/share/regolith/sway/config.d/41_text_scale`, or `/usr/bin/regolith-inputd` carrying `regolith-inputd/text-scaling.json`); the test is A11Y-004's own.

Evidence, in order: the user database entry that carries the factor (note: the kind word), the pinned `Xft.dpi` line with its file and line, the record file.

Boundaries and hand-offs: a factor that disagrees with the record is [DISP-002](DISP-002.md)'s; the missing follower is [A11Y-004](A11Y-004.md)'s; a factor set without a record file is not reported here. An `Xft.dpi` X11 applications inherit in sway is [DISP-022](DISP-022.md)'s.

## Fix

Report-only. Decide where sway takes its scale from: either scale the sway outputs and keep the pinned `Xft.dpi` out of the home resource layers (the factor then returns to 1 at the next X11 login), or keep the factor and leave the sway outputs at scale 1.

## Sources

- https://github.com/regolith-linux/regolith-session (the X11 login's `apply_user_xft_dpi`)
- https://gitlab.gnome.org/GNOME/gsettings-desktop-schemas (`text-scaling-factor`)
- https://github.com/regolith-linux/regolith-inputd (the Large Text follower)
