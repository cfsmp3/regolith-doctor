# DISP-002: DPI and scaling settings disagree

| | |
|---|---|
| Area | DISP |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

Text scaling that snaps back at the next login, a scaling factor that the session never reads, and scaling values that are silently ignored. Text and widgets end up with mixed sizes.

## How it is detected

From files in the home directory (see [the settings model](../architecture.md#gsettings)); nothing is reported without one. For each installed session:

- **warning:** `~/.local/state/regolith/xft-dpi-text-scaling-factor` holds a number (the factor the session derived from `Xft.dpi` at the last login), the effective `org.gnome.desktop.interface` `text-scaling-factor` comes from the user's writable database, and the two differ (a squared difference of 1e-12 or more). As long as `Xft.dpi` stays set, the next login restores the recorded value. Evidence: the user's database, then the recorded file.
- **info**, sway only: the user's database sets `scaling-factor` to a non-zero value, which the sway session does not read; sway scales outputs itself.
- **warning:** the user's database holds a value for `text-scaling-factor` or `scaling-factor` that does not count because it is invalid for the key.
- **info**, per installed session: the user's database sets `/org/gnome/mutter/experimental-features` (read as it stands; mutter's schema need not be installed) to a list holding `x11-randr-fractional-scaling` or `scale-monitor-framebuffer`, GNOME's fractional scaling, which belongs to mutter: neither session runs mutter. The message names what scales instead: `Xft.dpi` (or `text-scaling-factor`) in i3, the output scale in sway.

Sessions with the same finding share it. Comparing the loaded `Xft.dpi` with the scales the monitors need is a matter for the running session; see DISP-005.

[DISP-021](DISP-021.md) covers recorded text factors that still apply in sway, and [DISP-024](DISP-024.md) compares display scales across sessions.

## Fix

The doctor reports which value takes effect. Report-only: nothing is changed.

## Sources

- https://github.com/orgs/regolith-linux/discussions/722
- https://github.com/regolith-linux/regolith-desktop/issues/534
- https://github.com/regolith-linux/regolith-desktop/issues/491
- https://github.com/regolith-linux/regolith-desktop/issues/417
- https://github.com/regolith-linux/regolith-gnome-flashback/issues/2
