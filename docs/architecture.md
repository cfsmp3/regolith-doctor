# Architecture

regolith-doctor looks at a Regolith system, reports what is wrong and, where it is safe, fixes it. This page describes the intended design. Parts that exist today are marked **(now)**; the rest is planned.

## Crates

| Crate | Role |
|---|---|
| `crates/doctor-core` | Types every other part shares: check ids, severities, findings, reports, the check trait and registry, and file access under the root, and readers for `os-release`, apt sources, configuration and state, dpkg's database (status, file lists, md5sums, diversions, alternatives), Debian versions and dependency expressions, and OpenPGP keyrings, and the fix engine with its byte-preserving editors **(now)**. Later also the system snapshot and the parsed views of packages' files, resources and WM config. |
| `crates/doctor-checks` | The checks, one module per area, and the text of `docs/checks/*.md` for `explain` **(now: ENV-001, APT-001 to APT-010 and the package checks)**. |
| `crates/regolith-doctor` | The command-line program **(now)**. |
| `crates/regolith-doctor-gtk` | A GTK4 window over the same core (planned). It contains no check logic. |

`data/` holds tables the checks need (for example `data/platforms.toml`). They are compiled into the binary, so the doctor works offline. `docs/checks/<ID>.md` documents every check, implemented or not.

## Reading the system

1. **Everything goes through the root.** Checks never open files directly. They ask `RootFs` for absolute paths as they would appear on the inspected system (`/etc/os-release`), and `RootFs` maps them under `--root` (default `/`) **(now)**. Running against `/` inspects the live machine; running against a directory inspects a fixture tree or a mounted system image. Symbolic links resolve as in a chroot, so an absolute link inside the root stays inside it and nothing outside the root is ever read **(now)**.
2. **Snapshot.** A `Snapshot` type gathers the facts once per run: files under the root (os-release, dpkg status and file lists, apt sources and lists, `/etc/regolith`, `/usr/share/regolith`, looks, GSettings schemas and overrides, autostart entries, portal files, excerpts of `/sys` and `/proc`) and the user's home directory (`--home`, or the home of `--user` from the root's passwd file). Commands and IPC replies (i3 and sway IPC, D-Bus name owners, the systemd user environment, the journal, `dconf dump`) are *probes*: each has a live backend and a replay backend, so `snapshot save` can record them and `--snapshot` can replay them later.
3. **Installed set first.** Before any configuration check, a shared layer reads `/var/lib/dpkg/status` and `/var/lib/dpkg/info/*.list` and works out which packages are installed and which of their files are really on disk, after diversions **(now; the package checks use it)**. Regolith does not assume every package is installed: removing a package and dropping in one's own partial is a documented way to replace it. A user file that stands in for a removed package's file is therefore valid; collisions count only with files whose package is installed.
4. **Parsed views, built once:** apt sources, packages and versions, the Xresources resolver (the preprocessor subset the looks use, load order, look selection), the window manager configuration (effective include list for i3 and sway, variables, bindings, bars, execs), GSettings (schema defaults, Regolith overrides per desktop, user values), and environment, desktop entry and portal files.

## Checks

A check implements the `Check` trait **(now)**: it declares its id, title, sessions and fix class, reads facts from the `Context`, and returns findings. It never changes anything. The `Registry` holds all checks sorted by id and runs a selection of them (by id, area or session). A check that fails to run (for example an unreadable file) is recorded as a failure in the report and does not stop the others. Planned: each check also declares the facts it needs, so a run without a live session marks session-only checks as skipped.

Check ids (`AREA-NNN`) are stable. The current areas are APT, BAR, CFG, COMP, DISP, ENV, INPUT, KBD, LNCH, LOOK, NOTIF, PKG, PORT, PWR, SES and XRES.

## Findings and reports

A finding has the check id, a severity (`error`, `warning`, `info`), the sessions it affects (`i3`, `sway`, `gnome`), a message, evidence (path inside the root, line, owning package, probe, note) and fix proposals with their safety class **(now)**. A report lists the checks that ran, the findings in a fixed order and any failures; `--json` prints it with a `schema_version` field. See [cli.md](cli.md) for exit codes.

## Fixes

Each fix has a safety class:

- **auto**: reversible, with backup and undo; the doctor applies it without asking whenever it may change the file.
- **guided**: the doctor shows the exact change or command and applies it only after confirmation.
- **report-only**: the doctor explains and changes nothing.

The fix engine **(now: the apt-source fixes and the fix for autoremove)** works like this:

1. **Proposals.** A check with file fixes reports, for each finding, the edits that fix it, or why it has none (a finding without a file fix, a deb822 stanza shared with another archive). Checks without file fixes leave their findings to the user. Proposals are worked out from a fresh run of the checks, so a fix is always about what `check` reports now.
2. **Plan.** The proposals become one change per file, with the edits of every fix that touches it, in the byte order of the paths; links are resolved inside the root first. An edit rewrites only the tokens, fields or statements it is about and leaves every other byte alone, which is why the editors for one-line and deb822 sources, apt configuration and apt's `extended_states` work on byte spans rather than parsed values. When several fixes touch one entry their edits are combined before anything is written. The sources apt reads are then checked as a whole: a source fix after which two entries would configure one URI and suite with different `Signed-By` values, which makes apt read no source at all, is left to the user (`conflicting-signed-by`; the fixes are tried in the report's order, so of two such fixes the first is made). Two entries that come to configure one source with the same value are only a duplicate apt warns about, better than the broken entry the fix repairs, and the plan names them so the user can keep one. `fix --dry-run` prints the plan as a unified diff that `patch -p1` applies; its JSON form records the SHA-256 of every file before and after, so that `fix --plan` can refuse a plan whose files changed since.
3. **Rights.** Whether the doctor may change a file is found out by trying: it creates an empty file next to the target, gives it the target's owner, group and mode, and removes it again. When that fails the change is skipped with `needs-root` (the file or its directory belongs to root) or `not-permitted`, and the doctor prints the `sudo` command that would apply it. Run as root, the same test succeeds.
4. **Transaction.** Accepted changes are written as one transaction, identified by a fresh id that sorts by creation time. Its state lives inside the inspected root, at `/var/lib/regolith-doctor/<txid>/`, as apt's and dpkg's own state does, so a fix made through `--root` belongs to that system and can be undone from either side. The directory is created with mode 0700 when the first transaction is written; a path there that is not a directory stops everything. Before any file changes, the old bytes of every file are backed up and a journal (with its own checksum) records the transaction as `applying`; the bytes, owner, group and mode of every file are checked again first, since answering the questions can take a while. Each file is then replaced through a temporary file in its own directory that already has the original's owner, group and mode, renamed over the original, so a file is always either old or new. The paths a plan or a journal names have every link resolved already, so a write that would now cross a link (a directory replaced by one since, or a damaged journal) is refused rather than followed, and no executable set-id file is ever written. Nothing is written anywhere else.
5. **Failure and recovery.** When a write fails, every file already replaced gets its backup back and the transaction is recorded as `rolled-back`. When the process dies in the middle, the journal still says `applying`; the next `fix`, `undo` or `history` rolls it back the same way before doing anything else. When even that fails (a backup gone missing, say), the error says so (`rollback-failed`) and names the transaction's directory, where the journal and backups stay; `fix` and `undo` refuse to run on top of the half-changed files until the transaction can be rolled back, while `history` still lists it. A file counts as changed when its digest is the one the transaction would have left, so recovery needs no record of how far the run got.
6. **Undo and history.** `undo` restores a transaction's files in reverse order, after checking its journal, its backups and that every file is still as the transaction left it; it keeps copies of what it replaces, so an interrupted undo is rolled back too. `history` lists transactions with their state: `applied`, `undone` or `rolled-back`.

Applying the same fixes again finds nothing to change: no transaction starts. On a healthy system nothing is written and no state directory appears.

Fixes for files inside a user's home are not implemented yet. Their state will live under that home, in `.local/state/regolith-doctor/`, so that the user's own transactions stay with the user.

## Support bundle

`report` collects what Regolith's `regolith-diagnostic` script prints (version, session type, installed sessions, kernel and release, resource files and loaded resources, window manager versions and configs, shipped partials, bar blocks, relevant GSettings), using its own code rather than calling the script, and adds what the script lacks: user partials, apt sources, package versions and the installed set, findings, and redaction of user names, home paths, host names and similar data.

## Testing

Checks are tested against small fixture trees under `tests/fixtures/` (files only, no symbolic links in the repository; tests that need links create them at run time). Expected results are compared as data (id, severity, session, path, line), not as text. Checks that need a live session are tested by replaying recorded probe output.
