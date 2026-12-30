# DISP-005: The bar's scale depends on which monitor was measured at login

| | |
|---|---|
| Area | DISP |
| Sessions | i3 (X11) |
| Releases | Regolith 3.5 |
| Needs | a running session, or a snapshot of one (`--snapshot`) |
| Fix class | report-only |
| Status | implemented |

## What it detects

On a desk with monitors of different pixel density, such as a 4K laptop panel next to a 1080p monitor, the i3 bar is far too large on one monitor or tiny on the other, and which one happens can change from one login to the next. Making the bar's font smaller does not shrink its tray icons.

When the user's own files pin no `Xft.dpi`, the scale the bar starts with is settled once, at login, from a single monitor: GNOME Flashback computes its automatic UI scale for the primary monitor (the laptop panel when no other output is primary) and publishes the matching `Xft.dpi` into the session's resources; when nothing publishes `Xft.dpi` at all, the bar takes the X screen's own DPI, which the X server fixed when it started.

## How it is detected

From the X11 screen probe (`x11.screen`: the screen's size in pixels and millimetres and its RANDR monitors), the loaded resources (`x11.resources`), the i3 session's resource files (what `keys --session i3 Xft.dpi` resolves) and the settings model. Nothing is reported unless the i3 session is installed, the screen probe lists at least two active monitors with a physical width and height (monitors of 0 mm are left out), the loaded resources are known, and the resource files set no `Xft.dpi`. Then:

- **The session publishes a DPI**: the loaded resources hold `Xft.dpi` and the effective `org.gnome.desktop.interface` `scaling-factor` of the i3 session is 0 (a non-zero factor wins over the automatic scale; without the schema this case does not apply). Each monitor's automatic scale is computed as GNOME Flashback 3.58 does: 1 below 1200 pixels high; 1 for a monitor whose name starts with `HDMI` (any letter case) narrower than 3656 pixels; 1 when its size in millimetres is an aspect ratio (1600×900, 1600×1000, 160×90, 160×100, 16×9 or 16×10); otherwise 2 when both `width / (width_mm / 25.4)` and `height / (height_mm / 25.4)` exceed 192; else 1. A warning when the monitors' scales are not all the same. The message gives the loaded `Xft.dpi`, each monitor with its scale, the monitor that is primary now, and the `Xft.dpi` to pin for each scale (96 per unit of scale).
- **Nothing publishes a DPI**: the loaded resources hold no `Xft.dpi`, so the bar follows the screen's DPI, `height × 25.4 / height_mm` of the X screen truncated to a whole number, as i3 computes it; each monitor's DPI is computed the same way from its own height. A DPI *scales* from 120 on, where i3 starts doubling its logical pixels (DPI / 96 ≥ 1.25). A warning when the screen's class differs from a monitor's. The message gives the screen's DPI and each monitor's DPI with its class.

The evidence is the screen probe, then the resources probe, and when the session publishes a DPI, where the effective `scaling-factor` comes from.

Only the X11 session is judged: sway computes a scale for each output and its bar follows the output it is drawn on, so nothing there depends on which monitor was measured first.

[DISP-024](DISP-024.md) compares the display scales saved for the two sessions and reports X11 window blur from fractional or mixed scales in sway.

## Fix

The doctor names the monitors and their scales. Pinning `Xft.dpi` in `~/.config/regolith3/Xresources` (96 per unit of scale) makes the bar's scale the same at every login. Report-only: nothing is changed.

## Sources

- https://github.com/orgs/regolith-linux/discussions/722
- https://github.com/regolith-linux/regolith-desktop/issues/900
