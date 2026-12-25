# DISP-014: The output words primary and nonprimary resolve to no output

| | |
|---|---|
| Area | DISP |
| Sessions | i3 (X11), sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

The words `primary` and `nonprimary` in output position of a `workspace … output`, `move … output` or `focus output` line, where sway resolves them to nothing: a workspace line drops to its remaining outputs, or to wherever sway puts the workspace, and a `move` or `focus` command has no effect.

## How it is detected

From files. The lines are the ones [DISP-013](DISP-013.md) reads (home files only, once per session that loads them, read as [CFG-009](CFG-009.md) reads its targets); lines inside `bar { }` blocks are the bar check's and never judged.

**i3 is always quiet.** In the X11 session GNOME Flashback's monitor manager always keeps exactly one RandR primary output (a stored configuration without exactly one primary is refused as a whole, and the default choice always marks one), so both words always resolve.

**sway** is judged by its binary, never by a version: builds whose `/usr/bin/sway` holds the bytes `Expected 'output <name> primary on|off'` know a `primary` output keyword, other builds do not. With no `/usr/bin/sway`, the sway session is not judged.

| Kind | When | Evidence |
|---|---|---|
| `no-primary` | the binary lacks the marker: `primary` and `nonprimary` name no output | the line; `/usr/bin/sway`, noting that the marker is missing |
| `primary-unset` | the binary holds the marker, the line uses `primary`, and no file sway loads (shipped files included) has an `output <name-or-identifier> primary on` line, so no output is primary. An `output * primary on` line does not count: sway rejects it | the line; `/usr/bin/sway`, noting the marker; each `output * primary on` line |

With the marker, `nonprimary` is quiet: with no primary output every enabled output counts as non-primary. One finding per line and kind. A line that [DISP-003](DISP-003.md) reports for the same session in the same run (with a running session or `--snapshot`) is left to it. Only the line form of `output … primary on` is read, not an `output <name> { … }` block.

## Fix

Report-only. Name the output itself in the sway session's folder (`~/.config/regolith3/sway/config.d`), or, on a sway that knows the keyword, mark one output primary with `output <name> primary on`.

## Sources

- https://github.com/regolith-linux/sway-regolith/blob/34ab851ebbde181eada5f248ee1d02733adb52f4/debian/patches/34-primary-output.patch
- https://gitlab.gnome.org/GNOME/gnome-flashback
