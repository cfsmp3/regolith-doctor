# LNCH-001: Programs on the user's PATH are not on the session's PATH

| | |
|---|---|
| Area | LNCH |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | guided |
| Status | implemented |

## What it detects

A program works in a terminal but not from the launcher, a key binding or autostart, because the directory holding it is added to `PATH` only by a file the graphical session does not read.

## How it is detected

The doctor skips builtin sessions from Regolith 3.0 and 3.1 with reason `needs-3.2-session`.

The doctor works from its model of each Regolith session that is installed (see the session model in [architecture](../architecture.md) and the `session` command in [cli](../cli.md)); with no Regolith session package installed it reports nothing. One finding per cause names every session it affects. The programs are the ones started autostart entries name (looked up on the session's `PATH`), the listed applications' `Exec` programs and the `exec` programs of the installed partials (both looked up on the window manager's `PATH`). For one that is not found, the doctor looks in the directories that only these files add to `PATH`: a user `environment.d` file (the login environment always replaces `PATH`), `~/.bashrc`, `~/.zshrc`, and the user's profiles the session does not read (the i3 session reads `~/.profile`, `~/.xprofile` and `~/.xsessionrc`; the sway session reads what the login shell reads, so `~/.profile` is not read when `~/.bash_profile` exists). One warning per program and directory, naming the sessions affected, at the line that adds the directory. A `PATH` directory the doctor may not look into (for example one under another user's home with mode 0750, which a copied `~/.profile` can name) is skipped: a program that could be there counts as found, and that directory is never named as the place of a program.

## Fix

The doctor appends exactly `export PATH="<dir>:$PATH"` (the directory written as `$HOME/…` when it is under the home) to every profile file the affected sessions read: `~/.profile` for i3; for sway the first of `~/.bash_profile`, `~/.bash_login` and `~/.profile` that exists (`~/.profile` when none does) with bash, `~/.zprofile` with zsh, `~/.profile` with any other shell. A file that does not exist is created, but not through a link or over a link that leads nowhere: then this fix is skipped (`through-link` or `occupied`), the others apply and `fix` exits with 2, and you add the line yourself; a file both sessions read changes once; a last line without a newline gets one first. With a `nologin` or `false` shell for sway the fix is left to you. Guided: applied after you confirm.

## Sources

- https://github.com/regolith-linux/ilia/issues/95
- https://github.com/regolith-linux/regolith-desktop/issues/958
- https://github.com/regolith-linux/ilia/issues/41
- https://github.com/regolith-linux/ilia/issues/30
