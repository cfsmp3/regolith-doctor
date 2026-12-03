# XRES-002: Renamed or removed resource key

| | |
|---|---|
| Area | XRES |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | auto |
| Status | implemented |

## What it detects

Keys in the home's resource files whose name changed between releases. The old names are ignored without any warning.

| Old name | New name | Renamed in |
|---|---|---|
| `i3-wm.<rest>` | `wm.<rest>` | Regolith 3.0 |
| `gnome.wallpaper` | `regolith.wallpaper.file` | Regolith 2.0 |
| `regolith.clamshell.display` | `wm.clamshell.display` | 2023-11 |
| `regolith.clamshell.action` | `wm.lidclose.action.battery` and `wm.lidclose.action.power` | 2024-06 |
| `wm.program.lock` | `wm.program.lock_i3` and `wm.program.lock_sway` | 2025-08 |

## How it is detected

The check runs when `regolith-session-common` is installed and there is a home directory. It reads the definitions of `~/.Xresources`, the Regolith user file and the files they include from inside the home, and looks each plain key up in the table (`data/xresources.toml`). A one-to-one rename is reported only when the new name is a known key (see XRES-001), so an `i3-wm.X` line is reported only when `wm.X` is known; the two renames into two keys are always reported. Each finding is a warning at the defining line.

## Fix

- One-to-one renames: `regolith-doctor fix` rewrites the key name on its line; nothing else changes. Auto: applied without asking, with a backup and undo.
- The renames into two keys: the line becomes two lines, one for each new key, each with the line's own value and layout. Guided: applied only after confirmation.
- When the file sets a new name already, or the line does not read `key: value` literally, the finding is left to the user (`manual`).

The renamed key may still hold a value of the wrong type (XRES-005); that is reported on the next run.

## Sources

- https://github.com/regolith-linux/website/issues/178
- https://github.com/regolith-linux/regolith-powerd/issues/3
- https://github.com/regolith-linux/regolith-i3-config/issues/8
- https://github.com/regolith-linux/regolith-desktop/issues/597
