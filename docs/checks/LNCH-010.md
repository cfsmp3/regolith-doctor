# LNCH-010: The browser shortcut opens nothing

| | |
|---|---|
| Area | LNCH |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

Super+Shift+Enter asks xdg-settings for a browser, but the helper, a usable default or a launchable desktop entry is missing.

## How it is detected

The browser command comes from the per-session `wm.program.browser` resource or the default configured by the launcher. An empty sway resource uses the default. When the command obtains its browser from xdg-settings, the doctor resolves the helper on the window manager’s `PATH`, predicts the answer and checks the desktop entry as gtk-launch does. A failing `TryExec` or `Exec` falls through to the next copy. A loadable `Hidden=true` copy prevents a lower copy from opening.

Warnings are `no-helper` for the missing helper, `no-default` for an unresolved configured choice or unmapped `BROWSER` with an empty prediction, and `unlaunchable` for a predicted ID that gtk-launch refuses.

## Fix

The doctor reports the deciding input and leaves any change to you.

## Sources

- https://github.com/regolith-linux/regolith-wm-config
- https://specifications.freedesktop.org/mime-apps-spec/latest/
- https://gitlab.freedesktop.org/xdg/xdg-utils
