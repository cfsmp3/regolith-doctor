# DISP-008: A second kanshi next to Regolith's, or a kanshi configuration it never reads

| | |
|---|---|
| Area | DISP |
| Sessions | sway (Wayland) |
| Releases | Regolith 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

In the sway session regolith-displayd keeps the saved monitor layouts as kanshi profiles, and Regolith starts kanshi itself through the user unit `regolith-init-kanshi.service`, which runs `kanshi -c ~/.config/regolith3/kanshi/config`. Two things go wrong around it:

- **A second kanshi** started from the sway configuration or an autostart entry. kanshi has no single-instance guard, so the second one runs next to Regolith's and both apply profiles to the same outputs; an `exec_always` line starts one more at every sway reload.
- **kanshi's own configuration file** (`$XDG_CONFIG_HOME/kanshi/config`, else `~/.config/kanshi/config`), which a kanshi started without `-c` reads. Regolith's kanshi never reads it, so the profiles in it do nothing.

## How it is detected

From files, with the run gate of [DISP-001](DISP-001.md) (the sway session installed, `kanshi` or `regolith-displayd` installed, and a home), and only when Regolith starts kanshi itself: the user unit `regolith-init-kanshi.service` must be found by the user-unit lookup PWR-004 uses (the user's `~/.config/systemd/user`, then `/etc/systemd/user`, `/usr/local/lib/systemd/user` and `/usr/lib/systemd/user`; the first entry of the name wins, and an empty file or a link to `/dev/null` masks it) and the entry found must be a real unit file. When the unit is absent or masked, nothing is reported.

- **error**, one per line or entry: an `exec` or `exec_always` line of any file the sway session loads (root configuration, shipped and user partials alike), or an autostart entry the session model starts in the sway session, whose program is `kanshi`, whatever its arguments. The program is decided as CFG-006 decides it: a leading `--no-startup-id`, a leading `env` with its `NAME=value` words and a leading `systemd-run --user --scope` are dropped, quotes are removed, and the program is the base name of the first word left. The evidence is the line, or the entry's `.desktop` file and the line of its `Exec=` key; the message names `this line` or `autostart entry "<Name>"`, and for `exec_always` adds that every sway reload starts one more.
- **warning**: kanshi's own configuration file exists as a regular file (a link to one counts) and is none of the files the doctor's kanshi model reads from Regolith's configuration (the `-c` file and its includes), compared by the path each resolves to with every link followed. A link that leads nowhere, or links that never settle, are not a regular file. `$XDG_CONFIG_HOME` is resolved as the session model has it for the sway session, in the window manager's environment, where a kanshi started from the sway configuration runs: its first absolute entry, whether or not that directory exists; `~/.config` when it is unset, empty or holds no absolute entry; when a line the model cannot follow sets it, the warning is not given. The evidence is the default file's path, then Regolith's configuration.

The two findings are independent. User-written systemd units that launch kanshi are never findings.

These findings hold under working assumptions, outside which a situation is out of scope: Regolith's kanshi unit comes up and stays up, profiles are picked by kanshi's automatic matching (not by hand through kanshictl), a launch is judged from its command line alone, and the files the include expansion reaches are exactly the files kanshi reads.

## Fix

Report-only. For a second kanshi: drop the line or the autostart entry, since Regolith starts kanshi itself and two instances compete for the same outputs. For the unread file: move its profiles into the folder Regolith's configuration includes (`~/.config/regolith3/kanshi/profiles/`), or include the file from Regolith's configuration.

## Sources

- https://github.com/regolith-linux/regolith-displayd/blob/v0.6.0/data/regolith-init-kanshi.service
- https://gitlab.freedesktop.org/emersion/kanshi/-/blob/v1.9.0/main.c
- https://gitlab.freedesktop.org/emersion/kanshi/-/blob/v1.9.0/ipc.c
- https://github.com/regolith-linux/regolith-displayd/issues/4
- https://github.com/regolith-linux/regolith-desktop/issues/1118
