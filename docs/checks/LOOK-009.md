# LOOK-009: Inputd overrides a sway seat cursor

| | |
|---|---|
| Area | LOOK |
| Sessions | sway (Wayland) |
| Releases | Regolith 3.5 and later |
| Needs | files only |
| Fix class | guided |
| Status | implemented |

## What it detects

A user's seat cursor differs from GNOME's theme or size. regolith-inputd restores GNOME's choice on startup, when either setting changes and shortly after sway reloads.

## How it is detected

The doctor checks the inputd unit and looks for cursor support in its program. It compares user-owned seat directives, including block settings, to the sway session's effective GNOME values. A seat directive without a size uses 24.

## Fix

Run the suggested GSettings command in the session. It sets the theme and, when the directive supplies a different size, sets the size as well. The undo restores the user's previous overrides. A locked key prevents the command.

## Sources

- [Regolith inputd](https://github.com/regolith-linux/regolith-inputd)
- [GSettings model](../architecture.md#gsettings)
