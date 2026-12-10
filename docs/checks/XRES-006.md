# XRES-006: Selected look or a file a look setting names cannot load

| | |
|---|---|
| Area | XRES |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | guided (a look's include targets); report-only otherwise |
| Status | implemented |

## What it detects

`regolith.look.path` selects a look that cannot load, so the session silently uses another look or none, or does not start at all; or no look is installed at all. Older i3xrocks versions crashed with exit code 139 then. Also a wallpaper setting in the home, `regolith.wallpaper.file` or `regolith.lockscreen.wallpaper.file`, that names a path where nothing exists: the session logs `Path to wallpaper file (…) is invalid` (and, in sway, `regolith-set-swaybg: regolith.wallpaper.file: no such file`) and shows no picture from it. And a setting in the home that names a file inside another user's home, where nothing exists for this user, as happens with resource files copied from someone else's dotfiles: `ilia.stylesheet`, `rofi.theme`, `regolith.compositor.picom.config`, `regolith.compositor.compton.config` or `regolith.look.loader`.

## How it is detected

The check runs when `regolith-session-common` is installed, with or without a home. It follows each session's look selection (see [cli.md](../cli.md#keys)): i3 finds the setting with the X resource manager's matching and reads the value as Xlib decodes it, with one pair of surrounding quotes removed; sway reads exactly `regolith.look.path`, as stored, in each of its two passes. Each of these is reported at the line of the setting, for the sessions it affects:

- the path is not an existing directory: the default look loads instead (warning). A relative path is read from the home, as the session scripts test it with `[ -d ]` from their working directory, the home; a path with `..` is resolved as the kernel does, so every folder before a `..` must exist;
- the look's `root`, or a file it includes, has an `#include` whose target the preprocessor does not find: it looks for a quoted target next to the including file, then in `~/.config/regolith3/Xresources.d` (the session's `-I`), and for an angled one in that folder only, resolving each path as the kernel does (`Xresources.d/../looks/jb/i3xrocks` names nothing when `Xresources.d` does not exist). The preprocessor stops with a fatal error, `xrdb` (i3) or `trawldb` (sway) fails, and with it the session start script, which runs with `set -e`: the session stops at login and no session starts (error, with the include as second evidence);
- the setting can be read only by i3, because the value is quoted or the entry is a loose pattern (`regolith*look.path`): sway loads the default look (warning; sessions: sway);
- the path is a folder without a `root` file: no look loads at all (error).

No look folder at all, neither under `/usr/share/regolith-look` nor under `~/.config/regolith3/looks`, is an error at `/usr/share/regolith-look` for the sessions that load no look.

`regolith.wallpaper.file` and `regolith.lockscreen.wallpaper.file` are judged when the setting each session ends up with comes from a file in the home (a look's own wallpaper is not the user's to fix). Each session reads the value as its loader does: i3 as `xrescat` prints it, sway exactly as stored. A leading `~`, alone or before `/`, stands for the home, as the loader expands it. No variable is expanded: a value starting with `$`, such as `$HOME/Pictures/wall.png`, is a path relative to the home, where the session starts, so the loader looks for a folder named `$HOME` there (sway logs `regolith-set-swaybg: regolith.wallpaper.file: no such file: '$HOME/…'`). When nothing exists at the path, a warning at the line of the setting names the path (and the expanded path, for `~`; where the session looks, for a variable) and the sessions it affects. Any other relative path, which depends on the directory the session starts in, and an empty value are not judged; a folder counts as existing, since the sway session and the i3 wallpaper-folder helper show its pictures in turn.

The other settings that name a file are judged the same way, when the setting comes from a file in the home, in the sessions that read it: `ilia.stylesheet` and `regolith.look.loader` in both (the launcher bindings, `regolith-ftue`, the session scripts and `regolith-look`), `rofi.theme` in the sessions whose window manager configuration reads it with `set_from_resource` (`20_rofi` of regolith-i3-rofi), and the two compositor settings in i3, while the compositor's own file in the home (`~/.config/regolith3/picom/config`, `~/.config/regolith3/compton/config`), which the compositor reads first, does not exist. A warning names the path and the other home when the path is absolute, lies in a folder next to the home (`/home/<name>/…` for the home `/home/user`, `<name>` not being `user`; a home directly under `/` has none), and nothing exists there. Paths in the user's own home, `~` paths, relative paths and other missing paths are not judged here.

A fallback to the default look is a warning because the session still starts with a complete look: the session scripts merge the default look's `root` when `regolith.look.path` names no directory. A folder without `root`, or no look at all, leaves the window manager and the bar on their built-in defaults, which is an error.

## Fix

The advice is `regolith-look set <name>`; for a folder of `/usr/share/regolith-look`, the finding also names the package that installs it, `regolith-look-<name>`, when the enabled Regolith repositories offer it. On an apt system that is when one of apt's downloaded lists (`/var/lib/apt/lists/*_Packages`) holds the package, or when there is no list at all; on an rpm system see BAR-002 for how the doctor reads what the repositories offer. When they are known not to offer it (a look installed by hand, such as a catppuccin flavour, has no package), the advice is to choose an installed look or to put the look's files into `~/.config/regolith3/looks/<name>`, and when the doctor cannot tell, it says how to check (`dnf list 'regolith-look-*'`). For a wallpaper path where nothing exists, the advice is to correct the path in the file that sets it, or to remove the line (for a path starting with `$HOME/` or `${HOME}/`, to write `~/` instead, which the loader expands; for another variable, to write the full path); for a path inside another user's home, to replace it with a path in the user's home, or to remove the line. For a look whose include stops the session, the fix rewrites, in the home file that holds the include, every quoted include target the preprocessor does not find but a reader of the line would, taking its `..` lexically (as written relative to a `-I` folder that does not exist): to the file's path relative to the including file when the file lies below that file's folder (`#include "../looks/jb/i3xrocks"` in `looks/jb/root` becomes `#include "i3xrocks"`), otherwise to its absolute path. Guided: applied only after confirmation, and offered only when the include that stops the session is among those rewritten; otherwise the advice is to correct the target or choose another look. For a wallpaper path starting with `$HOME/` or `${HOME}/` where, read with `~` instead, something exists for every session the setting affects, the fix writes `~` in place of the variable in the setting (`$HOME/dotfiles/assets/wall.jpg` becomes `~/dotfiles/assets/wall.jpg`). Guided: applied only after confirmation; when nothing exists at the `~` path either, or the value does not start the line that way (in quotes, for example), the advice only. Everything else is report-only: the doctor changes nothing (`manual` in a fix plan).

## Sources

- https://github.com/regolith-linux/regolith-desktop/issues/1042
- https://github.com/regolith-linux/regolith-desktop/issues/728
- https://github.com/orgs/regolith-linux/discussions/673
