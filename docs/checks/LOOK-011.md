# LOOK-011: Cursor environment settings differ from GNOME's choice

| | |
|---|---|
| Area | LOOK |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.5 and later |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

An effective `XCURSOR_THEME` or `XCURSOR_SIZE` differs from GNOME's choice, or sway overwrites a differing value for the programs it starts.

## How it is detected

The session and window-manager scopes each supply their final assignments and their sources. X11 sizes use the scale rule in LOOK-010. On sway the session-wide value can reach activated services, while sway supplies its own size and supplies its own theme when a seat theme is set.

## Fix

Review the reported assignment if you want programs to use GNOME's cursor settings consistently.

## Sources

- [Session environment overrides](SES-002.md)
- [Cursor resource scaling](LOOK-010.md)
