# DISP-023: Toolkit scale variables set where both sessions read them

| | |
|---|---|
| Area | DISP |
| Sessions | i3 (X11), sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

Toolkit scale variables set for the X11 session in a place the sway session reads too. In sway every output already has a scale, and applications multiply the variable with it. Measured in sway:

- `GDK_SCALE` above 1: under Wayland neither GTK 3 nor GTK 4 honours it; a GTK application through XWayland multiplies its window by it, and the output's upscale grows the window further.
- `GDK_DPI_SCALE` above 1: GTK 3 scales its text by it on both backends, on top of the output's scale; GTK 4 disregards it.
- `QT_SCALE_FACTOR` above 1: Qt 5 and Qt 6 scale their whole interface by it, on top of the output's scale.
- `QT_SCREEN_SCALE_FACTORS`: `name=factor` entries separated by `;` (a value using `,` matches nothing), or one bare factor for every screen. Names are compared with the outputs of the session the application runs in; under sway, XWayland applications see the sway names too. A matched factor above 1 scales the whole interface under Qt 6 and the device pixel ratio under Qt 5.
- `QT_FONT_DPI` above 96: Qt 5 grows its text by the value over 96, Qt 6 its whole interface.
- `ELM_SCALE` above 1: EFL multiplies its whole interface by it.
- `-Dsun.java2d.uiScale=` above 1 in `_JAVA_OPTIONS` or `JDK_JAVA_OPTIONS`: Java only runs through XWayland in sway, so its window is multiplied first and upscaled afterwards.

`QT_AUTO_SCREEN_SCALE_FACTOR=0` and `QT_ENABLE_HIGHDPI_SCALING=0` measure as inert in sway and are never reported.

## How it is detected

From files, when both sessions are installed. The environment is the session model [LNCH-001](LNCH-001.md) and [SES-002](SES-002.md) use (`environment.d`, `~/.profile` and the system profiles, `/etc/environment` and pam_env's defaults, and the model's other layers). A variable counts when both sessions get the same value from the same assignment, in a layer both read; a value from one session's `<wm>/env` file or from a session script is not reported.

Kinds, both warnings for both sessions:

| Kind | When |
|---|---|
| `both-sessions` | a covered variable whose value enlarges past the thresholds above; in sway, native Wayland applications compound it with the output's scale, except `GDK_SCALE`, which only reaches GTK applications under XWayland |
| `output-names` | a `QT_SCREEN_SCALE_FACTORS` entry above 1 whose name only one session's naming scheme produces, by [DISP-013](DISP-013.md)'s classification (a sway-shaped name such as `HDMI-A-1`, or an X driver's name such as `HDMI-1`): the factor misses in the other session. A value with both such an entry and an entry every scheme produces (`eDP-1`) reports `output-names` alone |

One finding per variable and assignment. The message states the variable's name and value and that both sessions read it. Evidence: the assignment's file and line (note: the kind word).

Boundaries and hand-offs: backend variables (`GDK_BACKEND`, `QT_QPA_PLATFORM` and their like) are [SES-002](SES-002.md)'s; `PATH` is [LNCH-001](LNCH-001.md)'s; output names only the other session produces, in the window manager's own lines, are [DISP-013](DISP-013.md)'s.

## Fix

Report-only. Move the variable into the X11 session's own file, `~/.config/regolith3/i3/env`, or scale sway's outputs instead.

## Sources

- https://gitlab.gnome.org/GNOME/gtk (`GDK_SCALE`, `GDK_DPI_SCALE`)
- https://github.com/qt/qtbase/blob/dev/src/gui/kernel/qhighdpiscaling.cpp
- https://git.enlightenment.org/enlightenment/efl (`ELM_SCALE`)
- https://openjdk.org (`sun.java2d.uiScale`)
