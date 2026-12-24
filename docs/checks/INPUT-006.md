# INPUT-006: Tablet settings have no effect in a session

| | |
|---|---|
| Area | INPUT |
| Sessions | i3, sway |
| Releases | Regolith 3.0 and later |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A tablet, stylus or pad has settings the session's installed mirror cannot apply. Each device path and session gets its own warning listing the ignored keys.

## How it is detected

The doctor resolves the settings and locks from the dconf profile against the installed schemas. It identifies the Flashback fork and the regolith-inputd tablet and touchscreen handlers from distinctive strings in their binaries. Stock Flashback leaves the pen on the whole desktop. The fork handles tablet and stylus settings, with exceptions for eraser button settings and pad actions. Its pad keybindings depend on the X11 wacom driver. Inputd with a tablet handler applies tablet settings. Stylus and pad settings still need another session. Builtin sway sessions from Regolith 3.0 and 3.1 are skipped.

## Fix

Use a session and device driver that apply the settings you need.

## Sources

- https://github.com/regolith-linux/regolith-inputd
- https://github.com/regolith-linux/gnome-flashback
