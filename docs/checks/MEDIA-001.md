# MEDIA-001: Removable media do not mount

| | |
|---|---|
| Area | MEDIA |
| Sessions | i3 (X11), sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

An installed session has lost part of the chain it needs to mount a
USB drive, SD card or other removable volume. On Fedora, missing
recommended phone and camera backends are reported independently.

## How it is detected

MEDIA checks apply to sessions recorded in the package database on roots
that have the media-handling schema or list its package,
`gsettings-desktop-schemas`, as installed.
The effective `automount` setting must be on for the session warning.
The first applicable warning in the table wins. The settings reader
uses the session's desktop names when resolving schema overrides.

| Kind | When |
|---|---|
| `automount-manager` | In i3, GNOME Flashback cannot start its automount manager or its setting is off or unavailable. |
| `powerd-not-started` | In sway, the daemon's user unit would fail to start, as diagnosed by [PWR-005](PWR-005.md). |
| `no-automount` | In sway, the daemon has no automount module. |
| `no-schema` | In sway, the schema package is recorded as installed and the media-handling schema is missing. With no schema there is no default, so the check treats the automount setting as on. |
| `no-monitor` | In sway, the GVfs udisks2 volume monitor file is missing. |
| `udisks2` | The package is missing or either system or runtime configuration masks its service. |
| `phone-camera` | The installed Fedora desktop package recommends a missing `gvfs-mtp` or `gvfs-gphoto2` backend. |

Roots without those RPM recommendations are outside the backend check.
The doctor reads the literal `removable media won't be mounted` from
`/usr/bin/regolith-powerd` as the automount capability marker.
`You have just inserted a medium with` marks the prompt capability used
by [MEDIA-002](MEDIA-002.md). [MEDIA-004](MEDIA-004.md) checks the presence
of powerd's system passphrase prompter. [PKG-004](PKG-004.md) diagnoses
missing providers for features selected in the root configurations.

## Fix

Use the recorded cause to check the component, dependency or service.
For a missing volume monitor, inspect the GVfs installation
(`gvfs-daemons` supplies the file on Debian-family systems).

## Sources

- https://github.com/regolith-linux/regolith-powerd
- https://gitlab.gnome.org/GNOME/gnome-flashback
- https://gitlab.gnome.org/GNOME/gvfs
