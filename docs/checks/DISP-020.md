# DISP-020: Display tools and commands cannot see the parts of a split output

| | |
|---|---|
| Area | DISP |
| Sessions | sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

Tools that address a part of a divided output as if it were an output. Output-management clients (kanshi, wlr-randr, the Settings panel) are told about the divided output as one enabled output and never about its parts, and a command addressed to a part fails while the part exists.

## How it is detected

From files, on a build with the split command (`/usr/bin/sway` holds `Cannot split all outputs.`), against the divisions in force ([DISP-019](DISP-019.md) says which). Part names are compared without case. One finding per line:

| Kind | When | Evidence |
|---|---|---|
| `kanshi` | a profile's output criterion names a part: the profile never matches | the criterion; the build; the split line |
| `command` | an `exec` line or `exec` binding of the sway session runs `swaymsg` with `output <part>` and a setting other than `bg` or `background` (plain, after `-t command`, or as one quoted command list), or `wlr-randr` with `--output <part>` | the line; the build; the split line |

kanshi's configuration is found and gated as [DISP-001](DISP-001.md) finds it. The commands are those [DISP-012](DISP-012.md) reads for the sway session.

## Fix

Report-only. Address the physical output, or set only the part's background.

## Sources

- https://github.com/regolith-linux/sway-regolith
- https://gitlab.freedesktop.org/emersion/kanshi
