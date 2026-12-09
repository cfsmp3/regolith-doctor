# XRES-004: Resource file the preprocessor or parser mangles

| | |
|---|---|
| Area | XRES |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | auto |
| Status | implemented |

## What it detects

Lines of the home's resource files that the C preprocessor or a session's parser reads differently from what they say. Both sessions run every resource file through GCC's `cpp` (the i3 session with `-P`, through xrdb; the sway session without it, through trawld) and then read the lines with their own grammar.

## How it is detected

The check runs when `regolith-session-common` is installed and there is a home directory, on `~/.Xresources`, `~/.config/regolith3/Xresources` and the files they include from inside the home. Each case is a warning, at the line it is about, for the sessions in which it happens, except the two forms of a comment written with `#` (marked *info*), which lose only what their author meant to leave out:

| Case | Sessions |
|---|---|
| A line whose first token is `#` and that is no directive (`# my settings`): the line is dropped; *info* | i3, sway |
| A comment marker inside a value: `//`, or a `/* */` comment that spans lines | i3, sway |
| An include target starting with `~/` or `$HOME/`, which the preprocessor does not expand | i3, sway |
| Any other include target that does not exist: the preprocessor stops, and nothing after the line loads | i3, sway |
| A macro (GCC's `unix` and `linux` too) changing a line of a key Regolith reads (see below); the finding gives the resulting text | i3, sway |
| A line without `:`, which sets nothing; *info* when it starts with `#` (`## gaps`, which the preprocessor passes on since `##` is no directive marker) | i3, sway |
| A line of a key Regolith reads continued with `\`: sway reads the continued text as a line of its own | sway |
| Text after a comment spanning lines inside a value: a line of its own for sway | sway |
| Preprocessed text that is not valid UTF-8: sway drops every setting of the file | sway |
| An entry whose name sway's key rule (`[A-Za-z0-9._-]+`) rejects while i3 uses it for a key Regolith reads (see below) | sway |

A key Regolith reads is a plain name whose first component is one XRES-001 judges (`wm`, `regolith`, `gtk`, `gnome`, `ilia`, `sway`, `rofi`, `gtklock`) or that something installed reads (one XRES-001 counts as known), or a pattern that is the entry in effect for such a known key in the i3 session: the entry the resource manager returns for it, not one that a closer entry (a look's `wm.client.focused.color.background` for `*.background`) overrides. The macro, continuation and key-rule cases leave out the lines of every other key, which change nothing Regolith does: a terminal colour scheme written with macros, app-wide keys such as `*.foreground` or `URxvt.font`, an XTerm translation table continued over several lines. A continued line whose first line holds no `:` is judged all the same.

## Fix

`regolith-doctor fix` makes three repairs itself, each changing only the bytes it is about. Auto: applied without asking, with a backup and undo.

- A `#` line that is no directive, when `#` is the first non-blank character of the line: the `#` becomes `!`.
- An include target starting with `~/` or `$HOME/`: the `~` or `$HOME` becomes the home directory as given with `--home` (or `$HOME`). When the file it names does not exist either, the next run reports the missing target.
- A line continued with `\`: every backslash of the line and the line break after it are removed, joining the lines; blanks stay.

Everything else is left to the user (`manual`). A repaired line can reveal a key that then shows up as unknown (XRES-001) or renamed (XRES-002) on the next run.

## Sources

- https://github.com/regolith-linux/regolith-desktop/issues/819
- https://github.com/regolith-linux/website/issues/155
- https://github.com/regolith-linux/regolith-desktop/issues/99
- https://github.com/regolith-linux/regolith-desktop/issues/101
