# INPUT-005: A session does not apply GNOME input settings

| | |
|---|---|
| Area | INPUT |
| Sessions | i3 (X11), sway |
| Releases | Regolith 3.5 |
| Needs | files only |
| Fix class | guided or report-only |
| Status | implemented |

## What it detects

An installed session has no active mirror to apply GNOME pointer settings.

## How it is detected

The doctor skips a builtin sway session from Regolith 3.0 or 3.1 with reason `needs-3.2-session`; there the sway configuration starts regolith-inputd, without the user unit. A builtin i3 session is checked as below.

For sway, the doctor checks the installed package, the first inputd service entry in systemd's user-unit search order, and the session target's wants entries and drop-ins. The first problem decides the report. An older installed inputd is handled by PKG-008.

For i3, the doctor checks whether the session requires gnome-flashback and whether the effective Flashback input-settings key is false. It reports each cause and shows where the setting was made, including any lock.

## Fix

The doctor offers a reset for a disabling value in the user's own settings database and an unmask command for a mask in the user's unit directory. Other problems report the deciding path so the administrator can restore the mirror.

## Sources

- https://github.com/regolith-linux/regolith-inputd/tree/v0.6.1
- https://gitlab.gnome.org/GNOME/gnome-flashback
- https://www.freedesktop.org/software/systemd/man/latest/systemd.unit.html
