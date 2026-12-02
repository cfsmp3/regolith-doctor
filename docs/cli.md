# Command line

```
regolith-doctor [GLOBAL OPTIONS] <COMMAND> [ARGS]
```

Commands marked *planned* parse their arguments but exit with status 4 and the message "not implemented yet".

## Global options

| Option | Meaning |
|---|---|
| `--root <DIR>` | Inspect the system rooted at DIR (default `/`). Every file is read relative to it. |
| `--home <DIR>` | The user's home directory, as a path inside the root. Without it, the home is `$HOME` when the root is `/`; with another root there is no home, and nothing in a home is read or reported. |
| `--user <NAME>` | The user whose configuration is inspected; the home directory comes from the root's passwd file (planned). |
| `--snapshot <DIR>` | Replay command and IPC output recorded with `snapshot save` (planned). |
| `--json` | Machine-readable output. |
| `--no-color` | No colour in text output. |

Global options may come before or after the command.

## Commands

| Command | Does | State |
|---|---|---|
| `check [--area A]... [--id ID]... [--session i3\|sway\|both]` | Run checks and print findings. | works; ENV-001, APT-001 to APT-010, the package checks, and LOOK-001, LOOK-003, KBD-001, SES-007, PWR-002 and DISP-002 so far |
| `explain <ID or topic>` | Print a check's documentation. Topics ("how do I change the bar font") are planned. | works for check ids |
| `keys [--session S] [KEY]` | Effective Xresources values per session, with the file and line that set each one. | planned |
| `settings [--session i3\|sway\|both] [SCHEMA[:PATH] [KEY]]` | Effective GSettings values per session, with the layer each one comes from (see [Settings](#settings)). | works |
| `config [--session S]` | Effective window manager partials with their owning packages, and every binding with its origin. | planned |
| `fix [--dry-run] [--id ID]... [--yes] [--plan FILE]` | Apply file fixes, or show them as a patch (see [Fixes](#fixes)). | works; the apt-source fixes and the fix for autoremove |
| `undo [TXID]` | Undo a fix transaction, the newest applied one by default. | works |
| `history` | List fix transactions. | works |
| `validate [--session S]` | Run `i3 -C` and `sway -C -d` on the configuration and map every message to a file and line. | planned |
| `snapshot save <DIR>` | Record command and IPC output for replay with `--snapshot`. | planned |
| `report [--redact] [-o FILE]` | Support bundle for bug reports. | planned |

`check --id` with a catalogued but not yet implemented id exits with status 4; an id that is not in the catalog exits with status 3.

`check --session i3` or `--session sway` runs the checks that concern that session and prints only the findings about it: a finding tagged for both sessions is printed tagged for the selected one alone, a finding tagged only for the other session is not printed, and a finding tagged for no session (one about the system as a whole) is printed. The summary line and the exit status count only the printed findings; the list of checks run (`checks` in `--json`) is unchanged. `--session both`, the default, prints every finding with all its sessions.

Findings name only the Regolith sessions installed on the system, by the rule the settings checks use: the i3 session is installed when `/usr/share/xsessions/regolith-x11.desktop` exists, the sway session when `/usr/share/wayland-sessions/regolith-wayland.desktop` does. On a system with only the sway session, a finding about both sessions is tagged `sway`, so `--session i3` does not print it. A finding that a check tags with a session that is not installed, and no installed one, keeps its tag; on a system with neither session, findings keep the sessions their check gives them.

## Settings

`settings` prints the effective value of GSettings keys in each Regolith session and where each value comes from, worked out from files only: the schema files and override files of the schema directories, and the dconf databases the profile stacks (see [architecture.md](architecture.md#gsettings)). It never writes anything.

- With no argument it lists every key of every schema that has a fixed path. `SCHEMA` lists that schema's keys, `SCHEMA KEY` one key. A relocatable schema must be given as `SCHEMA:PATH`, where `PATH` starts and ends with `/` and holds no `//`.
- `--session` picks the session (`i3`, `sway`, or `both`, the default). Both sessions are shown whether they are installed or not.
- The text form has one line per key and session: the schema, the key, the session, the value as `gsettings get` prints it, and its origin; database values that did not count follow on indented lines.
- Exit status 0; 3 when the schema or the key is unknown, a relocatable schema is given without a path, a schema with a fixed path is given with one, or the path is malformed.

## Fixes

`fix` works from a plan: it runs the checks that have file fixes or fix commands (all of them, or the ones given with `--id`) against `--root`. Each finding of those checks either brings the file edits that fix it or, when it has none, is listed as a manual item with its reason; selecting a check without file fixes with `--id` lists all its findings as manual items. The plan has one change per file, with every fix that touches it, ordered by the byte order of the paths. Only the bytes a fix is about change: comments, blank lines, layout, other entries and a missing final newline stay as they are. What each fix changes is in the Fix section of its check's page under [checks](checks).

- `fix --dry-run` writes nothing at all and prints the plan as a unified diff on standard output, with `a/<path>` and `b/<path>` headers relative to the root (`/dev/null` for a file that is removed) and the file a symbolic link leads to named, so that `patch -p1` run from the root makes exactly the change `fix` would make. Manual items and notes go to standard error. With `--json` it prints the plan document instead.
- `fix` asks about each guided fix: it shows the change on standard error and reads one line from standard input, in the order the plan lists the fixes; `y` or `yes` in any letter case accepts, anything else or the end of input declines. `--yes` accepts them all. Auto fixes are applied without asking. Everything accepted is then written as one transaction.
- `fix --plan FILE` applies exactly the plan that `fix --dry-run --json` wrote to FILE, or nothing: when a listed file's bytes are not the ones the plan saw, when the fixes made from them would not give the bytes it promised, or when the plan was made for another root, it refuses with `changed`. Guided fixes are still confirmed.
- The doctor changes a file only when it can replace it, with its own rights, by a file with the same owner, group and mode. Otherwise the change is skipped, the other changes still apply, and the output names the command that would work: `sudo regolith-doctor [--root DIR] fix --id <ID>`. A dry run cannot know about rights; it reports only what file metadata shows.
- A file with more than one hard link is not changed (`hardlinked`); a deb822 stanza that also holds another archive's URI is not changed when the fix would rewrite that archive's entries too (`shared-stanza`); a source fix after which two entries would configure one URI and suite with different `Signed-By` values is left to you (`conflicting-signed-by`), since apt would then refuse to read any source (of two such fixes, the first in the report's order is made). When the values agree the fix is made, and `fix` names the entries to merge, which apt would otherwise warn about.
- Each transaction keeps backups and a journal under `/var/lib/regolith-doctor/` inside the root, created with mode 0700 when the first transaction is written. A write that fails rolls every file of the transaction back; a transaction interrupted by a crash is rolled back by the next `fix`, `undo` or `history` before it does anything else. `check` never writes and never recovers. A file whose bytes, owner, group or mode changed while `fix` waited for answers is not replaced (`changed`). Writes and restores follow no link: a file whose directory has become a link since the plan or the transaction was made, or that names a path outside the root, is not touched.
- `undo [TXID]` restores the files of a transaction (the newest `applied` one without an id), in reverse order, with their bytes, owner, group and mode; files the transaction removed come back. It refuses with `changed`, writing nothing, when a file is no longer as the transaction left it, when the transaction's journal or backups do not verify, or when the transaction does not exist or is not `applied`.
- `history` lists the transactions, oldest first, with their id, state (`applied`, `undone` or `rolled-back`), the checks whose fixes they carry and the files they touched.

Running `fix` again after it succeeded changes nothing and starts no transaction.

The GSettings checks with guided fixes (LOOK-001, LOOK-003, KBD-001 and SES-007) have no file fixes: the doctor never writes a settings database, because a running session keeps its own copy of the database in memory and would overwrite a change made behind its back. Each of their findings is a manual item that carries a `command` and an `undo_command` instead:

- Each is one `gsettings` invocation on one line of POSIX shell words. A word that holds a character outside `[A-Za-z0-9@%+=:,./_-]` is put in single quotes, with an embedded `'` written `'\''`. Values are written in the text form `gsettings get` prints (`'prefer-dark'`, `@as []`, `['<Super>Return']`), so `gsettings` reads them as the key's type; a key of a relocatable schema is named `SCHEMA:PATH KEY`.
- The command is run by the user in their own session. Once it has run, `check` no longer reports the finding; once `undo_command` has run, the user's database holds what it held before (`gsettings set` with the previous value, or `gsettings reset` when there was none).
- A finding with no such command keeps reason `manual`; a key the user cannot change, because the administrator's database locks it or the profile has no user database first, has reason `locked` and no command.
- `fix --dry-run` prints no patch for these items, so standard output stays empty when the plan has no file changes; the items and their commands go to standard error. `fix` applies nothing for them and exits as for any manual item.
- With a `--root` other than `/`, the commands are for a session of the system at that root, and the text output says so.

| Reason | Meaning |
|---|---|
| `manual` | The finding has no file fix; its own text says what to do. |
| `shared-stanza` | The edit would also change another archive's entries in the deb822 stanza. |
| `conflicting-signed-by` | After the edit, two entries would configure one source (URI and suite) with different `Signed-By` values, and apt would read no source at all. |
| `hardlinked` | The file has more than one hard link. |
| `needs-root` | The file, or its directory, belongs to root. |
| `not-permitted` | The doctor's rights do not suffice for another reason, for example a group it cannot set. |
| `declined` | The fix was not confirmed. |
| `changed` | Bytes, records or backups no longer match what was planned or applied. |
| `state-not-writable` | The state directory cannot be created or written, or is not a directory. |
| `write-failed` | A write failed; the transaction was rolled back. |
| `rollback-failed` | A transaction could not be rolled back, for example because a backup is missing. Its journal and backups stay in `/var/lib/regolith-doctor/<txid>/`; `fix` and `undo` refuse to run until it can be rolled back, and `history` lists it as `applying` or `undoing`. |
| `locked` | The setting is locked by the administrator (or no database of the user's can hold it), so no command of the user's can change it. |

## Exit status

| Status | Meaning |
|---|---|
| 0 | No finding at warning level or above. |
| 1 | At least one warning, no errors. |
| 2 | At least one error. |
| 3 | Usage error, internal error, or a check that failed to run. |
| 4 | The command or option is not implemented yet. |

`settings` exits with 0, or with 3 for a usage error (unknown schema or key, missing or malformed path).

The fix commands use these statuses:

| Command | 0 | 1 | 3 | 4 |
|---|---|---|---|---|
| `fix` | No selected finding remains: everything was applied, or nothing was found. | At least one selected finding stays: manual, declined or skipped. | A refusal, or a failure that was rolled back. | `--id` names a catalogued check that is not implemented yet. |
| `fix --dry-run` | The plan has no changes and no manual items. | There is something to show. | An error. | As for `fix`. |
| `undo` | Undone. | | A refusal. | |
| `history` | Listed. | | | |

`fix --id` with an id that is not in the catalog exits with status 3, as `check --id` does.

## JSON

`check --json` prints one object:

```json
{
  "schema_version": 1,
  "checks": ["ENV-001"],
  "findings": [
    {
      "id": "ENV-001",
      "severity": "error",
      "sessions": ["i3", "sway"],
      "message": "Arch Linux is not Ubuntu or Debian and not derived from them",
      "evidence": [{ "path": "/etc/os-release", "note": "ID=arch" }],
      "fixes": [{ "class": "report-only", "summary": "Regolith publishes packages only for ubuntu and debian; use one of those or a derivative of them." }]
    }
  ]
}
```

- `checks` lists the checks that ran, sorted.
- `findings` are sorted by id, then most severe first, then by the first evidence path and line, then by message.
- Evidence fields that are unknown are left out. Paths are as seen inside the root.
- `failures` (a list of `{ "id", "message" }`) appears only when a check failed to run.
- `schema_version` changes whenever the format changes incompatibly.

`explain --json` prints `{ "id", "title", "implemented", "text" }`.

`fix --dry-run --json` prints the plan, the document `fix --plan` reads:

```json
{
  "schema_version": 1,
  "root": "/",
  "ids": ["<ID>", "<ID>"],
  "changes": [
    {
      "path": "/etc/apt/sources.list.d/regolith.list",
      "action": "edit",
      "ids": ["<ID>"],
      "before_sha256": "a22f55ea…",
      "after_sha256": "9bd154af…"
    }
  ],
  "manual": [
    { "id": "<ID>", "path": "/etc/apt/sources.list.d/regolith.list.save", "line": 1, "reason": "manual", "message": "…" }
  ]
}
```

- `root` is the root the plan was made for, as an absolute path; `ids` are the checks it was made from.
- Each change has the file's `path` inside the root (links resolved), its `action` (`edit` or `remove`), the checks whose fixes it carries (`ids`), the SHA-256 of its current bytes (`before_sha256`) and of its new bytes (`after_sha256`, `null` for `remove`).
- Each manual item has the finding's check, path, line, reason and message, and `command` and `undo_command`: the `gsettings` commands of a finding fixed by running one (see [Fixes](#fixes)), `null` for every other item.

`fix --json` prints `{ "schema_version", "root", "transaction", "applied", "skipped", "manual" }`: the transaction id (`null` when nothing was written), the changes written (as in the plan), the fixes not applied (`{ "id", "path", "reason", "command", "message" }`, `command` only for rights) and the manual items. A refusal or a rolled-back failure prints `{ "error": { "reason", "paths", "message" } }`, with `transaction` for a rolled-back one.

`undo --json` prints the transaction it undid, and `history --json` prints `{ "schema_version", "transactions" }`, both with transactions as `{ "txid", "state", "ids", "paths" }`.

`settings --json` prints one document:

```json
{
  "schema_version": 1,
  "sessions": {
    "i3": { "desktops": ["Regolith", "GNOME-Flashback", "GNOME"], "databases": ["/home/user/.config/dconf/user"] },
    "sway": { "desktops": ["Regolith-Wayland", "GNOME", "sway"], "databases": ["/home/user/.config/dconf/user"] }
  },
  "settings": [
    {
      "schema": "org.gnome.desktop.interface",
      "path": "/org/gnome/desktop/interface/",
      "key": "gtk-theme",
      "type": "s",
      "i3": {
        "value": "'Adwaita-dark'",
        "origin": { "kind": "user", "path": "/home/user/.config/dconf/user" },
        "ignored": []
      },
      "sway": { "value": "'Adwaita-dark'", "origin": { "kind": "user", "path": "/home/user/.config/dconf/user" }, "ignored": [] }
    }
  ]
}
```

- `sessions` has the selected sessions only, each with its desktop list (from its session file, or the launcher's default) and the files of the profile's databases in stacking order, the user's first, as paths inside the root. A user database is left out when there is no home.
- `settings` has one row per key, ordered by schema, then path, then key. `path` is the schema's fixed path, or the one given with `SCHEMA:PATH`; `type` is the key's GVariant type (`s` for an enum key, `as` for a flags key). The session members hold only the selected sessions.
- `value` is the exact text `gsettings get` prints for the value in that session.
- `origin` is `{ "kind": "user", "path" }` (the user's writable database), `{ "kind": "database", "path", "locked" }` (another database; `locked` says the key is locked), `{ "kind": "override", "path", "line", "desktop" }` (an override file, its `key=` line, and the section's desktop or `null` for the generic section) or `{ "kind": "default", "path", "line" }` (the schema file and the line of its `<default>` tag).
- `ignored` lists the database values that did not count, as `{ "path", "value", "reason" }`, with `reason` one of `type`, `range` and `choices` (invalid for the key) or `locked` (a database further down locks the key).

Other keys may be added to these documents.
