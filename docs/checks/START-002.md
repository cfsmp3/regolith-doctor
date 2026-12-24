# START-002: A start file calls gnome-session directly

| | |
|---|---|
| Area | START |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | all |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A direct call can pass an unsupported option or omit part of the Regolith environment.

## How it is detected

For a direct `gnome-session` call with `--session` naming
`regolith-x11` or `regolith-wayland`, check each applicable cause:

- For `--builtin`, look for the string
  `Use builtin session management (rather than the systemd based one)`
  in `/usr/libexec/gnome-session-binary`, falling back to
  `/usr/bin/gnome-session` if absent. An existing binary without the
  marker triggers an error.
- Compare the earlier `XDG_CONFIG_DIRS` assignment with the session's
  `/etc/xdg/xdg-regolith-x11` or `/etc/xdg/xdg-regolith-wayland`. If
  the directory exists and the start omits it, the warning lists the
  entries found there. Both sessions can have an
  `autostart/picom.desktop` mask. X11 also uses
  `gtk-3.0/settings.ini` and the `regolith3` settings layer.
- Compare an earlier `XDG_CURRENT_DESKTOP` assignment with
  `Regolith:GNOME-Flashback:GNOME` or `Regolith-Wayland:GNOME:sway`.
  A different value produces an info finding.

## Fix

Use `/usr/bin/regolith-session-x11-launch` or `/usr/bin/regolith-session-wayland-launch` to prepare the session environment.

## Sources

- https://gitlab.gnome.org/GNOME/gnome-session
