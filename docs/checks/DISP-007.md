# DISP-007: kanshi output criteria that are wildcard patterns

| | |
|---|---|
| Area | DISP |
| Sessions | sway (Wayland) |
| Releases | Regolith 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

From kanshi 1.8 on, an output criterion that is not a connector name is matched against each monitor's `make model serial` string with `fnmatch(3)`. A criterion holding `*`, `?` or `[` is then a pattern: a description saved byte for byte (regolith-displayd up to 0.6.0 does so) may match no monitor at all, so the profile never applies, or several monitors, and kanshi's wildcards only ever match one output.

## How it is detected

From files, with the run gate of [DISP-001](DISP-001.md): the sway session installed, `kanshi` or `regolith-displayd` installed, a home and a kanshi configuration (`~/.config/regolith3/kanshi/config`). The installed kanshi must be 1.8 or newer, or of unknown version (see DISP-001 for how the version is read), and the configuration must be one kanshi accepts: when DISP-001 reports any error, no profile applies and DISP-007 reports nothing.

One **warning** per criterion of a profile `output` or `...output` directive, or of a global `output` directive, as read after tokenizing, whose text holds a `*` or `?` that no backslash escapes, or a `[` that no backslash escapes and that a `]` closes (a `[` no `]` closes is literal, as in glibc). The lone `*` criterion is meant to match any output and is not reported; `$alias` references are not reported either (the global output that defines the alias is judged on its own criterion). The evidence is the criterion's file and line.

## Fix

Report-only: name one monitor exactly, by its connector name or its make, model and serial, or escape the pattern bytes with a backslash (`"Dell\\*"` in the file reaches kanshi as `Dell\*`, a literal `*`).

## Sources

- https://gitlab.freedesktop.org/emersion/kanshi/-/commit/72d7979b7e88ba5fedfb30426c8b717eadfff127
- https://github.com/regolith-linux/regolith-displayd/pull/48
