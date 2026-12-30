# COMP-005: Picom refuses to start with its configuration

| | |
|---|---|
| Area | COMP |
| Sessions | i3 (X11) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

Each picom command in the i3 configuration is checked against the file it
actually uses.

## How it is detected

The doctor reads the installed binary for behavior markers
and uses a matching configuration reader, without launching the compositor.

Separate errors identify a file picom cannot read, an absent or invalid
backend, a rejected option, and an invalid condition. The start, deciding
locations and installed package appear in the evidence. A command-line
backend overrides the setting from the file. If the build requires an
explicit backend, the init cannot fall back to software rendering because
its diagnostics probe fails before it can query the renderer.

[COMP-001](COMP-001.md) handles renderer compatibility.
[COMP-002](COMP-002.md) handles compositor launchers in distribution autostart,
and [COMP-003](COMP-003.md) handles unused configuration files.
[XRES-006](XRES-006.md) handles missing paths into another user's home.

## Fix

Review the deciding lines and correct the file or the start command. If a configuration has no backend, use one supported by the installed picom.

## Sources

- https://github.com/yshui/picom/blob/v12.5/src/options.c
