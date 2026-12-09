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

It also judges the GNOME Terminal keys that Regolith's terminal profile script hands to `dconf write` as they stand, such as `gnome.terminal.use-transparent-background: yes`. dconf takes only `true` or `false` there: the write fails, `regolith-look refresh` prints `error: 0-3:unknown keyword` with dconf's usage text, and the setting never reaches the terminal.

## How it is detected

The check runs when `regolith-session-common` is installed and there is a home directory, on the definitions of the home's resource files as each session reads them. A catalogue key's type comes from the defaults of its `set_from_resource` readers in that session, and only when every default agrees:

| Type | Defaults | Accepted values |
|---|---|---|
| colour | `#` and 6 hexadecimal digits, quoted or not | `#` and 6 or 8 hexadecimal digits, quoted or not |
| integer | digits | digits |
| boolean | `yes`, `no`, `true`, `false`, `on` or `off` | one of those, in any letter case |

A key whose reader's variable is part of the key combination of a `bindsym` or `bindcode` line (`$ws1_key` in `bindsym $mod+$ws1_key ...`) in the same files has no type, whatever its default: it holds a key or modifier name, so `wm.workspace.01.key`, which defaults to the digit key `1`, takes `F13` as well. Whether the layout can type that key is KBD-002's question.

Some directives take more than their default's type: a key read into a variable that a `smart_gaps` line takes accepts `inverse_outer` as well (i3 and sway), and one that a `focus_follows_mouse` line takes accepts `always` in the sway session (i3 knows only yes and no, and reads anything else as no).

A key no `set_from_resource` line reads takes its type from the doctor's table of program keys (`data/xresources.toml`), in both sessions. The table holds the keys `/usr/share/regolith-ftue/regolith-init-term-profile` writes to the GNOME Terminal profile with `dconf write`: `gnome.terminal.use-transparent-background` and `gnome.terminal.audible-bell` accept exactly `true` or `false` (GVariant text, so no other spelling or letter case), and `gnome.terminal.background-transparency-percent` accepts digits. The look loader runs the script in both sessions when gnome-terminal is installed.

A value of the wrong type is a warning for each session whose readers expect the type. A catalogue key given an empty value is a warning for the i3 session only: i3 uses the empty value, sway falls back to the default.

## Fix

Reports the value and the expected form. Report-only: the doctor changes nothing.

## Sources

- https://github.com/regolith-linux/regolith-desktop/issues/283
- https://github.com/orgs/regolith-linux/discussions/711
- https://github.com/regolith-linux/regolith-ftue/blob/main/regolith-init-term-profile
