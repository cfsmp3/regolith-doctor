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
- For an `inactive` unit, the session's loaded resources (the `RESOURCE_MANAGER` property, `x11.resources`) are read first. When they set `wm.program.compositor` to a command other than the shipped `/usr/share/regolith-compositor/init`, which is what starts the unit, the session runs that command instead and never starts the unit. The finding then names the resource and the command: a warning when the command's program does not exist (an absolute path that is no executable file, or a name not found in the home's `.local/bin` or the system's `PATH`), and information otherwise, since the command may be the compositor the user wants. Its evidence is the units probe, the loaded value, and the last line of `~/.config/regolith3/Xresources` that sets the resource, when there is one.

The evidence is the units probe (`systemd.units`), then, when the user journal holds an entry for the unit with priority 4 (warning) or worse, the last such entry's message (`journal`). The entry's unit is its `_SYSTEMD_USER_UNIT` field, or `UNIT` without it. The journal is read only by `check`, `live` and `snapshot save`, not by `fix`.

## Fix

The doctor restarts the unit in the running session (the `restart-unit` action): it registers for the manager's `JobRemoved` signal, resets the unit's failed state (`ResetFailedUnit`), starts it (`StartUnit` with mode `replace`) and waits up to 10 s for its job's result. A result of `done` is `done`; any other result is `failed`, with the result as the detail. Auto: a restart is harmless and changes no files. With `--snapshot`, another root or no session, it is a manual item with the reason `needs-session`.

When `wm.program.compositor` replaces the shipped command, a restart cannot help, since the session does not start the unit: the finding is report-only, and advises to remove the line (or to point it at a program that exists).

## Sources

- https://github.com/regolith-linux/regolith-compositor-picom-glx/issues/4
