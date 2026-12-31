# INPUT-009: Pen and touch commands do not take effect as configured

| | |
|---|---|
| Area | INPUT |
| Sessions | i3, sway |
| Releases | Regolith 3.0 and later |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A user command configures an X11 pen or touchscreen but the session limits what it can reach, lacks the tablet driver, or reapplies its own settings.

## How it is detected

The doctor uses the effective user window manager configuration, X11 login files and started user autostart entries. The X11 login files follow the session's start-up family: the first-column lines of `~/.xprofile` and `~/.xsessionrc` on the Xsession (Debian) family, where `/etc/X11/Xsession.d` is a directory; none on the Xinit (Fedora) family, where there is no `/etc/X11/Xsession.d` and `/etc/X11/xinit/xinitrc-common` exists, because Fedora's `/etc/X11/xinit/Xsession` reads neither file (an `xinput` line there is not judged). It recognises direct `xsetwacom` settings and `xinput` mapping commands. The X11 diagnosis uses the package database, the installed Flashback build and any configured output mappings. In sway, X11 commands can reach Xwayland devices only. Builtin sway sessions from Regolith 3.0 and 3.1 are skipped.

The sway command reader includes `bindsym`, `bindcode` and `bindswitch` bindings retained by the configuration model. Gesture bindings are outside this check's scope.

## Fix

Use the native sway input configuration in sway. In X11 review the GNOME device settings or the wacom driver, as the finding indicates.

## Sources

- https://github.com/regolith-linux/regolith-inputd
- https://github.com/regolith-linux/gnome-flashback
