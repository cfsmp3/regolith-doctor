# XRES-005: Resource value has the wrong type

| | |
|---|---|
| Area | XRES |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

Values of the wrong kind for keys the window manager configuration reads, such as `wm.gaps.inner.size: 10px` or `wm.client.focused.color.border: red`, and keys given an empty value, which the two sessions read differently.

## How it is detected

The check runs when `regolith-session-common` is installed and there is a home directory, on the definitions of the home's resource files as each session reads them. A catalogue key's type comes from the defaults of its `set_from_resource` readers in that session, and only when every default agrees:

| Type | Defaults | Accepted values |
|---|---|---|
| colour | `#` and 6 hexadecimal digits, quoted or not | `#` and 6 or 8 hexadecimal digits, quoted or not |
| integer | digits | digits |
| boolean | `yes`, `no`, `true`, `false`, `on` or `off` | one of those, in any letter case |

A value of the wrong type is a warning for each session whose readers expect the type. A catalogue key given an empty value is a warning for the i3 session only: i3 uses the empty value, sway falls back to the default.

## Fix

Reports the value and the expected form. Report-only: the doctor changes nothing.

## Sources

- https://github.com/regolith-linux/regolith-desktop/issues/283
