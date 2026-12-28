# LNCH-011: A session default differs or masks a Settings choice

| | |
|---|---|
| Area | LNCH |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A session-specific list selects a different application, or a shared desktop-specific list in the user’s configuration directory takes priority over choices made in Settings.

## How it is detected

The doctor compares GLib’s answers for HTTP, HTTPS, mailto and Ogg Vorbis when both sessions are installed. Each session reads its own configuration and data directories with its ordered desktop names. GLib tries defaults before associations, applies removals to associations, and follows MIME parents in order when needed.

`differs` is a warning pointing to a session-specific list. `shadowed` is informational and identifies a default in a shared desktop-specific list in the user’s configuration directory. The evidence traces both answers.

## Fix

The doctor reports the deciding input and leaves any change to you.

## Sources

- https://github.com/regolith-linux/regolith-wm-config
- https://specifications.freedesktop.org/mime-apps-spec/latest/
- https://gitlab.freedesktop.org/xdg/xdg-utils
