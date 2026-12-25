# START-003: A Wayland session on a machine that only runs an X server

| | |
|---|---|
| Area | START |
| Sessions | sway (Wayland) |
| Releases | all |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

xrdp and TigerVNC start an X server. Starting the Wayland session or sway there draws an error. An unknown TigerVNC session name may select another start.

## How it is detected

For TigerVNC, read `/etc/tigervnc/vncserver-config-defaults`, the user
config, then `/etc/tigervnc/vncserver-config-mandatory`. The user
directory is `$XDG_CONFIG_HOME/tigervnc`, normally
`~/.config/tigervnc`, with `~/.vnc` as a fallback. Debian reads
literal Perl assignments in the two system files and the user's
`config.pl`, or uses the user's plain `config` if there is no Perl
file. A user `xstartup` takes precedence on Debian. Fedora reads
`key=value` settings in all three files.

An unknown name lacks a corresponding entry in `/usr/share/xsessions`.
Debian judges the name if a matching program exists in `/usr/bin`.
When it does not, `/etc/X11/Xsession` finds no program for the word
and falls back to its default start: `~/.xsession` or `~/.Xsession`
when `allow-user-xsession` lets it, else the `x-session-manager`,
`x-window-manager` and `x-terminal-emulator` alternatives. The finding
then names the start that fallback reaches, or `/etc/X11/Xsession`
when nothing resolves, and the evidence names it too. A value of more
than one word is not judged. Fedora chooses the desktop file whose
name sorts first. The finding names the configured value and the
result, with the `session=` line first in the evidence. A fallback to
the Regolith X11 launcher is informational.

## Fix

For X11 use `/usr/bin/regolith-session-x11-launch` or select `regolith-x11` in TigerVNC. Use `wayvnc` for access to sway.

## Sources

- https://tigervnc.org/
