# INPUT-004: Input setting only applies in one session

| | |
|---|---|
| Area | INPUT |
| Sessions | i3 (X11), sway |
| Releases | Regolith 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A pointer or key-repeat command reaches only Xwayland in sway, or a touchpad key has been changed that inputd applies in sway and GNOME Flashback does not apply in i3.

## How it is detected

With both sessions installed, the doctor checks the user configuration sway loads for xinput, xset pointer or repeat commands, synclient and syndaemon. It also compares the effective values of tap-and-drag, tap-and-drag-lock and middle-click-emulation with their schema defaults while the sway mirror is active; a builtin sway session from Regolith 3.0 or 3.1 gets only the command findings. The finding names the session where the setting has no effect.

## Fix

For command findings, use the corresponding GNOME setting or sway input directive named in the advice. For a touchpad key only inputd applies, the difference between sessions is reported for reference. No files are changed.

## Sources

- https://github.com/regolith-linux/regolith-inputd/tree/v0.6.1
- https://gitlab.gnome.org/GNOME/gnome-flashback
