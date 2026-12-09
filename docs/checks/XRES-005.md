# XRES-005: Resource value has the wrong type

| | |
|---|---|
| Area | XRES |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | guided |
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

A key whose reader's variable is part of the key combination of a `bindsym` or `bindcode` line (`$ws1_key` in `bindsym $mod+$ws1_key ...`) in the same files has no type, whatever its default: it holds a key or modifier name, so `wm.workspace.01.key`, which defaults to the digit key `1`, takes `F13` as well. Whether the layout can type that key is KBD-002's question. Such a key's value written in double quotes (`wm.binding.ws_next: "x"`) is judged, though: X resources keep the quotes as part of the value, so the binding names the key `"x"`, which is no key. sway refuses the line (`Unknown key or button '"x"'`) and shows its swaynag at every login, and i3 cannot press the key. This is a warning for each session whose bindings press the key.

Some directives take more than their default's type: a key read into a variable that a `smart_gaps` line takes accepts `inverse_outer` as well (i3 and sway), and one that a `focus_follows_mouse` line takes accepts `always` in the sway session (i3 knows only yes and no, and reads anything else as no).

A key no `set_from_resource` line reads takes its type from the doctor's table of program keys (`data/xresources.toml`), in both sessions. The table holds the keys `/usr/share/regolith-ftue/regolith-init-term-profile` writes to the GNOME Terminal profile with `dconf write`: `gnome.terminal.use-transparent-background` and `gnome.terminal.audible-bell` accept exactly `true` or `false` (GVariant text, so no other spelling or letter case), and `gnome.terminal.background-transparency-percent` accepts digits. The look loader runs the script in both sessions when gnome-terminal is installed.

A value of the wrong type is a warning for each session whose readers expect the type. A catalogue key given an empty value is a warning for the i3 session only: i3 uses the empty value, sway falls back to the default.

## Fix

Reports the value and the expected form. Two kinds of value break the lines that read them, and neither `i3 -C` nor `sway -C` sees it, since both read every resource at its default (see [CFG-011](CFG-011.md)): an empty value i3 uses as it is, which leaves a directive such as the bar's `separator_symbol` or an `exec` without its argument, a configuration error that brings up i3's error bar at every login; and a value that is not a colour where a colour is expected, which makes sway reject the line that reads it (its swaynag shows at every login) and i3 drop the colour. For these, `regolith-doctor fix` offers to remove the line, so that the default applies: the empty value's default as sway already uses it, or the default colour. It does so only when the line is a plain `key: value` line on its own (not continued with a backslash) and no other line of the home's resource files sets the key, since removing the line would then let that one apply instead. For a key name written in quotes, `regolith-doctor fix` offers to remove the quotes, when the value stands on its line as written (not continued with a backslash). Guided: applied only after confirmation. Other values, and those lines, are left to you (`manual`).

## Sources

- https://github.com/regolith-linux/regolith-desktop/issues/283
- https://github.com/orgs/regolith-linux/discussions/711
- https://github.com/regolith-linux/regolith-ftue/blob/main/regolith-init-term-profile
