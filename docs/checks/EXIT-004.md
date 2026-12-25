# EXIT-004: Session actions bypass the session or confirm twice

| | |
|---|---|
| Area | EXIT |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A user command bypasses the normal request path, uses the old sway logout value in X11, or prompts before opening a second confirmation dialog.

## How it is detected

Direct power and session-kill commands are informational. The obsolete user logout resource warns in X11. An informational finding describes a nag bar whose button opens a confirming dialog.

## Fix

Use the session-action shortcuts and leave confirmation to the dialog.

## Sources

- https://github.com/regolith-linux/regolith-wm-config
- https://gitlab.gnome.org/GNOME/gnome-session
- https://www.freedesktop.org/software/systemd/man/latest/systemd-logind.service.html
