# LNCH-004: Application folders the session's XDG_DATA_DIRS leaves out

| | |
|---|---|
| Area | LNCH |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | guided |
| Status | implemented |

## What it detects

A folder of applications was added to `XDG_DATA_DIRS` and a terminal lists it, but the launcher of one or both sessions does not show those applications; or, after a profile line that sets `XDG_DATA_DIRS`, the launcher shows almost nothing because the line pushed out the system's own applications folder.

## How it is detected

The doctor skips builtin sessions from Regolith 3.0 and 3.1 with reason `needs-3.2-session`.

The doctor works from its model of each Regolith session that is installed (see the session model in [architecture](../architecture.md) and the `session` command in [cli](../cli.md)); with no Regolith session package installed it reports nothing. One finding per cause names every session it affects. Only a session whose session-scope `XDG_DATA_DIRS` the doctor can follow is judged; a value it cannot follow (the `session` command shows it as unknown) could hold any folder. An unset value counts as GLib's default, `/usr/local/share:/usr/share`.

A folder adds applications to a session when appending it to the end of the session's `XDG_DATA_DIRS` gives the session's application list a desktop-file id it does not have, whose winning file lies in the folder's `applications`. The list is built as LNCH-002 builds it: the user's own `~/.local/share/applications` first, then the system folders, the first file of an id winning, files in subfolders giving `dir-name.desktop` ids, `TryExec` looked up on the session's `PATH`, and `Hidden`, `OnlyShowIn` and `NotShowIn` applied. The note names the first new file: the winning file of the smallest such id, in byte order.

- `unread` (warning): a folder that an `XDG_DATA_DIRS` assignment names as an absolute entry in a user `environment.d` file, `~/.bashrc`, `~/.zshrc`, or a user profile the session does not read (LNCH-001's list and rule), when the folder is not in the session's final value, is not one of the three export folders LNCH-002 judges, and adds applications. `/usr/share` and `/usr/local/share` are left to `dropped`: a known value lacks them only when it is set without them. A shell value is evaluated with `XDG_DATA_DIRS` itself unset and other names from the base environment, as LNCH-001 does; entries are compared with repeated and trailing `/` removed. A user `environment.d` file counts even when the session reads it and a later assignment (in a profile, say) replaced the value: `unread` means the addition does not reach the session's value, not that the file was never read. One warning per folder, file and line; when several assignments add a folder, the first one scanned counts, in this order: `environment.d` assignments in the generator's order, `~/.bashrc`, `~/.zshrc`, then the profiles in LNCH-001's order. The evidence is that assignment's file and line.
- `dropped` (error): a session's known value is set and does not hold `/usr/share` or `/usr/local/share`, and that folder adds applications. One error per folder and line. The evidence is the first entry of the value's origin that names a file and a line, with the folder as its note; an assignment that does not build on the earlier value starts the origin again, so that is the line that dropped the default.

Home files are judged only with a home.

## Fix

For `unread`, the doctor appends `export XDG_DATA_DIRS="${XDG_DATA_DIRS:-/usr/local/share:/usr/share}:<folder>"` (a folder under the home written as `$HOME/…`) to the profile files LNCH-001 appends to for the sessions the finding names, each file once, in the order they first come up, as LNCH-002 orders its export fix; missing files, links and a last line without a newline are handled as LNCH-001 handles them. A sway session whose login shell is `nologin` or `false` reads no profile file: no file is changed for it, the summary asks you to add the line by hand to a profile it loads, and its warning stays. After the fix the sessions it wrote for have a known `XDG_DATA_DIRS` holding the folder. For `dropped`, nothing is changed: the summary names the file and line and shows a form that keeps the defaults, written in that file's syntax (a profile, `environment.d` or `/etc/environment`) with the folders that line adds. Guided: applied after you confirm.

## Sources

- https://github.com/regolith-linux/ilia/issues/95
