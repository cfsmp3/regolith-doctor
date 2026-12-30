# DISP-024: A display scale that only one session applies

| | |
|---|---|
| Area | DISP |
| Sessions | i3 (X11), sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A display scale saved in one session that the other session never applies. sway gives every output its own scale and renders native Wayland applications at it; the X11 session scales the whole session (the interface `scaling-factor`, each configuration's logical-monitor `<scale>` in `monitors.xml`, or a pinned `Xft.dpi`). A sway `output … scale` line, a kanshi profile, regolith-displayd's saved layout or a `monitors.xml` scale does not by itself reach the other session. It also reports X11 programs sway starts while its outputs carry fractional or differing scales: sway draws XWayland windows at scale 1 and upscales them, so an X11 window stays sharp on one output at best.

## How it is detected

From files alone. The sway output scales come from the sources [DISP-022](DISP-022.md) reads (user sway `output … scale` lines, the kanshi configuration with its includes, regolith-displayd's saved profiles; kanshi's value wins over a sway line).

Kinds:

| Kind | Session | Severity | When | Evidence |
|---|---|---|---|---|
| `one-session` | i3, sway | warning | both sessions installed, and a sway output has a scale above 1 while X11 gets no scale for it: the i3 session's resolved `scaling-factor` is 0 (automatic, read as no scale) or 1, no `monitors.xml` configuration (in [DISP-011](DISP-011.md)'s stores: the user's file, then each `XDG_CONFIG_DIRS` entry's) gives that connector a logical-monitor `<scale>` above 1, and no home resource layer pins an `Xft.dpi` above 96. An output a saved profile names by its description matches no connector | the scale line or profile entry (note: the kind word), then the X11 inputs that were read: the `scaling-factor` entry when a layer sets it (0 included), each `monitors.xml` that exists |
| `one-session` (reverse) | i3, sway | warning | both sessions installed, and the i3 session's `scaling-factor` is 2 or more while no sway source scales any output above 1; or a `monitors.xml` `<scale>` of 2 or more for a connector no sway source scales above 1. A pinned `Xft.dpi` never counts in this direction ([DISP-021](DISP-021.md) and DISP-022 own it) | the `scaling-factor` entry alone, the user database by path with no line (a global factor names no output); or the `monitors.xml` logical monitor's line |
| `x11-blurry` | sway | info | sway installed; sway starts an X11 program (a startup line or an autostart entry judged by the X11 test [XWL-002](XWL-002.md) applies) while an output has a fractional scale, or two named outputs have different scales; one finding per such output | the scale line or profile entry (note: the kind word), then each startup line with file and line, or autostart entry by its desktop file |

The message names the output as its source names it; in the reverse direction, the connector `monitors.xml` names, or, for the global factor, the X11 side and its factor with no output.

Boundaries and hand-offs: sway lines a kanshi profile overrides are [DISP-010](DISP-010.md)'s; monitor splits are [DISP-017](DISP-017.md)'s and its neighbours'; mutter's fractional-scaling keys and a factor that disagrees with its record are [DISP-002](DISP-002.md)'s; the X11 bar measured on one monitor is [DISP-005](DISP-005.md)'s; a pinned `Xft.dpi` is DISP-021's and DISP-022's.

## Fix

Report-only. Give each session its own scale for the same monitor: an `output … scale` line or a kanshi profile for sway, and `scaling-factor`, a `monitors.xml` scale or `Xft.dpi` for the X11 session. Prefer integer sway scales on the outputs X11 programs use.

## Sources

- https://github.com/swaywm/sway (output scale, XWayland surfaces)
- https://gitlab.gnome.org/GNOME/gnome-flashback (`monitors.xml`, `scaling-factor`)
- https://git.sr.ht/~emersion/kanshi
