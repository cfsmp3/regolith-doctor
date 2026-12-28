# MEDIA-004: Missing or different removable media handlers

| | |
|---|---|
| Area | MEDIA |
| Sessions | i3 (X11), sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A session may fail to open the file browser or the application selected
for a particular kind of media. The sessions may also choose different
applications. In sway, powerd needs a system prompter to unlock
encrypted media.

## How it is detected

The doctor reads each session's MIME defaults and associations in its
XDG search order. It checks the folder type and custom start-app
content types that are enabled by the effective autorun settings.

| Kind | When |
|---|---|
| `no-handler` | The type has no usable handler, even after fallback. |
| `bad-handler` | The type's primary default is unusable and the session selects a fallback. |
| `differs` | An unfiltered run finds two different usable handlers for the same type. |
| `no-prompter` | The sway session has powerd but no data directory exposes the required D-Bus service. |

A desktop entry's launcher visibility is handled by
[LNCH-002](LNCH-002.md) and [LNCH-004](LNCH-004.md). A damaged local
desktop entry can fall through to a usable copy of the same ID.
[SES-018](SES-018.md) covers general keyring health. This check examines
service declarations for `org.gnome.keyring.SystemPrompter`.

## Fix

Review the chosen desktop entries and update the affected MIME default
if needed. For the system prompter, check `gcr` on Debian-family
systems or `gcr3` on Fedora.

## Sources

- https://specifications.freedesktop.org/mime-apps-spec/latest/
- https://gitlab.gnome.org/GNOME/glib/-/blob/main/gio/gdesktopappinfo.c
- https://gitlab.gnome.org/GNOME/gcr
