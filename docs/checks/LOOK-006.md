# LOOK-006: Plain GNOME session keeps Regolith's look settings

| | |
|---|---|
| Area | LOOK |
| Sessions | GNOME session (after using Regolith) |
| Releases | Regolith 3.4, 3.5 (see https://github.com/regolith-linux/regolith-session/pull/111) |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

After a Regolith login, the ordinary GNOME session (Ubuntu's, Pop!_OS's) shows Regolith's theme, fonts, colours and wallpaper, because the look wrote them into the user's settings database, which every kind of session reads.

## How it is detected

From files, with a home, while a Regolith session is installed, on the prediction of what each installed Regolith session's look loader writes (see [the loader prediction](../architecture.md#gsettings)):

- **A GNOME session** is a session file (`*.desktop`) in `/usr/share/xsessions` or `/usr/share/wayland-sessions` whose desktop list contains `GNOME` and whose first desktop does not begin with `Regolith`. The desktop list is `DesktopNames` split on `;`, each entry then split on `:` (the display manager joins the entries into `XDG_CURRENT_DESKTOP`, which GLib splits on `:`), so `DesktopNames=pop:GNOME` is the two desktops `pop` and `GNOME`.
- For each of the six `org.gnome.desktop.interface` keys and the six `org.gnome.desktop.background` keys the loader writes, a GNOME session keeps the look's value when its effective value there (computed for its desktop list, see [the settings model](../architecture.md#gsettings)) comes from the user's database, equals what some installed Regolith session's look writes (for `picture-uri` and `picture-uri-dark`, the same picture: equal decoded paths of `file:` URIs), and the value the GNOME session would have without the user's database is different.
- One finding per key, at info severity, about the session `gnome`: GNOME session files with the same result share it, and the message names them by their `Name`, with the look's value and GNOME's own. The evidence is the user's database, then the look's resource line, then where GNOME's own value comes from (an override file section such as `[org.gnome.desktop.interface:ubuntu]`, or the schema default).

## Fix

None to apply: both kinds of session share a single settings database, so taking the look's values out of it takes them away from the Regolith sessions too. `gsettings reset <schema> <key>` returns every session to GNOME's value until the next `regolith-look refresh` writes the look's value again. Report-only.

## Sources

- https://github.com/regolith-linux/regolith-desktop/issues/474
- https://github.com/orgs/regolith-linux/discussions/1067
