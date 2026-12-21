# PORT-001: Portal configuration picks a backend that is not installed

| | |
|---|---|
| Area | PORT |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | guided |
| Status | implemented |

## What it detects

The file chooser or screen sharing does not work, or applications take long to start, because the portal configuration picks a backend that is not there or cannot be started.

## How it is detected

The doctor skips builtin sessions from Regolith 3.0 and 3.1 with reason `needs-3.2-session`.

The doctor works from its model of each Regolith session that is installed (see the session model in [architecture](../architecture.md) and the `session` command in [cli](../cli.md)); with no Regolith session package installed it reports nothing. One finding per cause names every session it affects. Portal selection follows xdg-desktop-portal: backends from `.portal` files, the configuration files found for the session's desktop list, and the choice per interface (see the `session` command). For FileChooser, AppChooser, Screenshot, ScreenCast, Settings, Secret, Notification, Inhibit and Print, per session, one warning for:

- a chosen backend whose `.portal` file names a D-Bus service no service file provides (requests time out), at the `.portal` file;
- an interface for which every backend the configuration names has no `.portal` file, so the choice falls back to `UseIn` or `gtk`, or nothing serves it, at the first configuration line naming them.

A user `portals.conf` (`~/.config/xdg-desktop-portal/portals.conf` or `~/.local/share/xdg-desktop-portal/portals.conf`) consulted before Regolith's `regolith-portals.conf` or `regolith-wayland-portals.conf` is also one warning: its answers replace Regolith's. Findings are merged across sessions. With an xdg-desktop-portal older than 1.17, whose 1.16 rules read no configuration file (see PORT-004), the missing-service rule judges the backends those rules choose, and the rules about configuration files (absent backends named, a user `portals.conf` ahead of Regolith's) report nothing.

## Fix

The doctor names the package to install or the configuration line to change. Guided: nothing is changed; you make the change.

## Sources

- https://github.com/regolith-linux/regolith-desktop/issues/1066
- https://github.com/orgs/regolith-linux/discussions/1009
- https://github.com/orgs/regolith-linux/discussions/984
- https://github.com/regolith-linux/regolith-desktop/issues/920
