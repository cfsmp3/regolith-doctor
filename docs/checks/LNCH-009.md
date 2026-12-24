# LNCH-009: GPU-preferring launcher entries cannot request a discrete GPU

| | |
|---|---|
| Area | LNCH |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.2 and later, with discrete GPU support in ilia |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

On a machine with multiple DRM cards, some entries in the launcher ask
for the non-default GPU, but switcheroo-control cannot handle the requests.

## How it is detected

The check looks for the GPU-launch marker in ilia, counts the numbered DRM
cards, and reads the launcher-visible desktop entries. An entry can request
the other GPU with `PrefersNonDefaultGPU` or `X-KDE-RunOnDiscreteGpu`.
The system service needs to be installed, enabled and unmasked.

## Fix

Review the switcheroo-control unit and the GPU preference of each listed
entry.

## Sources

- https://github.com/regolith-linux/ilia
- https://gitlab.freedesktop.org/hadess/switcheroo-control
