# MEDIA-003: A second automounter starts

| | |
|---|---|
| Area | MEDIA |
| Sessions | i3 (X11), sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A startup command activates a second removable-media mounter in a
session whose own mounter is working. That can produce competing mounts,
duplicate folder windows or extra prompts.

## How it is detected

The doctor uses the same startup sources as [AUTO-002](AUTO-002.md)
and reports each relevant program once per session. These programs are
owned by MEDIA-003, including when more than one path starts them.
The arguments to the startup command decide. The programs' private
configuration is outside the check.

| Kind | When |
|---|---|
| `udiskie` | Automount is on by default. Its last explicit automount switch takes precedence. |
| `devmon` | The command starts its daemon with mounting enabled, rather than running an individual action or printing help. |
| `pcmanfm` | Its arguments request desktop or daemon operation. |

Thunar, thunar-volman, caja and spacefm use their own settings.
[SES-013](SES-013.md) owns nemo-desktop and xfdesktop.
[MEDIA-001](MEDIA-001.md) supplies the status of the session's mounter.

## Fix

Review the recorded command. Disable automounting for the extra program
or keep only the automounter you intend to use.

## Sources

- https://github.com/coldfix/udiskie
- https://github.com/IgnorantGuru/udevil
- https://github.com/lxde/pcmanfm
