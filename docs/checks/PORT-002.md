# PORT-002: Portal does not answer FileChooser or Settings requests

| | |
|---|---|
| Area | PORT |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.5 |
| Needs | a running session, or a snapshot of one (`--snapshot`) |
| Fix class | report-only |
| Status | implemented |

## What it detects

`org.freedesktop.portal.Desktop` cannot be reached, or reading the colour scheme through its Settings interface fails, so file dialogs and dark mode break in sandboxed and GTK4 applications.

## How it is detected

When `xdg-desktop-portal` is installed, the doctor asks the session bus, each call with a 5 s timeout. One error per failure, naming the session:

- the name has no owner and the bus cannot activate it (then nothing else is judged);
- `ReadOne("org.freedesktop.appearance", "color-scheme")` on the portal's Settings interface returns an error (the evidence names the error and its message) or does not answer in time (noted as a timeout). When the first read times out, the doctor asks once more and waits up to 20 s: right after login the portal may still be starting its backends, and a portal that answers then is not reported;
- the portal object's introspection does not offer `org.freedesktop.portal.FileChooser`.

The evidence is the portal probe (`bus.portal`). The answer is the same in both sessions.

## Fix

The doctor reports which call failed. Report-only: nothing is changed.

## Sources

- https://github.com/regolith-linux/regolith-desktop/issues/1114
- https://github.com/regolith-linux/xdg-desktop-portal-regolith/issues/17
