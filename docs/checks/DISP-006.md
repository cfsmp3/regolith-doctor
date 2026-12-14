# DISP-006: Monitors leave part of the screen dark, overlap, or cannot be reached

| | |
|---|---|
| Area | DISP |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.5 |
| Needs | a running session, or a snapshot of one (`--snapshot`) |
| Fix class | report-only |
| Status | implemented |

## What it detects

Band-like parts of the screen stay grey and out of the pointer's reach (seen with NVIDIA MetaModes and `xrandr --fb`), clicks meant for one monitor land in windows on its neighbour, or the pointer refuses to move onto one of the monitors after they were rearranged.

## How it is detected

One warning for each of these:

- **Dark area** (i3 only): from the X11 screen probe (`x11.screen`), the screen's rectangle `0,0,<width>,<height>` reaches past the smallest rectangle around all of its RANDR monitors: further right or further down, or that rectangle does not start at 0,0. One finding names each uncovered strip as `WxH+X+Y`: the strips above and below span the screen's width, the strips left and right the height between them. Only the bounding rectangle counts, so monitors of different heights side by side are not a finding.
- **Overlap**: from the window manager's outputs (`GET_OUTPUTS`), one finding per pair of active outputs whose rectangles intersect with a positive area. Two equal rectangles, or one inside the other, are mirroring and not a finding.
- **Unreachable**: with at least two active outputs, two outputs are linked when they overlap or share a piece of border of positive length; touching at a corner only does not link them. One finding when the links do not join all outputs into one group, listing the groups, each in the outputs' order.

For the overlap and reachability rules, i3's `xroot-0` (the pseudo-output for the whole X screen) and outputs with a zero width or height (see DISP-004) are left out. Outputs are named in the order the window manager lists them.

The evidence is the screen probe for the dark area and the outputs probe (`wm.outputs`) for the others.

Order: the dark area first, then the overlapping pairs in the outputs' order, then the unreachable groups. This order holds in `check`'s text and JSON output and in `fix`'s plan, in place of the usual sorting by severity, evidence and message.

## Fix

The doctor names the strips and the outputs. Report-only: nothing is changed.

## Sources

- https://github.com/orgs/regolith-linux/discussions/700
