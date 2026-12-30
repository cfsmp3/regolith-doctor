# COMP-006: Picom aborts when the screen locks

| | |
|---|---|
| Area | COMP |
| Sessions | i3 (X11) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

Picom upstream releases 12.5 and later are affected when the configuration
enables both unredir-if-possible and vsync. The compositor may restart each
time the lock screen opens, which can appear as flicker.

## How it is detected

The version is read
from the package database because the abort has no distinguishing binary
marker. If [COMP-005](COMP-005.md) finds that a start would fail, there is no
running compositor to diagnose here.

The report gives the i3 start and both winning setting locations. A home
file takes precedence over look attribution. For a packaged configuration,
disable unredir-if-possible in a home file and select it through the init's
usual override path or the direct command's --config option.

[COMP-004](COMP-004.md) covers service health and restarts. Move the lock
abort to [PKG-008](PKG-008.md) when a picom release with the fix can be
identified.

## Fix

Set unredir-if-possible to false. Preserve other settings when moving the configuration into the home.

## Sources

- https://github.com/regolith-linux/regolith-compositor-picom-glx/pull/24
