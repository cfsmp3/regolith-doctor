# COMP-008: Picom configuration differs across Regolith targets

| | |
|---|---|
| Area | COMP |
| Sessions | i3 (X11) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

The doctor checks home configurations in use, including files drawn in
through includes, against the builds shipped for other Regolith targets.

## How it is detected

Each build has its own expectations for includes, backends, options and
rules. The check carries the i3 command-line backend into the comparison
and gives the reasons and source locations under each affected build.

[COMP-005](COMP-005.md) owns refusals on the current build.
[COMP-003](COMP-003.md) owns unused files. The comparison is limited to
the i3 session and to configurations in the user's home.

## Fix

Use a file compatible with the destination build or keep separate configurations for incompatible targets.

## Sources

- https://github.com/yshui/picom/releases
