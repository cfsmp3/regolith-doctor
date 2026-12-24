# INPUT-008: Trackball settings have limited effect or override sway configuration

| | |
|---|---|
| Area | INPUT |
| Sessions | i3, sway |
| Releases | Regolith 3.0 and later |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

Some installed mirrors leave trackball keys unapplied or only use them for devices with a matching name. Inputd can also replace a user's sway trackball directives.

## How it is detected

The doctor compares the profile's effective values with installed schema defaults. On X11 it distinguishes unsupported settings from settings Flashback applies to pointers named like trackballs. When inputd has the trackball handler, the doctor looks for sway directives its per-device commands supersede. A device directive counts when its identifier has sway's `vendor:product:name` form, which sway writes with the vendor and product ids in decimal, and its name contains trackball, ignoring ASCII case. An acceleration directive is judged when the trackball profile or the inherited mouse profile makes inputd send one. Builtin sway sessions from Regolith 3.0 and 3.1 are skipped.

## Fix

Review the GNOME trackball key named in the finding.

## Sources

- https://github.com/regolith-linux/regolith-inputd
- https://github.com/regolith-linux/gnome-flashback
- https://github.com/regolith-linux/sway-regolith/blob/58fcde371438fd044b674e0c94a45fd0259a3271/sway/input/input-manager.c#L89
