# PORT-003: The portal backend chosen for an interface cannot serve it

| | |
|---|---|
| Area | PORT |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | guided |
| Status | implemented |

## What it detects

File dialogs never open in browsers and Flatpak applications, or the application freezes waiting for one; screenshots come back empty; screen sharing fails with "No such interface"; GTK4 applications stay light while dark mode is set. Every file PORT-001 looks for is there: the backend the portal picked simply cannot do the job in that session.

## How it is detected

The doctor skips builtin sessions from Regolith 3.0 and 3.1 with reason `needs-3.2-session`.

The doctor works from its model of each Regolith session that is installed (see the session model in [architecture](../architecture.md) and the `session` command in [cli](../cli.md)); with no Regolith session package installed it reports nothing. For FileChooser, AppChooser, Screenshot, ScreenCast, Settings, Secret, Notification, Inhibit and Print, the backend chosen under the rules the session's xdg-desktop-portal follows (see PORT-004 for releases older than 1.17) gets the reason of the first row that matches:

| backend | session | interface | reason |
|---|---|---|---|
| `regolith` | both | any | `no-op`: the retired Regolith backend's interfaces are stubs that answer without doing anything |
| `wlr` | i3 | any | `needs-wlroots`: the wlr backend needs a wlroots compositor |
| `gnome`, version 44 to 47 | sway | any but Settings | `settings-only`: those releases serve only Settings outside GNOME on Wayland |
| `gnome` | both | ScreenCast | `needs-mutter`: screen casting needs Mutter |
| `gnome` | sway | Screenshot | `needs-gnome-shell`: screenshots need GNOME Shell |
| `gnome` | i3, without `gnome-flashback` | Screenshot | `needs-gnome-shell`: in the X11 session gnome-flashback provides GNOME Shell's screenshot service |

The gnome backend's version is that of the installed `xdg-desktop-portal-gnome` package; without it the backend counts as 48 or later. Settings is served by every backend in its list, so it is reported only when none of them can serve it, naming the first. Other backends, sessions and interfaces give nothing, and neither does a backend PORT-001 already reports for a missing D-Bus service file. One warning per interface, backend and reason, naming every session. The evidence is the configuration file and line that chose the backend, or the backend's `.portal` file when `UseIn`, the last resort or the rules of a release older than 1.17 chose it, once per session that chose it differently, in session order; the reason is its note.

## Fix

The doctor names an installed backend that can serve the interface in each session and the `[preferred]` line that picks it, in the user's configuration file for the session's desktop; for ScreenCast in the X11 session, where no backend can share the screen, the line is `none`. When no installed backend fits, it says so. For `no-op` it also names the package that ships `regolith.portal`, when one does. Guided: nothing is changed; you make the change.

## Sources

- https://github.com/orgs/regolith-linux/discussions/1044
- https://github.com/orgs/regolith-linux/discussions/1009
- https://github.com/orgs/regolith-linux/discussions/914
- https://github.com/orgs/regolith-linux/discussions/984
- https://github.com/regolith-linux/regolith-desktop/issues/1114
- https://github.com/regolith-linux/regolith-desktop/issues/1027
- https://github.com/regolith-linux/regolith-desktop/issues/1003
- https://github.com/regolith-linux/sway-regolith/issues/23
- https://github.com/regolith-linux/xdg-desktop-portal-regolith/issues/17
