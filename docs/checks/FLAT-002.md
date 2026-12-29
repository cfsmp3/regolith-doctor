# FLAT-002: A Flatpak application cannot open a window in the session

| | |
|---|---|
| Area | FLAT |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A Flatpak application that asks for a display socket but gets none in a session: a Wayland-only application in i3, which has no Wayland socket; an X11-only application in sway with XWayland turned off; or an application whose display sockets an override took away.

## How it is detected

The applications looked at are the ones a session starts and that resolve to a deployment (as FLAT-001 resolves them), judged in that session, and the installed applications with a visible desktop entry in an installation's `exports/share/applications`, whose current deployment is judged in every session. Each deployment is judged once per session.

The sockets come from the runtime's metadata, then the application's, then the system overrides (`overrides/global` and `overrides/<id>` of the default system installation, for an application deployed in any system installation), then the user's. Each `sockets=` entry sets its socket and `!name` clears it. From flatpak 1.18 on, `!x11` also clears `fallback-x11`; earlier releases leave it.

An application with none of `x11`, `fallback-x11` and `wayland` is not judged. Wayland is there in sway when `wayland` is set. X11 needs an X display: i3 always has one, sway unless its `wm.xwayland.mode` reads `disable`. Before flatpak 1.18, `fallback-x11` gives X11 only when Wayland was not given, and `x11` gives it otherwise; from 1.18 on, `x11` gives it, and `fallback-x11` only in a session without Wayland, i3.

The kinds:

- `override`: the runtime and application alone would reach a display, the overrides remove it. The evidence names the last override whose `sockets=` line changed a display socket, then the deployment's own `sockets=` line.
- `no-display-i3` or `no-display-sway`: the application's own permissions never reach a display there. The evidence names the deployment's `sockets=` line, or the runtime's when the application has none.

In sway the evidence ends with where the XWayland mode comes from.

## Fix

Give the application a socket the session serves (`flatpak override --user --socket=...`), remove the override, or turn XWayland on. Report-only: the doctor changes nothing.

## Sources

- https://docs.flatpak.org/en/latest/sandbox-permissions.html
- https://github.com/flatpak/flatpak/blob/b4c53a4cfffd5dd471589249e35be6ab9e08b6a5/NEWS
