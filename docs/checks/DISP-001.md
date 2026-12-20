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

The configuration is judged the way the **installed** kanshi reads it. Its version comes only from the package database: the `kanshi` package of dpkg's status file, or of rpm's database on Fedora and its relatives; a kanshi without a package record (one built into `/usr/local`, say) goes unseen, and regolith-displayd's own version plays no part. The upstream part of the recorded version (the epoch and the Debian revision or rpm release dropped: `1:1.5.1-2+b1` is `1.5.1`, `1.9.0-1.fc44` is `1.9.0`) is compared, by Debian order on dpkg systems and by rpm's order on rpm systems, with the first version of each release line from 1.2 to 1.9. A kanshi that is not installed, a version that does not parse and one older than 1.2.0 are unknown, and read as kanshi 1.9. The lines differ as follows:

| From | kanshi accepts or refuses |
|---|---|
| 1.2 | `include` |
| 1.3 | single-quoted strings (before, `'` is an ordinary byte) |
| 1.4 | the output parameter `adaptive_sync` |
| 1.5 | `mode --custom` |
| 1.6 | the scfg syntax (before, kanshi's own tokenizer: no escapes, comments wherever a token starts, CRLF accepted, `include` and `exec` reading the rest of their line, no output blocks, an unknown output parameter refused and a parameter left without its value dropped) |
| 1.7 | global outputs (a top-level `output`), the `alias` output parameter, and a profile naming one output twice is refused |
| 1.8 | criteria matched with `fnmatch(3)` (see [DISP-007](DISP-007.md)) |
| 1.9 | `mode preferred` and `...output` |

A directive or output parameter of a later line is refused as `the directive '<name>' needs kanshi <first> or newer; the installed kanshi is <version>` (or `the output parameter '<name>' …`).

A configuration that is exactly (one trailing newline aside) the `include` line regolith-displayd's init script writes for the profile folder, while regolith-displayd is installed, is read with the syntax that line was written for and draws nothing: the script rewrites it at login when the installed kanshi reads the other syntax. The files it includes are judged as usual.

- **error**, per file kanshi would refuse (the configuration, or a file it includes), with the file and line of the first problem: a duplicated output in one profile (kanshi 1.7 and later), an unknown directive or output parameter, a directive or parameter the installed kanshi does not know yet, a malformed `mode`, `scale`, `position`, `transform` or `adaptive_sync` value, a missing or extra `}` or a nested `profile`, an `output` without a criterion, a `#` after a directive has begun, more than one directive on a line, CRLF line endings (kanshi 1.6 and later), an alias that was never defined, or an `include` inside a profile, of a relative path, of a path that does not exist, of a glob matching nothing or of a directory. Each file is judged on its own, so every refused file is named in one run. Before kanshi 1.6, when the refused line is an `output` line or an `include` line that scfg reads otherwise, the message adds both readings: `<reason>: the installed kanshi <version> reads <legacy> here, kanshi 1.6 and later read <scfg>`, each word in double quotes.
- **warning** (kanshi before 1.6), per profile criterion of an accepted file that kanshi 1.6 and later read otherwise (a backslash, or a quote mark the installed kanshi does not take as one): after an upgrade the profile looks for another monitor.
- **warning**, per output criterion holding `<Unknown>`: the compositor could not identify that monitor, and the criterion matches nothing reliably.
- **warning**, per `include` whose expansion (`~`, `$HOME`, `${HOME}` and globs) reaches a path outside the home, or into another home below `/home`.
- **warning**: `kanshi.path` names a folder other than the default while the configuration includes nothing from it, so the profiles regolith-displayd saves there are never read.

## Fix

A refused profile file directly under the profile folder's `profiles/` is moved to `invalid-profiles/<name>` in the profile folder, where regolith-displayd keeps the profiles kanshi refuses (`move`); when something already sits there, or a folder on the way is a link, the move is skipped (`occupied` or `through-link`), the other fixes still apply and `fix` exits with 2. Everything else is left to you. Guided: the move is shown and made only after you confirm, and can be undone.

## Sources

- https://github.com/orgs/regolith-linux/discussions/1144
- https://github.com/orgs/regolith-linux/discussions/1120
- https://github.com/regolith-linux/regolith-desktop/issues/52
- https://github.com/regolith-linux/regolith-displayd/pull/41
- https://github.com/regolith-linux/regolith-displayd/pull/48
