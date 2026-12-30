# DISP-022: X11 applications in sway inherit an Xft.dpi pinned for the X11 session

| | |
|---|---|
| Area | DISP |
| Sessions | sway (Wayland) |
| Releases | Regolith 3.5 (unstable session packages) |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

An `Xft.dpi` pinned for the X11 session that X11 applications in sway inherit while sway also upscales them. Four measured facts back the finding:

1. The sway session's resource loader (`/usr/lib/regolith/regolith-load-xwayland-resources`, run when XWayland starts) merges the home resource layers into XWayland's resource database after the settings daemon has published its own `Xft.dpi`, so the pinned value wins for X11 applications in sway.
2. `regolith-look refresh` in sway merges the layers once more.
3. In sway the settings daemon computes its published DPI with a window scale of 1, because nothing in that session serves the desktop's scaling interface.
4. sway renders X11 windows at scale 1 and then enlarges them by the output's scale.

X11 text therefore grows from the pinned DPI and again from the upscale.

## How it is detected

From files, when the sway session is installed and [XWL-004](XWL-004.md)'s loader test passes exactly as it stands: the loader is a regular file, the resolved `wm.xwayland.mode` is `force` (its default), and `xrdb` and `xrescat` are reachable for the sway session. Kind `doubled`, warning, sway session.

It reports when the pinned `Xft.dpi` is greater than 96 and some sway output has a scale greater than 1. The pin is read as [DISP-021](DISP-021.md) reads it (the home resource layers, each preprocessed on its own, the last plain-number line winning; system files and the look never count). The output scales come from:

- user `output NAME … scale S` lines of the sway configuration (shipped partials, the `*` criterion, split parts and values that are no positive finite number left out; `exec swaymsg … scale` is no output line);
- the outputs of the kanshi configuration and the files it includes, then regolith-displayd's saved profiles in `profiles/` of the kanshi folder (`kanshi.path`, else `~/.config/regolith3/kanshi`).

When a kanshi profile output scales an output a sway line scales too, kanshi's value wins, as in [DISP-010](DISP-010.md).

One finding per sway output whose scale is above 1, in reading order (sway files, the kanshi configuration, the saved profiles), each output named as its source names it (a saved profile names it by its description). The message carries the pinned value and the output with its scale. Evidence, in order: the pinned resource line with file and line (note: the kind word), then the scale line or profile entry.

Boundaries and hand-offs: when every output sits at scale 1 a pin is not reported here, as nothing is upscaled; application-class resources are [XWL-004](XWL-004.md)'s (`Xft` is not one); the text factor derived from the pin is [DISP-021](DISP-021.md)'s; sway lines kanshi overrides are [DISP-010](DISP-010.md)'s. Only the Debian and Ubuntu unstable session package ships the loader, so the check never reports on Fedora.

## Fix

Report-only. Keep the pinned `Xft.dpi` for the X11 session out of the layers the sway loader merges, or leave the sway outputs at scale 1 and let the DPI scale X11 applications alone.

## Sources

- https://github.com/regolith-linux/regolith-session (`regolith-load-xwayland-resources`, `regolith-look refresh`)
- https://gitlab.gnome.org/GNOME/gnome-settings-daemon (the XSETTINGS plugin's window scale)
- https://github.com/swaywm/sway (XWayland surfaces at scale 1)
