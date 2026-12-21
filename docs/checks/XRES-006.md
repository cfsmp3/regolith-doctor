# XRES-006: Selected look or a file a look setting names cannot load

| | |
|---|---|
| Area | XRES |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | guided (repairable look includes and wallpaper paths); report-only otherwise |
| Status | implemented |

## What it detects

`regolith.look.path` selects a look the session cannot use, so it falls back to the default look or skips the selected look's resources and keeps loading the other resources. The check also detects when no look is installed. A wallpaper setting, `regolith.wallpaper.file` or `regolith.lockscreen.wallpaper.file`, can name a path where nothing exists: the session logs `Path to wallpaper file (…) is invalid` (and, in sway, `regolith-set-swaybg: regolith.wallpaper.file: no such file`) and shows no picture from it. The check also warns about settings that point to nonexistent files in another user's home, as can happen with copied dotfiles: `ilia.stylesheet`, `rofi.theme`, `regolith.compositor.picom.config`, `regolith.compositor.compton.config` or `regolith.look.loader`.

## How it is detected

The check runs when `regolith-session-common` is installed, with or without a home. It follows each session's look selection (see [cli.md](../cli.md#keys)): i3 finds the setting with the X resource manager's matching and reads the value as Xlib decodes it, with one pair of surrounding quotes removed; sway reads exactly `regolith.look.path`, as stored, in each of its two passes. Each of these is reported at the line of the setting, for the sessions it affects:

- the path is not an existing directory: the default look loads instead (warning). A relative path is read from the home, as the session scripts test it with `[ -d ]` from their working directory, the home; a path with `..` is resolved as the kernel does, so every folder before a `..` must exist;
- the selected look's `root` fails to preprocess, for example because an include is missing or cyclic. A quoted include is searched for next to the including file first, then in the session's `Xresources.d` directories: user first, then administrator directories in priority order. An angle-bracket include is searched for only in those include directories. The session drops all resources from that `root` and continues loading the other resource files. The warning names the sessions that would have used the look and marks the failed `#include` file and line, which can be in a file included by `root`;
- the setting can be read only by i3, because the value is quoted or the entry is a loose pattern (`regolith*look.path`): sway loads the default look (warning; sessions: sway);
- the folder contains neither a readable regular `root` file nor a symlink to one: the session uses the default look instead (warning).

The default is the newest directory under `/usr/share/regolith-look`, excluding names beginning with a dot. The session uses birth time to choose it and modification time if any candidate has no birth time. If there are no candidates, it tries `/usr/share/regolith-look/default`. The fallback warning names each affected session.

For a session that loads no look, the check reports a “no look is installed” error at `/usr/share/regolith-look` if neither that directory nor any `looks` directory in the session's user or administrator layers contains a look folder. A look folder in any of those layers suppresses that error.

`regolith.wallpaper.file` and `regolith.lockscreen.wallpaper.file` are judged when the setting each session ends up with comes from a file in the home or in one of the settings layers. Each session reads the value as its loader does: i3 as `xrescat` prints it, sway exactly as stored. A leading `~`, alone or before `/`, stands for the home, as the loader expands it. No variable is expanded: a value starting with `$`, such as `$HOME/Pictures/wall.png`, is a path relative to the home, where the session starts, so the loader looks for a folder named `$HOME` there (sway logs `regolith-set-swaybg: regolith.wallpaper.file: no such file: '$HOME/…'`). When nothing exists at the path, a warning at the line of the setting names the path (and the expanded path, for `~`; where the session looks, for a variable) and the sessions it affects. Any other relative path, which depends on the directory the session starts in, and an empty value are not judged; a folder counts as existing, since the sway session and the i3 wallpaper-folder helper show its pictures in turn.

The other settings that name a file are judged in the sessions that read them, when the setting comes from a file in the home or in a settings layer: `ilia.stylesheet` and `regolith.look.loader` in both (the launcher bindings, `regolith-ftue`, the session scripts and `regolith-look`), `rofi.theme` in the sessions whose window manager configuration reads it with `set_from_resource` (`20_rofi` of regolith-i3-rofi), and the two compositor settings in i3, while the compositor's own file in the home (`~/.config/regolith3/picom/config`, `~/.config/regolith3/compton/config`), which the compositor reads first, does not exist. A warning names the path and the other home when the path is absolute, lies in a sibling directory of the user's home, and nothing exists there. A home directly under `/` has no such sibling home for this check. Paths in the user's own home, `~` paths, relative paths and other missing paths are not judged here.

## Fix

The advice is to choose an installed look with `regolith-look set <name>`. For the no-look-installed error, it suggests installing a look first. For a folder of `/usr/share/regolith-look`, the finding also names the package that installs it, `regolith-look-<name>`, when the enabled Regolith repositories offer it. On an apt system that is when one of apt's downloaded lists (`/var/lib/apt/lists/*_Packages`) holds the package, or when there is no list at all; on an rpm system see BAR-002 for how the doctor reads what the repositories offer. When they are known not to offer it (a look installed by hand, such as a catppuccin flavour, has no package), the advice is to choose an installed look or to install the files for that look, and when the doctor cannot tell, it says how to check (`dnf list 'regolith-look-*'`).

For a failed look include, the guided repair rewrites quoted targets in the user file that holds the failed directive when it can find the intended file. It resolves `..` lexically for the repair, which also works when an intermediate directory does not exist. It writes a target relative to the including file when the intended file is below its directory (`#include "../looks/jb/i3xrocks"` in `looks/jb/root` becomes `#include "i3xrocks"`), or an absolute target otherwise. The fix requires confirmation and is offered only when it can rewrite the failed directive. Administrator files are never edited. When the directive cannot be repaired, the finding advises correcting the target or choosing another look.

For a missing wallpaper path, the advice is to correct the path or remove the line. If replacing a leading `$HOME/` or `${HOME}/` with `~/` produces an existing path for every affected session, the guided fix offers that correction after confirmation. It edits a user setting in place or appends the corrected resource to the affected user layers when the setting came from an administrator file. For a path inside another user's home, the advice is to replace it with a path in the user's home or remove the line. Other findings are report-only (`manual` in a fix plan).

## Sources

- https://github.com/regolith-linux/regolith-desktop/issues/1042
- https://github.com/regolith-linux/regolith-desktop/issues/728
- https://github.com/orgs/regolith-linux/discussions/673
