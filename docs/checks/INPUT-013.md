# INPUT-013: A second touchpad gesture handler starts

| | |
|---|---|
| Area | INPUT |
| Sessions | i3 (X11), sway (Wayland) |
| Releases | Regolith 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

| Kind | Severity | Meaning |
|---|---|---|
| `second-handler` | warning | Another gesture program starts alongside the Regolith gesture handler. |
| `not-in-input-group` | info | The home owner lacks input group membership, so libinput-gestures cannot read the touchpad. |

## How it is detected

The check follows loaded exec lines and bindings, effective autostart entries and enabled home user units. It looks for `libinput-gestures`, `touchegg`, `fusuma`, `gebaar` and `lisgd` when i3 launches the installed helper or a gesture-capable rwm client with its gestures module enabled, or when sway loads its packaged gesture partial. When touchegg ships a system unit, i3 needs both an enabled system service and a started client. The home directory's numeric owner identifies the passwd account for the `input` group check.

## Fix

Use the evidence to identify the relevant configuration or startup entry. The doctor leaves the files intact.

## Sources

- https://github.com/bulletmark/libinput-gestures
- https://github.com/JoseExposito/touchegg
