# NOTIF-005: Notification consumers point at the wrong daemon

| | |
|---|---|
| Area | NOTIF |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A notification bar or viewer still reads Rofication's socket while another
daemon owns the notification service. Pop-ups go to that daemon, leaving
Rofication's counts and list empty.

## How it is detected

The doctor skips builtin sessions from Regolith 3.0 and 3.1 with reason `needs-3.2-session`.

For each affected session with Rofication installed on its PATH, the doctor
looks for its active i3xrocks or i3status-rs block and for a notification
viewer binding in the selected Rofication partial. The finding identifies
the origin of the owner and the locations of the consumers.

## Fix

Select Rofication if its bar and viewer are wanted, or remove the consumers
that still expect its socket.

## Sources

- https://github.com/regolith-linux/regolith-rofication
- https://github.com/regolith-linux/regolith-i3xrocks-config
