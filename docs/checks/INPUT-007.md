# INPUT-007: Touchscreen mapping differs from the session configuration

| | |
|---|---|
| Area | INPUT |
| Sessions | i3, sway |
| Releases | Regolith 3.0 and later |
| Needs | files only |
| Fix class | report-only, guided when inputd overrides a sway directive |
| Status | implemented |

## What it detects

A saved touchscreen mapping has no effect in a session, or a user's sway mapping is superseded by another mapping.

## How it is detected

The doctor reads effective touchscreen output values and checks the installed mirror's capabilities. Stock Flashback handles three monitor fields. The fork and the inputd touchscreen handler also accept a fourth field for identical monitors. When inputd handles touchscreens, the doctor compares mapped paths with user mapping directives including exact device identifiers, `type:touch`, and `*`. Sway writes the vendor and product ids of a device identifier in decimal, so the doctor converts them to the four-digit hexadecimal `vendor:product` of the GNOME touchscreen path. Renderer evidence identifies the directive, the setting and the marker in the relevant binary. Builtin sway sessions from Regolith 3.0 and 3.1 are skipped.

For a configured touchscreen whose GNOME output is automatic, the doctor checks what the last valid sway directive for the exact device identifier sets. An earlier user directive is reported if it selects the other mapping mode. The comparison includes `input` blocks and follows the configuration's include order, even when the final directive is in a system or shipped file. Evidence gives both source locations and the effective automatic setting.

## Fix

For a sway directive overridden by inputd, the doctor offers a reset and undo for each affected output when all of them are writable user settings. Resetting also removes those touchscreen mappings in X11.

For a directive superseded within sway, keep the directive for the mapping mode you want.

## Sources

- https://github.com/regolith-linux/regolith-inputd
- https://github.com/regolith-linux/gnome-flashback
- https://github.com/regolith-linux/sway-regolith/blob/58fcde371438fd044b674e0c94a45fd0259a3271/sway/config/input.c#L154-L166
