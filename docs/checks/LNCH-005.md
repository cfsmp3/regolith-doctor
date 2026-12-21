# LNCH-005: A terminal launch path opens nothing, a window that cannot appear, or no new window

| | |
|---|---|
| Area | LNCH |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | guided |
| Status | implemented |

## What it detects

Super+Enter, ilia or an application that asks for a terminal does nothing in "Regolith / X11" because the terminal it ends at is foot, which runs only under Wayland; Super+Enter opens Ptyxis the first time and afterwards only raises that window; a hand-written `xdg-terminals.list` names terminals that cannot be used, so the terminal changes or nothing opens; the two sessions, or Super+Enter and ilia, open different terminals; or ilia silently passes over the `TERMINAL` variable.

## How it is detected

The doctor skips builtin sessions from Regolith 3.0 and 3.1 with reason `needs-3.2-session`.

The doctor works from its model of each Regolith session that is installed (see the session model in [architecture](../architecture.md) and the `session` command in [cli](../cli.md)); with no Regolith session package installed it reports nothing, and the parts that read a home report nothing without one. One resolver works out, from files alone, which terminal each launch path ends at in each session, and every finding comes from it. Environment variables come from the session model: the window manager scope for Super+Enter (its binding runs through `systemd-run --user --scope`) and ilia, the session scope for a `Terminal=true` application opened outside ilia. A variable set by a line the model cannot follow leaves what depends on it unjudged. Unset or empty, `XDG_CONFIG_HOME` is `~/.config`, `XDG_CONFIG_DIRS` `/etc/xdg` (`/etc/xdg:/usr/etc/xdg` for the snapshot below), `XDG_DATA_HOME` `~/.local/share`, `XDG_DATA_DIRS` `/usr/local/share:/usr/share` and `XDG_CURRENT_DESKTOP` the session's desktop names (`Regolith:GNOME-Flashback:GNOME` for i3, `Regolith-Wayland:GNOME:sway` for sway); `PATH` has no default.

A path ends at a desktop entry (its id, with an action when one was asked for), at a program (an `Exec` first word, the alternative's target, or the first word of a resource or `TERMINAL` value, quotes stripped), at nothing, or at an undefined choice. Two terminals are the same when their programs have the same base name; the entry id and the action do not count.

- **Super+Enter** runs the value a merged resource file gives `wm.program.terminal` (the session's Xresources resolver; for sway an empty value counts as unset), otherwise the default of the last `set_from_resource` line for `$wm.program.terminal` in the configuration the session loads. Its program is looked up on the window manager scope's `PATH`. On a dpkg system, a program whose links lead through `/etc/alternatives/x-terminal-emulator` ends at the alternative's target; an alternative that dangles, is not executable or is not registered ends the path at nothing (that is PKG-011's finding). A program named `xdg-terminal-exec` ends at the helper's resolution, below, when the script is there to run. Any other program is the terminal. A missing program ends the path at nothing and is not a finding of this check.
- **ilia** takes the first of: `TERMINAL`; the `wm.program.terminal` value a resource file supplies (the configuration's own default never reaches ilia); `xdg-terminal-exec` when the script is on `PATH`, its package version is 0.13.0 or newer (it answers `--print-id`; a script without a package record counts as answering) and its resolution is an entry; `x-terminal-emulator` on `PATH`, as for Super+Enter; then GLib's list. ilia ignores a `TERMINAL` or resource value that holds whitespace, is a relative path with a `/`, is a bare name on no `PATH` directory, or names something that is not an executable regular file; an empty value is absent.
- **A `Terminal=true` application** runs in the first of GLib's list found on the session scope's `PATH`: `xdg-terminal-exec` (its resolution), `kgx`, `gnome-terminal`, `mate-terminal`, `xfce4-terminal`, `tilix`, `konsole`, `nxterm`, `color-xterm`, `rxvt`, `dtterm`, `xterm`. The file manager's "Open in Terminal" is not modelled.

**xdg-terminal-exec's resolution** follows the installed package's version (dpkg's status file or rpm's database; the upstream part of the version, epoch and revision dropped, compared as dotted numbers):

| Rule set | Lists | Entries | Signs and actions | Fallback |
|---|---|---|---|---|
| snapshot (`0~…`) | `XDG_CONFIG_HOME`, then `XDG_CONFIG_DIRS`: each desktop's `<desktop>-xdg-terminals.list`, then `xdg-terminals.list` | `xdg-terminals/` under `XDG_DATA_HOME` and `XDG_DATA_DIRS` | none: a line is an id, `#` comments are cut anywhere | `xterm -e`, when `xterm` is on `PATH` |
| 0.11 to 0.14.0 (and any other version below 0.14.1) | as above, then the same files in `xdg-terminal-exec/` under each `XDG_DATA_DIRS` entry (not `XDG_DATA_HOME`) | `applications/` under `XDG_DATA_HOME` and `XDG_DATA_DIRS`; a file in a subdirectory gets an id with `-` for each `/`; the first file of an id wins | `id.desktop[:action]` picks, `-id` excludes from the fallback, `+id` protects; the first sign for an id wins; a `/` line is a directive; an excluded id cannot be picked either | the applicable, non-excluded entries of the first entry directory that has any |
| 0.14.1 and newer, or no package record | as above | as above | as above, but an explicit pick of an excluded id works | as above |

Lists are read highest priority first, so the i3 session reads `regolith-`, `gnome-flashback-`, `gnome-` and the plain list, the sway session `regolith-wayland-`, `gnome-`, `sway-` and the plain list. Every sign is gathered before the pick lines are walked; the first applicable pick wins and the lines after it are not read. An entry applies (0.11 and newer) when its file exists (`missing`), it is not `Hidden=true` (`hidden`), its `Categories` hold `TerminalEmulator` (`not-terminal`), its `TryExec` and the first word of its `Exec` (or of the requested action's) are on `PATH` (`try-exec`), and a requested action is listed in `Actions` (`no-action`); on 0.11 to 0.14.0 an excluded id is `excluded` first. `OnlyShowIn` and `NotShowIn` count only in the fallback, `NoDisplay` never, and `DBusActivatable` changes nothing. For the snapshot every entry must exist, not be hidden, show in the session (`not-shown`) and pass `TryExec`/`Exec`. In the fallback one candidate is the pick, several leave the result undefined, none ends at nothing. The helper's cache is ignored.

Each launch path uses its own scope for the helper, list variables and
`TryExec` and `Exec` lookups. When scopes produce the same finding, the
earliest consulting path supplies its wording.

For 0.11 and newer, malformed ids and actions are discarded before resolving
picks and signs. A listed action must have its own `Exec`. In strict execarg
mode, an entry without a recognized command argument key is skipped
(`no-execarg`), after the other applicability checks. The consulting scope's
`XTE_EXECARG_COMPAT` or the first mode directive decides whether legacy
`ExecArg` keys and defaults apply. A distribution's
`/usr/share/xdg-terminal-exec/xdg-terminals.list` participates in list priority
like the other data-directory lists.

Findings, each naming its session and opening with its launch path, `Super+Enter`, `ilia` or `a Terminal=true application`:

- `wayland-only` (error, i3 only): a path of the X11 session ends at `foot.desktop`, `footclient.desktop`, `foot-server.desktop` or a program named `foot` or `footclient`, or at an undefined fallback with one of them among its candidates. One finding per path.
- `single-instance` (warning, Super+Enter only): Super+Enter ends at the program `ptyxis`, not through the `new-window` action of `org.gnome.Ptyxis.desktop` (which has `Exec=ptyxis`, `DBusActivatable=true` and the action `new-window` running `ptyxis --new-window`), and for a program value or alternative target the value's words hold no `--new-window`. No other terminal counts as single-instance. One finding per session.
- Skipped list lines (warning), with the reason as the note: each pick line the resolution passed over before its result, or every pick line when nothing was picked. Signs and directives are never reported.
- `unresolved` (error): the resolution ends at nothing and a path reaches the helper. One per session.
- `undefined` (warning): the fallback leaves several candidates, listed in byte order of their ids. One per session.
- `differs` (info): Super+Enter and ilia of one session, or one path in the two sessions, open different terminals. Nothing and undefined results are not compared.
- `ignored` (warning): `TERMINAL` is set to a non-empty value ilia passes over (`whitespace`, `relative`, `not-on-path`, `not-executable`).

The skipped-line, `unresolved` and `undefined` findings appear only when a path consults the resolution, and open with the earliest such path, counting Super+Enter, then ilia, then the `Terminal=true` application.

The evidence starts with the deciding line, then what it leads to: the list line, the `TERMINAL` line, the resource line, the `set_from_resource` line of the default, or `/etc/alternatives/x-terminal-emulator` (noted with the value or target it decides, or with the reason word), then the entry's `Exec` line (noted `id.desktop` or `id.desktop:action`) or the program (noted with its base name). Through the fallback the first item is the helper script noted `fallback`, followed by the entry, by `xterm`, or by every candidate of an undefined fallback. A program of GLib's list carries only that program. `unresolved` names the script run by the earliest path that reaches it, noted `no applicable entry` (`xterm not on PATH` for the snapshot); `differs` names each side's deciding line, Super+Enter's or the i3 session's first.

## Fix

For `single-instance`, when `/usr/bin/xdg-terminal-exec` is installed and resolves to `org.gnome.Ptyxis.desktop:new-window` in every installed session, the doctor sets `wm.program.terminal: /usr/bin/xdg-terminal-exec` in the `Xresources` of each installed session's user settings directory (`$XDG_CONFIG_HOME/regolith3` as the session models it, else `~/.config/regolith3`), once per distinct file, never in an administrator directory: the last plain `wm.program.terminal:` line is rewritten in place, otherwise the line is appended (the file is created when it is missing). When one of those files has preprocessor lines it leaves the change to you. Otherwise it explains that adding `org.gnome.Ptyxis.desktop:new-window` to `~/.config/xdg-terminals.list` restores a window per press. The other findings say what to change. Guided: applied after you confirm.

## Sources

- https://github.com/regolith-linux/regolith-session/pull/102
- https://github.com/regolith-linux/regolith-session/pull/134
- https://github.com/regolith-linux/regolith-wm-config/pull/139
- https://github.com/regolith-linux/ilia/pull/197
- https://github.com/Vladimir-csp/xdg-terminal-exec
