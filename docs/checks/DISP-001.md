# DISP-001: Stale or broken kanshi profiles

| | |
|---|---|
| Area | DISP |
| Sessions | sway (Wayland) |
| Releases | Regolith 3.5 |
| Needs | files only |
| Fix class | guided |
| Status | implemented |

## What it detects

kanshi refuses its whole configuration on the first problem it finds and then arranges no monitor, so nothing happens when a dock is plugged in. Profiles also break by naming outputs with `<Unknown>` descriptors, or by including files outside the home or from another user.

## How it is detected

From files (see [the kanshi model](../architecture.md#monitor-profiles)), when the sway session is installed, `kanshi` or `regolith-displayd` is installed and there is a home. The configuration is `~/.config/regolith3/kanshi/config`; the profile folder is the effective `kanshi.path` resource (default `~/.config/regolith3/kanshi`). A missing configuration is not reported: regolith-displayd writes it at login.

- **error**, per file kanshi would refuse (the configuration, or a file it includes), with the file and line of the first problem: a duplicated output in one profile, an unknown directive or output parameter, a malformed `mode`, `scale`, `position`, `transform` or `adaptive_sync` value, a missing or extra `}` or a nested `profile`, an `output` without a criterion, a `#` after a directive has begun, more than one directive on a line, CRLF line endings, an alias that was never defined, or an `include` inside a profile, of a relative path, of a path that does not exist, of a glob matching nothing or of a directory. Each file is judged on its own, so every refused file is named in one run.
- **warning**, per output criterion holding `<Unknown>`: the compositor could not identify that monitor, and the criterion matches nothing reliably.
- **warning**, per `include` whose expansion (`~`, `$HOME`, `${HOME}` and globs) reaches a path outside the home, or into another home below `/home`.
- **warning**: `kanshi.path` names a folder other than the default while the configuration includes nothing from it, so the profiles regolith-displayd saves there are never read.

## Fix

A refused profile file directly under the profile folder's `profiles/` is moved to `invalid-profiles/<name>` in the profile folder, where regolith-displayd keeps the profiles kanshi refuses (`move`); when something already sits there, or a folder on the way is a link, the move is skipped (`occupied` or `through-link`), the other fixes still apply and `fix` exits with 2. Everything else is left to you. Guided: the move is shown and made only after you confirm, and can be undone.

## Sources

- https://github.com/orgs/regolith-linux/discussions/1144
- https://github.com/orgs/regolith-linux/discussions/1120
- https://github.com/regolith-linux/regolith-desktop/issues/52
