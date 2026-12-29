# FLAT-003: The session's theme is not visible inside a Flatpak sandbox

| | |
|---|---|
| Area | FLAT |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

An installed Flatpak application that draws with another look than the session's: the GTK, icon or cursor theme the session sets is installed on the host, but only in places the sandbox does not get, or a `GTK_THEME` variable points the application at a theme it cannot see. Strictly confined snaps, such as Ubuntu's Firefox snap, are judged on the GTK and icon themes too.

## How it is detected

The theme names are the `gtk-theme`, `icon-theme` and `cursor-theme` values LOOK-001 reads. Every installed application (each installation's current deployment) is judged with its runtime, and a finding names every installed session.

A GTK theme reaches the sandbox when it is built into GTK (Adwaita and the two high-contrast themes), when the application or its runtime ships `files/share/themes/<name>/gtk-3.*`, when the runtime's `[Extension <point>]` group ending in `.Gtk3theme` has `<point>.<name>` deployed at one of the point's versions (`versions=`, else `version=`, else the runtime's branch) for the application's arch in any installation or dropped into an installation's `extension/` folder, or when `~/.themes/<name>` exists and the application may read `home`, `host` or `~/.themes`.

The kinds:

- `theme-extension`: the runtime has a theme extension point but the session's theme is not available and is installed on the host. The evidence names the setting, then the runtime's extension point with the extension and version that would bring the theme in.
- `theme-path`: the same without an extension point. The evidence names the setting and the host folder that has the theme.
- `gtk-theme-override`: the effective environment (runtime, application, then the overrides) sets `GTK_THEME` to a theme that is not available. The evidence is the `GTK_THEME=` line.
- `icons-path`: the icon or cursor theme is on the host only outside `/usr/share/icons` and `~/.local/share/icons`, neither the application nor its runtime ships it, no `.Icontheme` extension provides it, and the application may not read `home`, `host` or `~/.icons`. `hicolor` and the built-in names are skipped.

A theme the host does not have is LOOK-001's finding; whether a theme is complete belongs to the theme checks.

### Snaps

Where snapd is installed (whether or not flatpak is), the same theme names are judged for every strictly confined snap with a desktop export: a `<snap>_*.desktop` file in `/var/lib/snapd/desktop/applications`, a `/snap/<snap>/current` link naming a revision, and that revision's `meta/snap.yaml` with no `confinement:` line or `confinement: strict`. `classic` and `devmode` snaps are left out.

Such a snap never sees the host's theme folders, not even `~/.themes` or `~/.icons` with the `home` interface connected. It sees its own revision directory `/snap/<snap>/<rev>` and what snapd binds into it: the `bind` lines of `/var/lib/snapd/mount/snap.<snap>.fstab` (octal escapes such as `\040` decoded) whose destination is that directory or lies under it. A path under the revision directory follows the bind line with the longest destination above it, so a deeper bind wins over a whole-snap mount such as the GNOME platform's.

A GTK theme is visible to the snap when it is built in, or when `<name>/gtk-3.*` is a directory in `data-dir/themes`, `share/themes`, `usr/share/themes` or `gnome-platform/usr/share/themes` of the revision directory. An icon theme is visible when `<name>` is a directory in the matching `icons` folders; `hicolor` and the built-in names are skipped, and cursor themes are not judged for snaps.

- `snap-theme-path`: the session's GTK theme is installed on the host but no folder the snap sees holds it.
- `snap-icons-path`: the same for the icon theme.

The evidence names the setting, the host folder that has the theme, the snap's revision directory, and its mount profile (or a note that snapd keeps none for it). Snap findings come after the Flatpak ones, ordered by snap name.

## Fix

Install the theme extension, copy the theme where the sandbox sees it and grant read access, or drop the `GTK_THEME` override. For a snap, connect it to a theme snap that carries the theme. Report-only: the doctor changes nothing.

## Sources

- https://docs.flatpak.org/en/latest/desktop-integration.html#theming
- https://docs.flatpak.org/en/latest/extension.html
- https://snapcraft.io/docs/content-interface
- https://snapcraft.io/docs/snap-confinement
