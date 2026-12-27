# LOOK-010: X cursor resources disagree with GNOME's settings

| | |
|---|---|
| Area | LOOK |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.5 and later |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

An X cursor resource selects an uninstalled theme or differs from GNOME's settings. The login order determines when the resource is effective on X11. Under sway it can reach X11 applications through the Xwayland resource loader.

## How it is detected

The doctor uses the winning definition of each cursor resource and checks its source. On X11 the launcher controls whether `~/.Xdefaults` is merged before the other resources. For sway the check uses the Xwayland resource files and the same loader gate as XWL-004. A fixed X11 scale multiplies GNOME's cursor size. With automatic scale, sizes at 1×, 2× and 3× agree. For sway the comparison uses 1×.

## Fix

Review the winning definition at the reported location. Use the installed theme's directory name and remove stale cursor resources if GNOME should control the cursor.

## Sources

- [Regolith session](https://github.com/regolith-linux/regolith-session)
- [Xwayland application resources](XWL-004.md)
