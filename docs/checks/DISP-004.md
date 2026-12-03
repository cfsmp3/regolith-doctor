# DISP-004: Phantom outputs

| | |
|---|---|
| Area | DISP |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.5 |
| Needs | a running session, or a snapshot of one (`--snapshot`) |
| Fix class | report-only |
| Status | implemented |

## What it detects

The window manager reports outputs that cannot be used (seen with NVIDIA and headless setups), and workspaces on them cannot be reached.

## How it is detected

From the window manager's outputs (`GET_OUTPUTS`) and workspaces (`GET_WORKSPACES`), one warning per output for:

- an active output whose width or height is zero;
- an output marked inactive that a workspace is on;
- a workspace whose output is not in the output list at all (the finding names that output).

i3's `xroot-0`, the pseudo-output for the whole X screen, never counts. sway keeps disabled outputs in the list, inactive and with a zero-sized rectangle; they count only when a workspace is on them.

The evidence is the outputs probe (`wm.outputs`) and, when a workspace is involved, the workspaces probe (`wm.workspaces`).

## Fix

The doctor names the output and the workspaces on it. Report-only: nothing is changed.

## Sources

- https://github.com/regolith-linux/regolith-control-center/issues/10
- https://github.com/regolith-linux/regolith-desktop/issues/636
- https://github.com/regolith-linux/regolith-desktop/issues/609
- https://github.com/regolith-linux/regolith-desktop/issues/136
