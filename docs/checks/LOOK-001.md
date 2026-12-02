# LOOK-001: Theme, icon theme or cursor theme that is not installed

| | |
|---|---|
| Area | LOOK |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | guided |
| Status | implemented |

## What it detects

A GTK, icon or cursor theme name set in GSettings that has no matching theme. Symptoms are unthemed apps, a slow or hanging ilia, or two different cursors.

## How it is detected

From files, for each installed session, with the effective values of `org.gnome.desktop.interface` `gtk-theme`, `icon-theme` and `cursor-theme` (see [the settings model](../architecture.md#gsettings)):

- **GTK theme:** `NAME/gtk-3.0/gtk.css` exists in `~/.local/share/themes`, `~/.themes`, `/usr/local/share/themes` or `/usr/share/themes`. `Adwaita`, `HighContrast` and `HighContrastInverse` are built into GTK and always exist.
- **Icon theme:** `NAME/index.theme` exists in `~/.local/share/icons`, `~/.icons`, `/usr/local/share/icons`, `/usr/share/icons` or `/usr/share/pixmaps`.
- **Cursor theme:** `NAME/cursors` is a directory in one of the icon theme directories, or the `Inherits` of the theme's `index.theme` (the first one found that has the key; a comma-separated list, searched depth-first, in order, each theme once) reaches a theme that has one.
- Directories in the home are only looked at when there is a home. Symbolic links are resolved inside the root.
- Sessions with the same value from the same place share one finding; its evidence is the layer the value comes from.

The look's own `gtk.theme_name` style resources are not compared yet.

## Fix

When the value comes from the user's database and the value the key would have without it names an installed theme, `gsettings reset org.gnome.desktop.interface KEY`, run in the session, brings that one back; the undo command sets the user's value again. Otherwise there is no command (reason `manual`): install the theme or choose one that is installed. When the key is locked there is no command either (reason `locked`). Guided.

## Sources

- https://github.com/regolith-linux/regolith-desktop/issues/875
- https://github.com/regolith-linux/regolith-i3xrocks-config/issues/147
- https://github.com/orgs/regolith-linux/discussions/684
- https://github.com/orgs/regolith-linux/discussions/1163
