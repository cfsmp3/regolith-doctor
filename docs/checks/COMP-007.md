# COMP-007: Picom ignores or warns about configuration options

| | |
|---|---|
| Area | COMP |
| Sessions | i3 (X11) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

The installed binary determines whether an option is dropped, deprecated or
overridden.

## How it is detected

The report groups affected options by file and category and
points to their source lines, including settings read from included files.
[COMP-005](COMP-005.md) owns unreadable configurations and options that
prevent startup.

An ignored rule or a blur method that takes no effect earns a warning.
On picom 13, menu-opacity being dropped or an option being deprecated also
earns a warning. Deprecation and rules warnings can leave an on-screen
window that delays another start for about fifteen seconds. Other silent
removals are informational.

## Fix

Remove settings picom drops, migrate deprecated options and use rules supported by the installed build.

## Sources

- https://github.com/yshui/picom/blob/v13/src/options.c
