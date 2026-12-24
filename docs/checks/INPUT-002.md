# INPUT-002: Sway input settings overridden by regolith-inputd

| | |
|---|---|
| Area | INPUT |
| Sessions | sway |
| Releases | Regolith 3.5 |
| Needs | files only |
| Fix class | guided |
| Status | implemented |

## What it detects

A pointer, touchpad or keyboard repeat directive in the user's sway configuration asks for a different value from the one regolith-inputd applies.

## How it is detected

The doctor skips builtin sessions from Regolith 3.0 and 3.1 with reason `needs-3.2-session`.

The installed sway session needs a usable inputd service, wanted by the session target. INPUT-005 diagnoses a missing mirror. Inputd versions before 0.5.0 are covered by PKG-008. The doctor reads the user's sway root and the sway and common-wm partials, judging both single-line and block input directives against effective GSettings values. It compares type directives, individual device identifiers and wildcard directives with the properties each addressed device receives.

The report names every losing device type and the configuration and GNOME settings origins. A setting inputd leaves to the device, such as the default acceleration profile, is outside the comparison. Keyboard layouts are covered by KBD-003.
INPUT-007 handles touchscreen `map_to_output` and `map_to_region` directives.

## Fix

When the requested value can be represented exactly in GNOME settings, the doctor gives a command and its undo. Locked keys or a profile with no writable first database prevent the fix. The doctor leaves the configuration files alone.

## Sources

- https://github.com/regolith-linux/regolith-inputd/tree/v0.6.1
- https://man.archlinux.org/man/sway-input.5
