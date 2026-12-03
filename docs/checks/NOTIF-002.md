# NOTIF-002: More than one rofication-daemon

| | |
|---|---|
| Area | NOTIF |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.5 |
| Needs | a running session, or a snapshot of one (`--snapshot`) |
| Fix class | guided (a command to run in the session) |
| Status | implemented |

## What it detects

Two rofication daemons run at once. Notifications go to the one that owns the name, but the bar and the viewer talk to the newest, so notifications seem to vanish.

## How it is detected

The doctor lists the queued owners of `org.freedesktop.Notifications` on the session bus (`ListQueuedOwners`, the current owner first, the newest last) and asks each for its process id and its `GetServerInformation`. One warning when at least two of them call themselves `rofication`. The message names the daemon notifications are delivered to (the first in the queue) and the one the bar and the viewer talk to (the newest rofication). The evidence is the notifications probe (`bus.notifications`) with the whole queue in order, each entry's unique name and process id.

## Fix

Run `kill <pid> …` in the session, with the process ids of every queued rofication daemon but the newest, in the queue's order. The doctor prints the command as a manual item (it has no undo command) and does not run it. Guided.

## Sources

- https://github.com/regolith-linux/regolith-desktop/issues/640
