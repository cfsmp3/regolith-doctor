# DISP-016: Two workspace-to-output lines for one workspace

| | |
|---|---|
| Area | DISP |
| Sessions | i3 (X11), sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

Two `workspace <name> output …` lines for one workspace. i3 keeps the first line for a name and drops the later one whole; sway adds the later line's outputs as fallbacks after the earlier ones. The two also compare workspace names with different case rules.

## How it is detected

From files, for each installed session with a root configuration: the top-level `workspace <target> output …` lines of every file the session loads, in the order it reads them, the names read as [CFG-009](CFG-009.md) reads them (variables replaced, quoting undone, the session's resource values). `workspace … gaps` lines are not assignments. Only a later line in a home file (a user partial or a user root configuration) draws a finding; the earlier line may be a shipped one.

Each later line is compared with the earlier ones in reading order: when an earlier name is the same byte for byte, the later line draws `ignored` (i3) or `fallback` (sway), citing the earliest such line; otherwise, when an earlier name differs only in letter case, it draws `case`, citing the earliest such line. One finding per later line and session.

| Kind | Session | Severity | Meaning |
|---|---|---|---|
| `ignored` | i3 | warning | i3 discards the later line |
| `case` | i3 | warning | i3 compares assignment names without case and discards the later line as a repeat, but it opens workspaces by their exact name, so the earliest line serves only its own spelling and the other-cased workspace keeps no assignment |
| `fallback` | sway | info | sway tries the later line's outputs after the earlier lines' |
| `case` | sway | warning | sway compares names byte for byte: the two lines assign outputs to two different workspaces |

Evidence: the later line, then the earliest assignment line it clashes with.

## Fix

Report-only. Keep one assignment line per workspace, with its outputs in the order wanted, and spell the name the same way everywhere.

## Sources

- https://i3wm.org/docs/userguide.html#workspace_screen
- https://github.com/swaywm/sway/blob/990b23c0e584114c3694447344d6bbf44b2d748f/sway/sway.5.scd
