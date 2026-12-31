# DISP-012: xrandr layout commands that the session undoes or ignores

| | |
|---|---|
| Area | DISP |
| Sessions | i3 (X11), sway (Wayland) |
| Releases | Regolith 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A monitor layout set with `xrandr`, `autorandr` or an arandr script under `~/.screenlayout/` does not last in Regolith. In the i3 session GNOME Flashback re-applies its stored or default layout at the next hotplug, resume or Settings apply. In the sway session the command reaches only Xwayland's outputs and has no effect on the Wayland ones.

## How it is detected

From files, for each installed session:

- the `exec` and `exec_always` lines of the user files the session loads (the user's root configuration and user partials, common and session folders);
- the `bindsym` and `bindcode` bindings of those files whose command runs `exec`;
- in the i3 session, the lines that start in the first column of the X11 login scripts of the root's start-up family (as KBD-003 reads them; sourced files are not followed). On the Xsession (Debian) family, where `/etc/X11/Xsession.d` is a directory, these are `~/.xprofile` and `~/.xsessionrc`. On the Xinit (Fedora) family, where there is no `/etc/X11/Xsession.d` and `/etc/X11/xinit/xinitrc-common` exists, Fedora's `/etc/X11/xinit/Xsession` reads neither file, so no line of `~/.xprofile` or `~/.xsessionrc` is judged and nothing is said about them; `~/.profile` is not read on either family.

A line counts when its program (CFG-006's normalisation: `--no-startup-id`, `env NAME=value` and `systemd-run --user --scope` dropped, quotes removed, the base name of the first word) is `xrandr` with a layout option (`--output` with any of `--auto`, `--below`, `--left-of`, `--mode`, `--off`, `--pos`, `--primary`, `--rate`, `--reflect`, `--right-of`, `--rotate`, `--same-as`, `--scale`, `--transform`; or `--fb`), `autorandr` with any arguments, or a program whose path (a leading `~` expanded to the home) lies under the home's `.screenlayout/` folder; the script is not read.

One finding per line and session (a line in the common folder gives one for each session), with the line as evidence: a **warning** in both sessions, or **info** for a binding whose xrandr arguments only switch one output off or on (`--output NAME` with `--off` or `--auto`, nothing else). The command is quoted as KBD-003 quotes it: the text after `exec` for a configuration line, the whole command for a binding, the line for a login file.

DISP-006 keeps judging the live layout; this check reads files only.

## Fix

Report-only. In the i3 session, save the layout in Settings ▸ Displays, where GNOME Flashback keeps it. In the sway session, use Settings ▸ Displays or an `output` line in the sway configuration.

## Sources

- https://github.com/regolith-linux/regolith-desktop/issues/404
- https://github.com/regolith-linux/regolith-desktop/issues/83
- https://github.com/regolith-linux/regolith-compositor-xcompmgr/issues/2
