# PORT-004: xdg-desktop-portal older than 1.17 ignores the portal configuration

| | |
|---|---|
| Area | PORT |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | guided |
| Status | implemented |

## What it detects

On Debian 12 the portal configuration Regolith ships, or a `portals.conf` copied from a forum post, changes nothing: xdg-desktop-portal 1.16 reads no configuration file, so applications get other backends than the configuration names.

## How it is detected

The doctor skips builtin sessions from Regolith 3.0 and 3.1 with reason `needs-3.2-session`.

The frontend is the installed `xdg-desktop-portal` package; its version is compared in the package database's order (dpkg's, or rpm's on an rpm system). Below 1.17 the 1.16 rules choose the backends: `.portal` files load from `/usr/share/xdg-desktop-portal/portals` only (not from the user's or `/usr/local/share`'s folder), and only with `DBusName`, `Interfaces` (every entry a valid interface name under `org.freedesktop.impl.portal.`) and `UseIn`; they are ordered by the first desktop of the session's list their `UseIn` names (case ignored, none last), then by file name; each interface goes to the first backend that lists it and whose `UseIn` names a desktop of the list, desktops tried in order, else to the first backend that lists it at all; Settings goes to every backend that lists it, in that order. The configuration files the 1.17 rules would read are then ignored (the `session` command lists them). Without the package the 1.17 rules stay.

When those files are ignored, the doctor compares, per interface (FileChooser, AppChooser, Screenshot, ScreenCast, Settings, Secret, Notification, Inhibit, Print), the backend the configuration would choose with the one `UseIn` chooses; for Settings it compares the whole ordered lists. One warning per set of sessions with the same first ignored file and the same differences, at that file with the note `xdg-desktop-portal <version>`. The message lists each `<Interface>: <backend chosen> instead of <configured backend>` in interface order (`none` where there is no backend). Nothing when nothing differs.

## Fix

Upgrade xdg-desktop-portal to 1.17 or later. The doctor also names the package that ships the `.portal` file of the backend that took the first differing interface (for Settings, the first backend of its list), when one does: removing it changes what `UseIn` picks. Guided: nothing is changed; you make the change.

## Sources

- https://github.com/orgs/regolith-linux/discussions/1124
- https://github.com/orgs/regolith-linux/discussions/1052
