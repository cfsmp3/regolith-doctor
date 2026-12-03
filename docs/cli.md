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
| `check [--area A]... [--id ID]... [--session i3\|sway\|both]` | Run checks and print findings. | works; ENV-001, APT-001 to APT-010, the package checks, LOOK-001, LOOK-003, KBD-001, SES-007, PWR-002 and DISP-002, the session checks and the resource checks so far |
| `explain <ID or topic>` | Print a check's documentation. Topics ("how do I change the bar font") are planned. | works for check ids |
| `session [--session i3\|sway\|both] [VAR]...` | How each Regolith session is put together: its environment with the origin of every value, its autostart entries, portal backends and notification owners (see [Session](#session)). | works |
| `keys [--session S] [KEY]...` | Effective Xresources values per session, with the file and line that set each one (see [Keys](#keys)). | works |
| `settings [--session i3\|sway\|both] [SCHEMA[:PATH] [KEY]]` | Effective GSettings values per session, with the layer each one comes from (see [Settings](#settings)). | works |
| `config [--session S]` | Effective window manager partials with their owning packages, and every binding with its origin. | planned |
| `fix [--dry-run] [--id ID]... [--yes] [--plan FILE]` | Apply file fixes, or show them as a patch (see [Fixes](#fixes)). | works; the apt-source fixes, the fix for autoremove, the session fixes and the resource fixes |
| `undo [TXID]` | Undo a fix transaction, the newest applied one by default. | works |
| `history` | List fix transactions. | works |
| `validate [--session S]` | Run `i3 -C` and `sway -C -d` on the configuration and map every message to a file and line. | planned |
| `snapshot save <DIR>` | Record command and IPC output for replay with `--snapshot`. | planned |
| `report [--redact] [-o FILE]` | Support bundle for bug reports. | planned |

`check --id` with a catalogued but not yet implemented id exits with status 4; an id that is not in the catalog exits with status 3.

`check --session i3` or `--session sway` runs the checks that concern that session and prints only the findings about it: a finding tagged for both sessions is printed tagged for the selected one alone, a finding tagged only for the other session is not printed, and a finding tagged for no session (one about the system as a whole) is printed. The summary line and the exit status count only the printed findings; the list of checks run (`checks` in `--json`) is unchanged. `--session both`, the default, prints every finding with all its sessions.

Findings name only the Regolith sessions installed on the system, by the rule the settings checks use: the i3 session is installed when `/usr/share/xsessions/regolith-x11.desktop` exists, the sway session when `/usr/share/wayland-sessions/regolith-wayland.desktop` does. On a system with only the sway session, a finding about both sessions is tagged `sway`, so `--session i3` does not print it. A finding that a check tags with a session that is not installed, and no installed one, keeps its tag; on a system with neither session, findings keep the sessions their check gives them.

The session checks look only at the Regolith sessions whose packages are installed: the X11 session (i3) when dpkg's status file has `regolith-session-flashback` installed, the Wayland session (sway) when it has `regolith-session-sway`. On a tree with neither they report nothing. Checks that read files in the home report nothing without a home.

The resource checks run only when dpkg's status file says `regolith-session-common` is installed (`install ok installed`); on any other tree they report nothing. Except for the look selection and workspace names, they look only at the home's resource files, so without a home they report nothing either. They resolve both sessions, then keep, by the rule above, only the installed sessions in each finding: a problem only the session that is not installed has (a line continued with `\` on an i3-only system, which only sway misreads) is not reported, and its fix is not offered.

## Session

`session [--session i3|sway|both] [VAR]...` prints how each installed Regolith session is put together, worked out from the files under the root and the home: the doctor starts no program and asks no running session anything. It writes nothing. The default is both sessions; with `VAR` arguments only those variables are shown. It exits 0, or 3 on a usage error (a `VAR` that is not a variable name: a letter or `_`, then letters, digits and `_`).

The text output names every item and where it came from; [architecture](architecture.md#the-session-model) describes the model. `--json` prints one object:

```json
{
  "schema_version": 1,
  "sessions": {
    "i3": {
      "desktops": ["Regolith", "GNOME-Flashback", "GNOME"],
      "desktops_from": { "path": "/usr/share/xsessions/regolith-x11.desktop", "line": 7 },
      "environment": {
        "QT_QPA_PLATFORM": {
          "session": { "value": "wayland", "origin": [{ "layer": "environment.d", "path": "/home/user/.config/environment.d/50-mess.conf", "line": 1 }] },
          "window_manager": { "value": "wayland", "origin": [{ "layer": "environment.d", "path": "/home/user/.config/environment.d/50-mess.conf", "line": 1 }] }
        }
      },
      "autostart": [
        { "id": "picom.desktop", "path": "/etc/xdg/xdg-regolith-x11/autostart/picom.desktop", "started": false, "reason": "hidden", "shadowed": ["/etc/xdg/autostart/picom.desktop"] }
      ],
      "portals": {
        "config": "/usr/share/xdg-desktop-portal/regolith-portals.conf",
        "fallback": false,
        "interfaces": { "FileChooser": "gtk", "ScreenCast": null },
        "settings": ["gtk", "gnome"],
        "configs": ["/usr/share/xdg-desktop-portal/regolith-portals.conf"]
      },
      "notifications": [
        { "source": "partial", "path": "/usr/share/regolith/common/config.d/82_rofication-ilia", "name": "rofication-daemon" }
      ]
    }
  }
}
```

- `sessions` holds the selected sessions that are installed, keyed `i3` and `sway`, `i3` first; with none installed it is an empty object.
- `desktops` is the session's desktop list, in order: the session file's `DesktopNames`, or the launcher's built-in list (`Regolith:GNOME-Flashback:GNOME`, `Regolith-Wayland:GNOME:sway`). `desktops_from` is the `{ "path", "line" }` of the `DesktopNames` key, or the string `"default"`.
- `environment` is keyed by variable name, sorted: every variable set in either scope, or the `VAR`s asked for. Each has a `session` and a `window_manager` entry: `value` (a string, `null` when unset in that scope or not known) and `origin`, the assignments that made the value, in the order they applied. A value the doctor cannot follow (a shell line it does not understand) has `"unknown": true`. Each origin is `{ "layer", "path", "line" }`. The layers are `systemd` (the user manager's own `HOME`, `USER`, `LOGNAME`, `SHELL`), `environment.d`, `display-manager`, `pam`, `profile` (a shell file), `xsession` (the X11 session's Xsession additions to `XDG_CONFIG_DIRS` and `XDG_DATA_DIRS`), `launcher`, `env-file` (the session's `~/.config/regolith3/<i3|sway>/env`) and `session-script` (sway's session script). `systemd`, `display-manager`, `launcher` and `pam` are built in: their `path` and `line` are `null`. `xsession` and `session-script` name their file with a `null` line.
- `autostart` has one entry per desktop-file id found, sorted by id: `path`, the winning file (`null` when no file of the id counts), `started`, `reason` (`null` when started) and `shadowed`, the other files of the id, in directory order. The reasons are `disabled` (`X-GNOME-Autostart-enabled=false`), `hidden` (`Hidden=true`), `not-shown` (`OnlyShowIn`/`NotShowIn`), `hidden-under-systemd` (`X-GNOME-HiddenUnderSystemd=true`), `systemd-skip` (`X-systemd-skip=true`), checked in that order, and `ignored`: no file of the id loads with the `Application` phase.
- `portals` gives the first configuration file consulted in `config` (`null` when there is none), `fallback` (`true` when no configuration file was found), `interfaces`, the backend chosen for each of `FileChooser`, `AppChooser`, `Screenshot`, `ScreenCast`, `Settings`, `Secret`, `Notification`, `Inhibit` and `Print` (`null` for none; for `Settings` the first of its backends), `settings`, every backend serving `Settings` in order, and `configs`, every configuration file consulted, in order.
- `notifications` lists who can own `org.freedesktop.Notifications`, sorted by path: `source` is `service` (a D-Bus service file), `autostart` (a started autostart entry whose program is a known daemon) or `partial` (Regolith's own daemon, started by its window manager partial); `path` is the file naming it and `name` the program.

## Keys

`keys [--session i3|sway|both] [KEY]...` prints what resource keys are set to in the i3 session (X11) and the sway session (Wayland), computed from the files under the root and the home, without starting any program and without asking a running session. It writes nothing and exits 0, or 3 on a usage error: a `KEY` holding `*` or `?`. The default is both sessions.

Without a `KEY` it lists every entry name of the selected sessions' resources (a loose X11 pattern under its pattern text) and every key the installed window manager configuration reads, in byte order. With `KEY` arguments it lists those names, in the order given; a name nothing sets or reads is listed with null values.

How each session gets its resources:

- **Load order.** The i3 session merges every file of `/etc/X11/Xresources` whose name matches `[A-Za-z0-9_-]+`, in name order, then `~/.Xresources` when it exists, then `~/.config/regolith3/Xresources` when it exists, the look's `root` and the user file again; finally every entry whose line `name:<TAB>value` matches the regular expression `wm.workspace.` has each `"` of its value turned into `'`. The sway session merges `~/.Xresources` when it is a regular file, then twice the user file, the look's `root` and the user file, each when it is a regular file; finally every key containing `wm.workspace.` gets the same quote rewrite. The user file and the look's `root` are preprocessed with `-I ~/.config/regolith3/Xresources.d`.
- **Preprocessor.** Every merged file goes through the C preprocessor GCC's `cpp -fno-extended-identifiers` is (with `-P` for i3, without it for sway), started afresh for each file: comments, line splicing, `#define` with function-like macros and `#` stringification, `#undef`, conditionals, `#include` with its search order, GCC's spacing rules and predefined names (`unix` and `linux` are `1`; i3 also defines `COLOR`). A line whose first token is `#` and that is no directive is dropped; a missing include target ends the file there. Without `-P`, text that comes from a later physical line of a logical line (after a `\` or a comment spanning lines) starts a line of its own.
- **Line grammar.** i3 reads `name: value` lines as xrdb does: a line starting with `!` (after blanks) is a comment, a line without `:` is ignored, and any name pattern is kept. sway reads them as trawld does: each line is cut at its first `:`, both halves are trimmed, keys must match `[A-Za-z0-9._-]+`, and a file whose preprocessed text is not valid UTF-8 is dropped whole. The later definition of a name wins.
- **Look selection.** `regolith.look.path` selects the look when it names an existing directory; otherwise the default look is used: the newest folder of `/usr/share/regolith-look` by birth time (by modification time when a folder has none), or `/usr/share/regolith-look/default` when there is no folder. A directory without a `root` file means no look at all. i3 finds the setting with the X resource manager's matching and reads it as Xlib decodes it, with one pair of surrounding quotes removed; sway reads exactly `regolith.look.path`, as stored, and selects the look again in its second pass, so a look whose `root` sets `regolith.look.path` makes sway load that folder too.
- **Lookup.** i3 looks a key up with the X resource manager's matching (patterns with `*` and `?`, tight bindings beating loose ones; an empty value is used as it is). sway reads exactly the key; an empty value, like a missing key, makes the window manager use its default.

For each key and session the doctor reports the `value` the session's lookup finds (the stored text, before any decoding), the `entry` that supplied it, its `origin` (the file and line where the resource line starts, through includes; for a line a macro produced, the line the key's text comes from), the definitions it `overridden` (in merge order, each once), whether the window manager `uses_default`, and the `readers`: the `set_from_resource` lines of the key catalogue, from the session's root configuration (`~/.config/regolith3/<session>/config` when the user has one, otherwise `/etc/regolith/<session>/config`) and the partials of `/usr/share/regolith/common/config.d`, `/usr/share/regolith/<session>/config.d`, `~/.config/regolith3/common-wm/config.d` and `~/.config/regolith3/<session>/config.d`, in the order the root configuration includes them. The text output prints, for each key, a line per session with the value and its `path:line`.

`keys --json` prints:

```json
{
  "schema_version": 1,
  "sessions": ["i3", "sway"],
  "look": {
    "i3": { "folder": "/usr/share/regolith-look/lascaille", "source": "setting", "root": "/usr/share/regolith-look/lascaille/root" },
    "sway": { "folder": "/usr/share/regolith-look/default", "source": "default", "root": "/usr/share/regolith-look/default/root",
              "passes": [ { "folder": "…", "source": "default", "root": "…" }, { "folder": "…", "source": "default", "root": "…" } ] }
  },
  "files": { "i3": ["/etc/X11/Xresources/x11-common", "…"], "sway": ["…"] },
  "keys": [
    {
      "key": "wm.gaps.inner.size",
      "sessions": {
        "i3": {
          "value": "5",
          "entry": "wm.gaps.inner.size",
          "origin": { "path": "/usr/share/regolith-look/default/wm", "line": 65 },
          "overridden": [ { "path": "/home/user/.Xresources", "line": 3, "value": "14" } ],
          "uses_default": false,
          "readers": [ { "path": "/usr/share/regolith/i3/config.d/35_gaps", "line": 22, "variable": "$wm.gaps.inner.size", "default": "5" } ]
        },
        "sway": { "…": "…" }
      },
      "readers": { "i3": [ "…" ], "sway": [ "…" ] }
    }
  ]
}
```

- `sessions` lists the sessions resolved; `look` and `files` have one entry per session.
- `look.folder` is the folder the selection chose, `null` when that is not an existing directory; `look.source` is `setting` when it came from `regolith.look.path` and `default` when the default-look rule chose it; `look.root` is the `root` file merged, `null` when none was. For sway, `passes` gives both passes and the top level repeats the second.
- `files` lists every file merged, in order, as often as the load order merges it.
- `keys` holds one object per key, in the order listed, with null `value`, `entry` and `origin` for a key nothing sets.
- Bytes that are not valid UTF-8 appear as U+FFFD.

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
- A fix may create a file (the `create` change). The new file gets mode 0644 and the directories missing above it are made with mode 0755; the transaction records which directories it made. The doctor creates no file through a symbolic link: when a directory on the path is a link (for example `~/.config/regolith3` linked into a dotfiles checkout), the file is not created and every fix that writes it is skipped with `through-link`; when something already sits at the path (of any type, a link that leads nowhere included) or a directory above it is not a directory, they are skipped with `occupied`. The other fixes still apply, and `fix` exits with 2. The output says what is in the way and what to do by hand: make the change yourself (`fix --dry-run --id <ID>` shows it), or, for `occupied`, move the thing aside and run `fix` again. Once the file exists, a fix that adds lines to it edits it through the link, as it does any existing file. In the dry-run patch a created file has a `--- /dev/null` and `+++ b/<path>` header pair, so that `patch -p1` makes it.
- Each transaction keeps backups and a journal in a transaction store. Changes to files outside the home use the root's store, `/var/lib/regolith-doctor/` inside the root; changes to files inside the home (the session and resource fixes) use the home's store, `<home>/.local/state/regolith-doctor/`, so that a user can fix and undo their own files without root. A run with changes of both kinds writes two transactions, the system's first, each with its own id. A store is created with mode 0700 (missing parents with 0755) only when a transaction is written to it: never by a dry run, nor for a change that is skipped or declined; the rights probe next to the file comes first. A write that fails rolls every file of the transaction back; a transaction interrupted by a crash is rolled back by the next `fix`, `undo` or `history` before it does anything else. `check`, `session`, `keys` and `explain` never write and never recover. A file whose bytes, owner, group or mode changed while `fix` waited for answers is not replaced (`changed`). Writes and restores follow no link: a file whose directory has become a link since the plan or the transaction was made, or that names a path outside the root, is not touched.
- `undo [TXID]` restores the files of a transaction (the newest `applied` one of either store without an id), in reverse order, with their bytes, owner, group and mode; files the transaction removed come back. A file the transaction created is removed only while its bytes and mode are still the ones it was created with, and then the directories the transaction made, deepest first, while they are empty. It refuses with `changed`, writing nothing, when a file is no longer as the transaction left it, when the transaction's journal or backups do not verify, or when the transaction does not exist or is not `applied`.
- `history` lists the transactions of both stores, oldest first by id, with their id, state (`applied`, `undone` or `rolled-back`), the checks whose fixes they carry and the files they touched.
- The home store is found through the home of the run (`--home`, or `$HOME` when the root is `/`), so `undo` and `history` see a home's transactions only with that home.
- Writes of `fix` and `undo` land only in the directories of the files they change, in the directories a `create` makes, and in the store in use, all inside the root.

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
| `through-link` | The file to create would be made through a symbolic link: a directory on its path is one. Nothing is written through it. |
| `occupied` | Something already sits where the file is to be created (a link that leads nowhere included), or where a directory above it should be. |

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

| Command | 0 | 1 | 2 | 3 | 4 |
|---|---|---|---|---|---|
| `fix` | No selected finding remains: everything was applied, or nothing was found. | At least one selected finding stays: manual, declined or skipped for rights. | A fix was skipped because the file it creates could not be made (`through-link` or `occupied`); the other fixes were applied. | A refusal, or a failure that was rolled back. | `--id` names a catalogued check that is not implemented yet. |
| `fix --dry-run` | The plan has no changes and no manual items. | There is something to show. | | An error. | As for `fix`. |
| `undo` | Undone. | | | A refusal. | |
| `history` | Listed. | | | | |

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
- Each change has the file's `path` inside the root (links resolved; for `create`, the path as the fix names it), its `action` (`edit`, `remove` or `create`), the checks whose fixes it carries (`ids`), the SHA-256 of its current bytes (`before_sha256`, `null` for `create`) and of its new bytes (`after_sha256`, `null` for `remove`). A `create` change also lists in `dirs` the directories it will make, outermost first, when there are any.
- Each manual item has the finding's check, path, line, reason and message, and `command` and `undo_command`: the `gsettings` commands of a finding fixed by running one (see [Fixes](#fixes)), `null` for every other item.

`fix --json` prints `{ "schema_version", "root", "transaction", "transactions", "applied", "skipped", "manual" }`: the transaction id (`null` when nothing was written; the system's when a run wrote two), every transaction id written, in order, the changes written (as in the plan), the fixes not applied (`{ "id", "path", "reason", "command", "detail", "message" }`, `command` only for rights, `detail` only for a file that was not created: what is in the way and what to do by hand) and the manual items. A refusal or a rolled-back failure prints `{ "error": { "reason", "paths", "message" } }`, with `transaction` for a rolled-back one.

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
