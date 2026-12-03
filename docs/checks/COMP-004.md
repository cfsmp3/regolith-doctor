# COMP-004: Compositor not running or restarting in a loop

| | |
|---|---|
| Area | COMP |
| Sessions | i3 (X11) |
| Releases | Regolith 3.5 |
| Needs | a running session, or a snapshot of one (`--snapshot`) |
| Fix class | auto (a unit restart in the running session) |
| Status | implemented |

## What it detects

picom has exited and was not started again, or it keeps crashing and restarting, so windows stop repainting.

## How it is detected

Only for an i3 session, and only when Regolith's picom package (`regolith-compositor-picom-glx`) is installed. The doctor asks the systemd user manager on the session bus for the state of `regolith-compositor-picom.service` (`ActiveState`, `SubState`, `Result`, `NRestarts`). sway has no compositor unit and is not judged.

- Error: the unit is `failed`. The message names its `Result`; `start-limit-hit` is called a crash loop.
- Warning: the unit is `activating` with sub-state `auto-restart`, or it is `active` and was restarted at least once.
- Warning: the unit is `inactive` while the session runs (a unit the manager has not loaded counts as inactive).

The evidence is the units probe (`systemd.units`), then, when the user journal holds an entry for the unit with priority 4 (warning) or worse, the last such entry's message (`journal`). The entry's unit is its `_SYSTEMD_USER_UNIT` field, or `UNIT` without it. The journal is read only by `check`, `live` and `snapshot save`, not by `fix`.

## Fix

The doctor restarts the unit in the running session (the `restart-unit` action): it registers for the manager's `JobRemoved` signal, resets the unit's failed state (`ResetFailedUnit`), starts it (`StartUnit` with mode `replace`) and waits up to 10 s for its job's result. A result of `done` is `done`; any other result is `failed`, with the result as the detail. Auto: a restart is harmless and changes no files. With `--snapshot`, another root or no session, it is a manual item with the reason `needs-session`.

## Sources

- https://github.com/regolith-linux/regolith-compositor-picom-glx/issues/4
