# LOOK-005: Wallpaper set in GNOME will be replaced at next login

| | |
|---|---|
| Area | LOOK |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | guided |
| Status | implemented |

## What it detects

A wallpaper picked in GNOME Settings that the X11 session's look puts back at the next login or refresh, and that the Wayland session never shows; a custom picture saved over a picture a package installed, which an upgrade puts back; and wallpaper programs started from the user's own configuration that Regolith paints over.

## How it is detected

From files, for each installed session with a home, on the prediction of what the session's look loader writes (see [the loader prediction](../architecture.md#gsettings)). "The chosen picture" is the effective `org.gnome.desktop.background picture-uri` when it comes from the user's database and is a `file:` URI. Two values name one picture when both are `file:` URIs with an empty or `localhost` host whose percent-decoded paths are equal (GLib and the loader spell some characters differently); other values are compared as text.

- **Replaced (i3):** `gnome-flashback` is a required component of the i3 session and the effective `org.gnome.gnome-flashback root-background` is true there, so GNOME Flashback draws `org.gnome.desktop.background`; the i3 look writes `picture-uri`, and not the chosen picture (`none`, the look's colour background, is never the same picture). It happens at the next login when `~/.config/regolith3/flags` does not exist, otherwise when `regolith-look refresh` or `set` next runs.
- **Never shown (sway):** sway draws its background from the resources: `regolith.wallpaper.file` as sway reads it, a leading `~` replaced by the home, resolved to a regular file (or no picture). When that is neither the chosen picture nor the picture of the effective `picture-uri-dark` (the other half of a Default/Dark pair), sway never shows the chosen picture.
- Both kinds about the chosen picture are **one finding**, about the sessions concerned, whose message names each session's consequence. Its evidence is the user's database, then the resource line behind what each session draws instead.
- **Package file:** the picture a session draws (for i3 the file the effective `picture-uri` names while Flashback draws, for sway its resolved wallpaper file) is a file of an installed package, by the package file lists with diversions applied, whose bytes no longer match the package's md5sums. One finding per path names the package and says that an upgrade or reinstall brings the package's picture back; its evidence is the file with its package, then where the picture is named. Report-only.
- **Setter:** a statement in a configuration file in the home that sets a wallpaper the session draws over. In sway: `output <name|*> bg|background …`, or an `exec`/`exec_always` running `swaybg`, `swww` or `wpaperd`, while the sway configuration runs `regolith-set-swaybg` from an `exec_always` and the sway resources give a non-empty `regolith.wallpaper.file` or `regolith.wallpaper.color.primary`. In i3: an `exec`/`exec_always` running `nitrogen`, `feh`, `hsetroot`, `xwallpaper`, `xsetroot` or `variety` while Flashback draws the root window's background. One finding per statement; its evidence is the statement's file and line, then what draws over it (the `regolith-set-swaybg` line, or the layer that turns `root-background` on). Report-only.
- Every finding is a warning.

## Fix

For the replaced and never-shown finding: set `regolith.wallpaper.file` in `~/.config/regolith3/Xresources` to the chosen picture's decoded absolute path, and `regolith.wallpaper.options` to the effective `picture-options` when it differs from what the loader would write for it (the look's `regolith.wallpaper.options`, or `wallpaper`). For each key the value on the last literal `name:` line is changed; without such a line one is appended, and the file is created when it does not exist. The change goes through the home transaction, so `undo` restores the file; both sessions then draw the picture, and the next `regolith-look refresh` keeps it. Guided: the change is shown and applied only after you confirm.

The finding is a manual item instead when the file has a preprocessor line (`#` as a line's first non-blank character), when the chosen picture is not a regular file inside the root, or when its path holds a byte outside `[A-Za-z0-9/._+,@%=~ -]` or starts or ends with a blank. The package-file and setter findings are report-only.

## Sources

- https://github.com/regolith-linux/regolith-desktop/issues/630
- https://github.com/regolith-linux/regolith-desktop/issues/623
- https://github.com/regolith-linux/regolith-desktop/issues/421
- https://github.com/regolith-linux/regolith-desktop/issues/344
