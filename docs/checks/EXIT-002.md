# EXIT-002: A sway session action uses an undefined prompt

| | |
|---|---|
| Area | EXIT |
| Sessions | sway (Wayland) |
| Releases | Regolith 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A session-action entry or active inputd accelerator sends an undefined prompt variable over sway IPC.

## How it is detected

This error uses sway's longest, case-sensitive variable prefix and identifies an omitted, replaced or switched-off session partial when the configuration gives a cause.

## Fix

Restore the session keybindings partial or define the affected prompt in the active sway configuration.

## Sources

- https://github.com/swaywm/sway
- https://github.com/regolith-linux/regolith-inputd
- https://github.com/regolith-linux/regolith-wm-config
