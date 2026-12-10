# DISP-003: Workspace-to-output rules name outputs that do not exist

| | |
|---|---|
| Area | DISP |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.5 |
| Needs | a running session, or a snapshot of one (`--snapshot`) |
| Fix class | report-only |
| Status | implemented |

## What it detects

`workspace N output X` lines name outputs that are not connected or not in use, so the workspaces pile up on one screen.

## How it is detected

The doctor reads the `workspace <name> output <output>…` lines of the running configuration and compares their output words with the outputs the window manager reports (`GET_OUTPUTS`). A line none of whose output words resolves is one warning, at the file and line.

- **i3**: the lines come from the variable-replaced contents of every file i3 loaded, at the loaded file's path and line. i3 leaves out of that list every included file whose parse reported an error (a duplicate binding counts as one), although what such a file sets is in effect; so the doctor also follows the `include` lines from the root as i3 reads them and takes the lines of the files they name that i3 does not list, read from disk as they are now, with the variables known so far replaced as i3 reads them: a `set` value is the rest of the line as written, quotes included, and a `set_from_resource` name takes the loaded resource or its default. A line with a word that still holds `$` is left out. A word resolves when it equals, in any letter case, the name of an active output, or it is `primary` and an active output is primary, or `nonprimary` and an active output is not primary.
- **sway** reports only its root configuration's text, so the lines come from that text and from the files its `include` lines name, read from disk as they are now (the include rules are those of CFG-015). Variables are resolved as sway's parser reads them: `set` assignments in reading order, and a `set_from_resource` name taking its stated default. A word resolves when it is `*`, or equals, in any letter case, the name of an active output or its identifier (make, model and serial joined with single spaces).

Lines ending in a backslash continue on the next line; quoted words are read without their quotes.

## Fix

The doctor names the rule and the active outputs. Report-only: nothing is changed.

## Sources

- https://github.com/regolith-linux/regolith-desktop/issues/605
