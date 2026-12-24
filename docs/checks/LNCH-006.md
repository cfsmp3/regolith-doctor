# LNCH-006: The bound ilia Files page has nothing to search

| | |
|---|---|
| Area | LNCH |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.2 and later |
| Needs | files only |
| Fix class | guided |
| Status | implemented |

## What it detects

The Files page has a shortcut, but an indexer cannot answer, the launcher
cannot load a SPARQL client library, or the indexer has no folders to index.

## How it is detected

The check requires ilia and an effective key binding that opens the
`tracker` page. The session bus service and its user unit or direct
program determine whether the indexer can start. The library check looks
for the TinySPARQL and Tracker sonames in the standard library directories.
After both prerequisites pass, the session's GSettings and environment
determine the folders, including XDG user directories.

## Fix

Install or repair the advised indexer and client library, or choose an
existing folder in the indexer's settings. When the user masks an installed
unit with a symbolic link to `/dev/null`, the guided repair removes that
link. `regolith-doctor undo` restores it.

## Sources

- https://github.com/regolith-linux/ilia
- https://gitlab.gnome.org/GNOME/localsearch
