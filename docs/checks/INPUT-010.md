# INPUT-010: i3 touchpad swipes cannot reach their handler

| | |
|---|---|
| Area | INPUT |
| Sessions | i3 (X11) |
| Releases | Regolith 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

| Kind | Severity | Meaning |
|---|---|---|
| `not-started` | warning | The package, loaded partial, rwm client or module leaves no working start. An enabled rwm start with a gesture-capable client can provide swipes without the helper package. |
| `old-server` | warning | The real Xorg binary lacks the gesture-event marker. |
| `held` | warning | Both starters use the same display selection and one remains idle. |

## How it is detected

The loaded i3 configuration identifies the Python helper and `rwm gestures` launch lines. The check considers the gestures packages, replacement partials, and the rwm client marker in `/usr/bin/rwm`. It reads rwm's packaged, system and user drop-ins in that order. Higher-priority files replace matching filenames before the remaining files are applied in name order. Xorg support is checked in the real server binary.

## Fix

Use the evidence to identify the relevant configuration or startup entry. The doctor leaves the files intact.

## Sources

- https://github.com/regolith-linux/regolith-wm-config
- https://github.com/regolith-linux/rwm
