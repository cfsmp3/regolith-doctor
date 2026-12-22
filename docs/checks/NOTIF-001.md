# NOTIF-001: Another notification daemon takes the notifications

| | |
|---|---|
| Area | NOTIF |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | guided |
| Status | implemented |

## What it detects

Notifications go to another daemon instead of Regolith's, or nowhere at all.

## How it is detected

The doctor skips builtin sessions from Regolith 3.0 and 3.1 with reason `needs-3.2-session`.

The doctor reads each installed Regolith session's configuration and follows the
executables started by its selected Rofication partial. A user replacement or
`wm.program.notifications` resource can select a different program or turn off
notifications. The doctor also follows `exec` and `exec_always` in the window
manager and effective autostart entries for `rofication-daemon`, `dunst`,
`mako`, `swaync`, `fnott`, `xfce4-notifyd` and `notify-osd`.

In i3, if the session requires gnome-flashback and its effective GSettings
`notifications` key is enabled, the Flashback module takes the name first.
Rofication queues notifications silently in that case. Without a started daemon,
the first D-Bus activation service can take the name. The user service directory
has priority over `/usr/local/share/dbus-1/services` and then
`/usr/share/dbus-1/services`. A service that starts Rofication is its own service.

When Rofication starts, each competing cause is a warning. A deliberate switch
away from Rofication is allowed. When no program starts or can be activated,
the check reports an error. Findings name the sessions affected by a cause.

## Fix

An autostart entry is hidden for the user with the same file COMP-002 creates.
A service file gets advice about the package that ships it. To stop a daemon
started by the window manager, remove its exec line or stop starting that daemon.
For a user GSettings value the doctor offers a reset command and its undo.
Settings decided by an administrator or the schema default are reported for
review. The doctor suggests installing `regolith-default-settings` when its
override is absent.

## Sources

- https://github.com/regolith-linux/regolith-desktop/issues/1068
- https://github.com/regolith-linux/regolith-desktop/issues/1025
- https://github.com/regolith-linux/regolith-desktop/issues/723
- https://github.com/regolith-linux/regolith-desktop/issues/621
