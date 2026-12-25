# EXIT-001: An end-session request has no dialog to confirm it

| | |
|---|---|
| Area | EXIT |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A binding, desktop entry, accelerator or installed updater can request an end-session dialog that the session cannot show.

## How it is detected

This error uses the effective bindings and launchers, armed inputd accelerators and installed requesters. In sway it checks whether powerd is runnable and carries the dialog implementation. In i3 it reads Flashback's effective end-session-dialog setting when the session requires Flashback.

## Fix

Restore a runnable powerd build with dialog support on sway. On i3, restore the effective Flashback setting to true.

## Sources

- https://github.com/regolith-linux/regolith-powerd
- https://gitlab.gnome.org/GNOME/gnome-flashback
- https://gitlab.gnome.org/GNOME/gnome-session
