# NOTIF-004: Rofication cannot load its saved notifications

| | |
|---|---|
| Area | NOTIF |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | auto |
| Status | implemented |

## What it detects

The saved queue will be discarded, or an invalid notification ID will stop
Rofication from starting.

## How it is detected

The doctor skips builtin sessions from Regolith 3.0 and 3.1 with reason `needs-3.2-session`.

The doctor looks in `~/.cache/rofication/notifications.json` when the installed
Rofication daemon starts in a Regolith session. It uses the installed queue
loader to identify the handling of invalid IDs and skips builds that repair
their own queue. Invalid JSON or entries the loader rejects take precedence
over unusable IDs in otherwise readable entries.

## Fix

Remove the entries responsible for the finding, retaining the original text
of each remaining entry. For an unreadable queue, replace it with an empty
list. Undo restores the original bytes from the home transaction backup.

## Sources

- https://github.com/regolith-linux/regolith-rofication
- https://github.com/regolith-linux/regolith-rofication/pull/39
- https://github.com/regolith-linux/regolith-rofication/pull/42
