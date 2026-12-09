# XRES-001: Unknown or misspelled resource key

| | |
|---|---|
| Area | XRES |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | guided |
| Status | implemented |

## What it detects

A key set in the home's resource files that nothing installed reads, for example a typo such as `wm.gaps.innner.size`, or a key that only the partial of a removed package used to read. The setting is silently ignored.

## How it is detected

The check runs when dpkg's status file says `regolith-session-common` is installed and there is a home directory. It reads the definitions of `~/.Xresources`, `~/.config/regolith3/Xresources` and the files they include from inside the home, as the i3 session's preprocessor and xrdb read them.

A key is judged when it is a plain dotted name whose first component is `wm`, `regolith`, `gtk`, `gnome`, `ilia`, `sway`, `rofi` or `gtklock`, or an old name of the rename table whose new names all have such a first component (`i3-wm.<rest>`). Loose patterns, `i3xrocks.*` (each bar blocklet reads its own keys) and the resources of other programs (`URxvt*`, `XTerm*`, `Xft.*`, `Xcursor.*`) are not judged.

A key is known when the installed configuration reads it with `set_from_resource` (the key catalogue of either session, see [cli.md](../cli.md#keys)), when a look folder present on the system defines it (every folder of `/usr/share/regolith-look` and `~/.config/regolith3/looks`, includes followed), when it is in the doctor's table of keys that programs read (`data/xresources.toml`), or when it is an old name of the rename table that XRES-002 reports: a rename into two keys always, a rename into one key only when that key is known. So `i3-wm.gaps.innner.size`, whose new name `wm.gaps.innner.size` nothing reads, is unknown here, not renamed. Every other judged key is a warning, at its defining line.

When exactly one key that something reads is at the smallest edit distance (Levenshtein, in characters) from the unknown key, and that distance is at most 2, the finding suggests it. For an old name with one new name, the distance is also taken from the new name, so the suggestion fixes the prefix and the spelling in one rename. Old names of the rename table are never suggested.

## Fix

With a suggestion, `regolith-doctor fix` asks whether to rename the key on its line to the suggested one; only the key's bytes change. Guided: applied only after confirmation. The rename is offered only when the file does not set the suggested key already and the line reads `key: value` literally (not through a macro or a continued line); otherwise, and without a suggestion, the finding is left to the user (`manual`).

On an rpm system, `wm.program.1` to `wm.program.3` are read by the partial of regolith-wm-user-programs. While that package is not installed, the advice for those keys is to install it (`sudo dnf install regolith-wm-user-programs`) instead of removing the line, unless the enabled Regolith repositories are known not to offer it (see BAR-002 for how the doctor reads what they offer). When the value names a Debian-only program that CFG-016 recognises and that does not resolve on the system, such as `/usr/lib/policykit-1-gnome/polkit-gnome-authentication-agent-1` or `x-terminal-emulator`, the advice also asks to replace it with its Fedora equivalent, in the words of CFG-016's advice. On Debian and Ubuntu the advice is unchanged.

## Sources

- https://github.com/regolith-linux/regolith-desktop/issues/469
- https://github.com/regolith-linux/regolith-desktop/issues/408
- https://github.com/regolith-linux/regolith-desktop/issues/295
- https://github.com/regolith-linux/regolith-desktop/issues/72
