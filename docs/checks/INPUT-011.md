# INPUT-011: sway touchpad swipes differ from the packaged bindings

| | |
|---|---|
| Area | INPUT |
| Sessions | sway (Wayland) |
| Releases | Regolith 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

| Kind | Severity | Meaning |
|---|---|---|
| `overridden` | warning | A home swipe overrides a packaged swipe. |
| `no-effect` | info | A packaged exact binding still wins for the overlapping swipe. |
| `no-look` | info | When sway loads its packaged partial and i3 starts a handler from its packaged partial, the packaged sway launcher omits the stylesheet supplied by i3. |

## How it is detected

The check compares home `bindgesture` lines with the packaged exact bindings. A matching device-specific binding takes precedence over a default-input binding. When sway loads its packaged partial and i3 starts a handler from its packaged partial, the check compares the stylesheet arguments in the packaged ilia launcher defaults. The Debian and Ubuntu Regolith 3.5 stable and testing partials omit the stylesheet on sway.

## Fix

Use the evidence to identify the relevant configuration or startup entry. The doctor leaves the files intact.

## Sources

- https://man.archlinux.org/man/sway.5.en
- https://github.com/regolith-linux/regolith-sway-touchpad-gestures
