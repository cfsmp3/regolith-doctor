# DISP-019: An accepted output split never takes effect

| | |
|---|---|
| Area | DISP |
| Sessions | sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A division that sway takes without complaint but never applies: sway keeps the output whole and the split stays stored, unused.

## How it is detected

From files, on a build with the split command (`/usr/bin/sway` holds `Cannot split all outputs.`), for the division in force on each output: its last split line that [DISP-018](DISP-018.md) does not report, unless that line is `split off`. One finding per kind and line; `does-not-fit` comes first.

| Kind | When | Evidence |
|---|---|---|
| `does-not-fit` | the first part whose right or bottom edge passes the output's picture | the line; the build; the mode line; the transform line |
| `name-taken` | the first part named, in any case, like another output of an `output` line, a part of a division in force on an earlier line, or a connector `/sys/class/drm/card<k>-<name>` | the line; the build; that line or entry |

**The picture** is the mode before scale, width and height exchanged under `90`, `270`, `flipped-90` and `flipped-270`. When exactly one kanshi profile sets the output's mode (profiles and criteria read as [DISP-010](DISP-010.md) reads them), the mode is that profile's, with its transform or else sway's. Otherwise the mode is the last `mode`, `res` or `resolution` the sway configuration gives the output (one-line and block forms, names compared without case), and the transform the last `transform`. Nothing is said when the mode is unknown, when the profiles setting it disagree, or when the transform carries `clockwise` or `anticlockwise`, which depends on the panel's natural orientation.

For `name-taken`, `output *`, the output being divided, and lines that set only a part's background do not count as another output. Connectors are read from the root's `/sys/class/drm` as [DISP-013](DISP-013.md) reads them.

## Fix

Report-only. Fit the parts inside the picture, or rename the part.

## Sources

- https://github.com/regolith-linux/sway-regolith
