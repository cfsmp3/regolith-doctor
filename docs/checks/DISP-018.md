# DISP-018: Output split lines the installed sway refuses

| | |
|---|---|
| Area | DISP |
| Sessions | sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

An `output <name> split <part> <WxH+X+Y> …` line that sway-regolith refuses while loading the configuration, and the mirror and part lines that collide with a division. A refused line divides nothing.

## How it is detected

From files, when the installed `/usr/bin/sway` holds `Cannot split all outputs.` (without it, [CFG-024](CFG-024.md) reports every split line). Only home lines are judged; mirror state comes from every file, in reading order. One finding per line, its kind the first test sway fails, in sway's order:

| Kind | When |
|---|---|
| `all-outputs` | the output is `*` |
| `rectangle` | nothing follows `split`, or an odd number of words does (a part without its rectangle) |
| `mirror` | `mirror` earlier in the same command, or an earlier line making the output mirror another or another mirror it (names compared exactly; `mirror off` ends it) |
| `trailing` | a part word that is an output subcommand (`mode`, `res`, `resolution`, `pos`, `position`, `scale`, `scale_filter`, `transform`, `bg`, `background`, `enable`, `disable`, `dpms`, `power`, `subpixel`, `adaptive_sync`, `max_render_time`, `render_bit_depth`, `allow_tearing`, `mirror`, `primary`, `color_profile`): `split` takes the rest of the command |
| `rectangle` | the part's rectangle is not `<w>x<h>+<x>+<y>` in plain digits |
| `empty` | a zero width or height |
| `part-name` | the part is empty, `*`, `-`, `--` or `off` in any case |
| `self-name` | the part has the output's name, in any case |
| `duplicate` | two parts with one name, in any case |
| `overlap` | two parts share an area (a shared edge is fine) |

The part tests run part by part, in the order the parts are written. `split off` is always accepted. A mirror line written after an accepted division of either output (names compared exactly) is the refused line instead, kind `mirror`, with the split line as evidence.

`part-setting`: an `output <part>` line, the part of a division in force named in any case, with any setting other than `bg` or `background`. sway refuses it on a reload and skips it at start.

A part named like an existing output is [DISP-019](DISP-019.md)'s. [CFG-011](CFG-011.md) leaves the lines this check judges to it.

The evidence is the line, the build marker, and the line that decides (the mirror line, the split line).

## Fix

Report-only. Correct the line as the kind says.

## Sources

- https://github.com/regolith-linux/sway-regolith
