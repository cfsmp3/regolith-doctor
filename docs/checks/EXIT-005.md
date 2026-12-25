# EXIT-005: A post-logout script may not work

| | |
|---|---|
| Area | EXIT |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

The post-logout script may go unread, depend on the ended session, specify another interpreter, or exceed its time budget.

## How it is detected

The check looks at the script, the installed service and target dependencies. It warns about service, interpreter and session dependencies, and reports time-budget and legacy-path problems at info severity. Builtin launches run the script directly.

## Fix

Put the script in the Regolith 3 configuration folder, write it for bash, and run commands requiring the live session or more time elsewhere.

## Sources

- https://github.com/regolith-linux/regolith-session
- https://www.freedesktop.org/software/systemd/man/latest/systemd.unit.html
