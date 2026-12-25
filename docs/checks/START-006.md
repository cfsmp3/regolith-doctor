# START-006: A console start that never brings its session up

| | |
|---|---|
| Area | START |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | all |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A launcher or a direct `gnome-session` call started from a text console that cannot bring its session up. A text-console login records the session type `tty`; when nothing sets `XDG_SESSION_TYPE` before gnome-session starts, the session's units, which are conditioned on the type, do not start the session.

## How it is detected

A console start is one of:

- a line START-004 judges;
- the start file at the end of the startx route, whenever the family's xinit package (`xinit`, `xorg-x11-xinit`) is installed, whether or not a login line calls `startx`;
- the client named by a `startx` or `xinit` line START-004 judges, which takes the start file's place for that line.

An X11 start counts only under an X server, so only through `startx` or `xinit`. A console start that runs `/usr/bin/regolith-session-x11-launch`, `/usr/bin/regolith-session-wayland-launch` or `gnome-session --session=regolith-x11` resp. `--session=regolith-wayland` is judged when all of these hold:

1. the launcher file lacks the line `export XDG_SESSION_TYPE=x11` resp. `export XDG_SESSION_TYPE=wayland` (a direct call meets this by itself);
2. no top-level assignment `XDG_SESSION_TYPE=<that type>`, exported or not, stands before the call;
3. gnome-session runs systemd-managed: for a launcher, the `VERSION_CODENAME` of `/etc/os-release` is neither `jammy` nor `bookworm`; for a direct call, it passes no `--builtin`.

What happens then is read from the bytes of the installed gnome-session, never from its version:

- `/usr/bin/gnome-session` contains `Launched from the TTY. Launching a Wayland session`: the type becomes `wayland` and `regolith-x11.service`, conditioned on `XDG_SESSION_TYPE=x11`, does not run, so an X11 start brings up GNOME Flashback without i3 (an error); a Wayland start is fine;
- else `/usr/libexec/gnome-session-binary` contains `Falling back to non-systemd startup procedure`: the session manager starts the session itself; nothing is reported;
- else `/usr/bin/gnome-session` exists: it asks for `gnome-session-tty@regolith-x11.target` resp. `gnome-session-tty@regolith-wayland.target`, which nothing provides, and aborts (an error for both sessions);
- else nothing is reported.

One error is reported per line that invokes the launcher or calls gnome-session, however many console paths lead to it. The evidence starts with that line, then names the `startx` login lines that lead to it, the launcher file, the `VERSION_CODENAME` line of `/etc/os-release`, an earlier `XDG_SESSION_TYPE` assignment with another value, `/usr/bin/gnome-session` and, when the type becomes `wayland`, the `ConditionEnvironment=` line of `regolith-x11.service` found on the user unit search path.

## Fix

Set `export XDG_SESSION_TYPE=x11` (or `wayland`) above the line that starts the session, or start the session from the display manager.

## Sources

- https://gitlab.gnome.org/GNOME/gnome-session
- https://github.com/regolith-linux/regolith-session
