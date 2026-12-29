# FLAT-004: Flatpak applications have no secret store, or a different one than the host

| | |
|---|---|
| Area | FLAT |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

Sandboxed applications that cannot save passwords at all in a session, or that save them in another keyring than the host's applications use, so a password stored on one side is missing on the other.

## How it is detected

A sandboxed application saves secrets through the Secret portal whenever the portal has a backend for it; only without one does it reach the host's `org.freedesktop.secrets` service directly, and then only with a `talk` or `own` session bus permission (runtime, application, then overrides). The backend is the one the session's portal configuration picks, read with the portal model PORT-001 to PORT-005 use, so i3 and sway may differ. The host provider is the one SES-018 decides.

The check runs only where an application is installed. The kinds, per session:

- `no-backend` (warning): the portal has no Secret backend, PORT-001 says nothing about the session's Secret line, and some installed applications lack the bus permission. The evidence is the portal configuration line that decides (else the configuration file, else a note that none applies), then those applications.
- `split-store` (info): gnome-keyring's portal backend is chosen while the host provider is oo7-daemon. The evidence is the deciding portal line, then the provider's D-Bus activation file. The oo7 portal backend stores through the host provider, so it never splits; other backends, or no known provider, give nothing.

## Fix

Pick a Secret backend that stores where the host's applications do, in the session's portal configuration. Report-only: the doctor changes nothing.

## Sources

- https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.Secret.html
- https://github.com/bilelmoussaoui/oo7
