# INPUT-012: Touchpad swipes differ between i3 and sway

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
| `variable` | warning | sway expands a variable i3 receives literally. |
| `refused` | warning | The window manager refuses the effective resource command. |
| `one-session` | warning | A home swipe has an action in only one session. |

## How it is detected

The check reads the effective `wm.guesture.swipe.*` resource values from both configurations and uses the same command grammar as [CFG-018](CFG-018.md). It compares additional explicitly defined swipes against the gestures that would run in the other session, including non-exact sway bindings.

The comparison requires sway to load its packaged gesture partial and i3 to launch the installed helper or a gesture-capable rwm client with its gestures module enabled.

## Fix

Use the evidence to identify the relevant configuration or startup entry. The doctor leaves the files intact.

## Sources

- https://github.com/regolith-linux/regolith-wm-config
- https://man.archlinux.org/man/sway.5.en
