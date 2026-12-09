# XRES-006: Selected look cannot load

| | |
|---|---|
| Area | XRES |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

`regolith.look.path` selects a look that cannot load, so the session silently uses another look or none; or no look is installed at all. Older i3xrocks versions crashed with exit code 139 then.

## How it is detected

The check runs when `regolith-session-common` is installed, with or without a home. It follows each session's look selection (see [cli.md](../cli.md#keys)): i3 finds the setting with the X resource manager's matching and reads the value as Xlib decodes it, with one pair of surrounding quotes removed; sway reads exactly `regolith.look.path`, as stored, in each of its two passes. Each of these is reported at the line of the setting, for the sessions it affects:

- the path is not absolute, or is not an existing directory: the default look loads instead (warning);
- the setting can be read only by i3, because the value is quoted or the entry is a loose pattern (`regolith*look.path`): sway loads the default look (warning; sessions: sway);
- the path is a folder without a `root` file: no look loads at all (error).

No look folder at all, neither under `/usr/share/regolith-look` nor under `~/.config/regolith3/looks`, is an error at `/usr/share/regolith-look` for the sessions that load no look.

A fallback to the default look is a warning because the session still starts with a complete look: the session scripts merge the default look's `root` when `regolith.look.path` names no directory. A folder without `root`, or no look at all, leaves the window manager and the bar on their built-in defaults, which is an error.

## Fix

The advice is `regolith-look set <name>`; for a folder of `/usr/share/regolith-look`, the finding also names the package that installs it, `regolith-look-<name>`, when the enabled Regolith repositories offer it. On an apt system that is when one of apt's downloaded lists (`/var/lib/apt/lists/*_Packages`) holds the package, or when there is no list at all; on an rpm system see BAR-002 for how the doctor reads what the repositories offer. When they are known not to offer it (a look installed by hand, such as a catppuccin flavour, has no package), the advice is to choose an installed look or to put the look's files into `~/.config/regolith3/looks/<name>`, and when the doctor cannot tell, it says how to check (`dnf list 'regolith-look-*'`). Report-only: the doctor changes nothing (`manual` in a fix plan).

## Sources

- https://github.com/regolith-linux/regolith-desktop/issues/1042
- https://github.com/regolith-linux/regolith-desktop/issues/728
- https://github.com/orgs/regolith-linux/discussions/673
