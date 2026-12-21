# LNCH-002: Desktop entries the launcher cannot see

| | |
|---|---|
| Area | LNCH |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | guided |
| Status | implemented |

## What it detects

An application is installed but missing from the launcher, or a whole folder of Flatpak or Snap applications is.

## How it is detected

The doctor skips builtin sessions from Regolith 3.0 and 3.1 with reason `needs-3.2-session`.

The doctor works from its model of each Regolith session that is installed (see the session model in [architecture](../architecture.md) and the `session` command in [cli](../cli.md)); with no Regolith session package installed it reports nothing. One finding per cause names every session it affects. The application list is built as GLib builds it: desktop-file ids from `~/.local/share/applications`, then `applications` under each `XDG_DATA_DIRS` entry (files in subfolders give `dir-name.desktop` ids), the first file of an id winning. An application is not listed when that file does not load (its `TryExec` not found on the session's `PATH`; a `PATH` directory the doctor may not look into could hold it, so then the entry counts as listed), is `Hidden=true`, or does not show in the session (`OnlyShowIn`/`NotShowIn`). One warning per entry with its reason: `shadowed` (a same-id file in an earlier folder hides an entry that would be listed), `try-exec`, `not-shown` or `hidden`. The show-in rule is applied to the user's own entries in `~/.local/share/applications` only: packages hide their entries from other desktops on purpose (Regolith's own entries are split between its two sessions). A `NoDisplay=true` entry is still reported when it is `Hidden=true` or its `TryExec` is not found, and gives no finding otherwise. Files GLib does not load as applications for another reason are skipped.

It also reports each export folder that exists but is missing from the session's `XDG_DATA_DIRS`: `/var/lib/flatpak/exports/share`, `~/.local/share/flatpak/exports/share` and `/var/lib/snapd/desktop`. snapd puts its folder there itself: its `/usr/lib/environment.d/990-snapd.conf` for the user manager, and its `/etc/profile.d/apps-bin-path.sh`, read by every session that reads the profiles (lightdm-session and Xsession read them for the X11 session), whose blocks the doctor follows; so a stock Ubuntu with snapd has it in both sessions. This needs the session's value: when a line the doctor cannot follow sets `XDG_DATA_DIRS` (the `session` command shows it as unknown), no export folder is reported. Ubuntu's `/etc/profile.d/flatpak.sh` is such a line: it adds the folders `flatpak --installations` names, which the doctor does not run, so a session that reads it may well list them, and adding them again would list each application twice.

## Fix

When the program an entry's `TryExec` names sits in a directory that only a file the session does not read adds to `PATH`, the doctor appends the same `PATH` line as LNCH-001. For every other entry, and for export folders, it shows the change to make (for a folder, the `XDG_DATA_DIRS` line for the profile files the session reads). Guided: applied after you confirm.

## Sources

- https://github.com/orgs/regolith-linux/discussions/1078
- https://github.com/regolith-linux/ilia/issues/35
- https://github.com/orgs/regolith-linux/discussions/1124
- https://github.com/orgs/regolith-linux/discussions/696
