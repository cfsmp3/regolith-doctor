# INPUT-003: X11 input settings overridden by GNOME Flashback

| | |
|---|---|
| Area | INPUT |
| Sessions | i3 (X11) |
| Releases | Regolith 3.5 |
| Needs | files only |
| Fix class | guided |
| Status | implemented |

## What it detects

A libinput option or an xinput property write asks for a setting that GNOME Flashback's input-settings module replaces.

## How it is detected

With the X11 session installed and its Flashback input mirror running, the doctor reads libinput InputClass sections for touchpads and pointers. It also reads named libinput xinput property writes from the user configuration i3 loads and from top-level lines of the X11 login scripts. The login scripts follow the session's start-up family: `~/.xprofile` and `~/.xsessionrc` on the Xsession (Debian) family, where `/etc/X11/Xsession.d` is a directory; none on the Xinit (Fedora) family, where there is no `/etc/X11/Xsession.d` and `/etc/X11/xinit/xinitrc-common` exists, because Fedora's `/etc/X11/xinit/Xsession` reads neither file (an `xinput` line there is not judged). It compares the values with the effective GNOME settings for the addressed device type. For the default click method or acceleration profile, Flashback writes the device's default.

The evidence gives the option or command line and the deciding GNOME settings origins. INPUT-001 deals with the synaptics driver. X11 key-repeat commands are outside this check.

## Fix

Where GNOME settings can express the requested value exactly, the doctor gives a command to store it and an undo. Locks and read-only dconf profiles block the fix. The doctor does not edit the option or command.

## Sources

- https://gitlab.gnome.org/GNOME/gnome-flashback
- https://man.archlinux.org/man/libinput.4
- https://man.archlinux.org/man/xinput.1
