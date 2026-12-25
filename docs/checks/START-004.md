# START-004: A console-only start

| | |
|---|---|
| Area | START |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | all |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A login file line that starts Regolith, a window manager, `startx` or `xinit` only from a text console: its guard can never hold in the display manager's sessions, so the display-manager login never runs it. The finding is an info that says what the console path starts.

## How it is detected

The console login files are the ones a text-console login makes the user's login shell read, decided by the shell in the passwd file: for bash, the first existing file among `~/.bash_profile`, `~/.bash_login` and `~/.profile`; for dash or sh, `~/.profile`; for `/bin/zsh` or `/usr/bin/zsh` with the `zsh` package installed, `~/.zshenv`, `~/.zprofile` and `~/.zlogin` (only `~/.zshenv` when it assigns `ZDOTDIR`; `/etc/shells` plays no part at the console); for any other shell, none.

A line is judged when all of these hold:

- it is a top-level `exec` of a starting program: a plain `sway` or `i3`, `/usr/bin/regolith-session-x11-launch` or `/usr/bin/regolith-session-wayland-launch`, a removed launcher (as START-001 decides it), `regolith-session <type>` where `/usr/bin/regolith-session` exists, `gnome-session --session=regolith-x11` or `--session=regolith-wayland`, `startx` or `xinit`;
- at least one installed session (`regolith-session-flashback` for i3, `regolith-session-sway` for sway) reads the file, by SES-005's file sets;
- its guard is one of SES-005's guard forms (see [SES-005](SES-005.md)) and is false in every installed session that reads the file.

With the `sddm` package installed no guard is evaluated and no line is judged.

The info says what the console path starts:

- for a plain `sway` or `i3`, the configuration file it reads;
- for a removed launcher, that it is removed, and its replacement;
- for a supported launcher, that it is the supported launcher;
- for the X11 launcher, a plain `i3` or a direct X11 `gnome-session` call, also that nothing on the console path starts an X server for it;
- for `startx` or `xinit`, the start file at the end of the startx route (`~/.xinitrc` and the system xinitrc or Xclients, as START's route follows them) and what runs there, or the client named on the line (the first word before `--` that does not begin with `-`), which runs in place of the start file. Without the family's xinit package (`xinit`, `xorg-x11-xinit`) there is no route, and the info says only that the line invokes `startx` or `xinit`.

The finding is filed under the session the started program belongs to: sway for plain `sway`, the Wayland launcher, `--session=regolith-wayland` and `regolith-session wayland`; i3 for plain `i3`, the X11 launcher, `--session=regolith-x11`, `regolith-session x11`, `startx` and `xinit`; a removed launcher under its replacement's session. The login-file line comes first in the evidence, then its `if …; then` line when the guard stands there, then for a startx route the start file's line.

A line that START-006 reports gets START-006's error instead of this info. What START-001 says about the start file the route reaches is not repeated.

## Fix

Nothing needs to change for a console login. The display manager starts Regolith through `/usr/bin/regolith-session-x11-launch` or `/usr/bin/regolith-session-wayland-launch`.

## Sources

- https://github.com/regolith-linux/regolith-desktop/issues/257
- https://wiki.archlinux.org/title/Xinit#Autostart_X_at_login
