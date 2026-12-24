# START-005: xrdp opens another desktop

| | |
|---|---|
| Area | START |
| Sessions | i3 (X11) |
| Releases | all |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

An uncustomized xrdp start can open another desktop.

## How it is detected

When xrdp is installed, look for a user `~/startwm.sh` or a stock
delegation to bare Xsession. On Debian, classify the final start in
`/etc/xrdp/startwm.sh`, including its closing `/bin/sh /etc/X11/Xsession` call.
The stock Fedora route enters through
`/usr/libexec/xrdp/startwm-bash.sh` and uses the
`. /etc/X11/xinit/Xsession` line in `/usr/libexec/xrdp/startwm.sh`
to identify the delegation. A user Xsession or Xclients start also takes
precedence over the system desktop.

On Debian, read `/etc/X11/Xsession.options` and its sorted
`Xsession.options.d/*.conf` drop-ins. The last
`allow-user-xsession` or `no-allow-user-xsession` option determines
whether user Xsession files are allowed. The system default comes from
`/etc/alternatives/x-session-manager` with window-manager and terminal
fallbacks. On Fedora, follow `/etc/X11/xinit/Xclients` and its
`DESKTOP` preference in `/etc/sysconfig/desktop`. If that choice cannot
run, the fallback tries `gnome-session`, `mate-session`, `startplasma-x11`,
`startlxde`, `twm` and `xterm` in order, then the Xclients failsafe.
The warning names the resulting start.

## Fix

Use `exec /usr/bin/regolith-session-x11-launch` in `~/.xsession` (executable on Fedora) or in an executable `~/startwm.sh`. When user Xsession files are disabled, use `~/startwm.sh`.

## Sources

- https://github.com/neutrinolabs/xrdp
