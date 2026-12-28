# MEDIA-002: Removable Media choices sway ignores

| | |
|---|---|
| Area | MEDIA |
| Sessions | i3 (X11), sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

The Removable Media preferences appear in GNOME settings, but sway's
powerd can apply only the choices its installed build supports.

## How it is detected

Like [CAP-003](CAP-003.md), this parity check registers with both session
tags. It evaluates the sway preferences when a sway session and an
automount-capable powerd build are present. The executable's
`removable media won't be mounted` marker identifies automount support.
The `You have just inserted a medium with` marker identifies the prompt
implementation.

| Kind | When |
|---|---|
| `never-ignored` | Without prompt support, folder opening is enabled and autorun is disabled, with an override or database value for at least one switch. |
| `types-ignored` | Without prompt support, autorun is enabled and a start-app or ignore choice is left after applying the open-folder choices. |
| `never-asks` | With autorun enabled, either a prompt-capable build is missing swaynag or a build without prompt support has effective content lists that differ from the schema defaults. |

A stock root using both schema defaults still has the folder-opening
difference described by `never-ignored`. The warning is reserved for
roots with an effective setting supplied by an override or database.

## Fix

Review the effective choices and whether your powerd build and swaynag
installation support them before relying on sway to prompt.

## Sources

- https://github.com/regolith-linux/regolith-powerd
- https://gitlab.gnome.org/GNOME/gnome-flashback
- https://gitlab.gnome.org/GNOME/gsettings-desktop-schemas
