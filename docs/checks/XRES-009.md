# XRES-009: Loaded resources differ from the files

| | |
|---|---|
| Area | XRES |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.5 |
| Needs | a running session, or a snapshot of one (`--snapshot`) |
| Fix class | guided (a command to run in the session) |
| Status | implemented |

## What it detects

The resource database of the running session does not hold what the user's Xresources file says, usually because the file was edited and not loaded again.

## How it is detected

The only file compared is `~/.config/regolith3/Xresources`, and only its literal resource lines: a line holding `name: value` (the value may be empty). The check is silent when the file does not exist, and when any line of it has `#` as its first non-blank character, since preprocessor lines make the literal view unreliable. A line whose name holds a character other than ASCII letters, digits, `.`, `_` and `-` never produces a finding (the two sessions' stores keep such names differently), and neither does a line whose value ends with an odd number of backslashes, nor the lines it continues into.

The loaded database is, on **i3**, the `RESOURCE_MANAGER` property of the X11 root window, one `name:\tvalue` per line; on **sway**, the trawl daemon's `Query("")` on the session bus, one `name :\tvalue` per line, sorted by name. In both, a line's value starts after the first colon and the blanks that follow it.

One warning per literal line whose name the loaded database does not have, or whose value there differs; values are compared with surrounding blanks trimmed. A name set on more than one line is judged on its last line only: the session's database keeps the last value, as `xrdb` does, so the earlier lines are replaced, not unloaded. The evidence is the file and the line, then the resource probe (`x11.resources` or `trawl.resources`) with the loaded value (`loaded: …`) or `not loaded`, then each earlier line of the same name, noting that the last line replaces it.

## Fix

Run `regolith-look refresh` in the session, which loads the resource files again. The doctor prints the command as a manual item (it has no undo command) and does not run it. Guided.

## Sources

- https://github.com/regolith-linux/regolith-desktop/issues/95
