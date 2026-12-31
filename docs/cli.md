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
| `--user <NAME>` | The user whose configuration is inspected; the home directory comes from the root's passwd file (planned: the option is accepted but has no effect yet, and does not exit with 4). |
| `--snapshot <DIR>` | Judge the session recorded with `snapshot save DIR` instead of the running one: every probe reads its answer from `DIR/snapshot.json` (see [Snapshots](#snapshots)). |
| `--json` | Machine-readable output. |
| `--no-color` | No colour in text output. |

Global options may come before or after the command.

## Commands

| Command | Does | State |
|---|---|---|
| `check [--area A]... [--id ID]... [--session i3\|sway\|both]` | Run checks and print findings. | works; A11Y-001 to A11Y-005, ENV-001, APT-001 to APT-015, the audio checks AUD-001 to AUD-005, the package checks (including missing feature providers, PKG-004, and third-party package breakage, PKG-009), LOOK-001, LOOK-003, KBD-001, SES-007, PWR-002 and DISP-002, the power checks PWR-004 to PWR-025, the end-session checks EXIT-001 to EXIT-005, the look checks LOOK-002, LOOK-005, LOOK-006 and LOOK-009 to LOOK-012, the session checks (including SES-006, SES-014 and SES-015 for display managers, LNCH-005 for the terminal each launch path opens, LNCH-006, LNCH-007, LNCH-008 and LNCH-009 for ilia pages, LNCH-010 through LNCH-013 for default applications and media keys, SES-016 for unreadable administrator settings, SES-017 to SES-020 for session services, SES-021 to SES-024 for airplane-mode and Bluetooth keys, GNOME's rfkill service, Bluetooth power and other programs that switch the radios, LOC-001 to LOC-004 for location services, AUTO-001 to AUTO-003 for what starts with each session, and NOTIF-003, NOTIF-004 and NOTIF-005 for the notification daemon each session starts, its saved queue and the bar and viewer that read it), the picom configuration checks COMP-005 to COMP-008, the graphics-driver checks GPU-001 to GPU-004, the input checks INPUT-001 to INPUT-013, the input method checks KBD-005, KBD-006, KBD-007, KBD-008, KBD-009 and KBD-010, the key remapping checks KBD-011 to KBD-015, the resource checks, the XWayland checks (XWL-001 to XWL-007), the screen capture checks (CAP-001 to CAP-008 and PORT-005), the window manager configuration checks (CFG-001, CFG-002, CFG-003, CFG-004, CFG-005, CFG-006, CFG-007, CFG-009, CFG-010, CFG-012, CFG-013, CFG-014, CFG-016, CFG-017, CFG-018, CFG-019, CFG-020, CFG-021, CFG-022, CFG-023, CFG-024, CFG-025, CFG-026, CFG-027, CFG-028, PWR-001 and KBD-004), the live checks CFG-015, XRES-009, DISP-003, DISP-004, DISP-005, DISP-006, BAR-004, COMP-004, PORT-002 and NOTIF-002, and BAR-001, BAR-002, BAR-003, BAR-005, BAR-007, DISP-001, DISP-007, KBD-002, KBD-003 and PWR-003, the layered bar checks BAR-008 to BAR-011 (shipped blocks that come back in the layered X11 bar, sway bar fragments that are skipped or ignored, a shared block one session hides or changes, a time format only one bar shows), the third-party bar checks BAR-012 to BAR-015 (a bar such as polybar or Waybar drawn beside the shipped bar or started twice, a bar the session cannot run or dock, a bar configuration that does not load, modules and a tray that stay empty), the layout checks DISP-008 to DISP-012 (a second kanshi next to Regolith's or kanshi's own file it never reads, shadowed kanshi profiles, sway output lines kanshi overrides, a monitors.xml GNOME Flashback refuses, xrandr, autorandr and screenlayout commands), the workspace output checks DISP-013, DISP-014, DISP-015 and DISP-016 (output names only the other session's naming produces, the words `primary` and `nonprimary`, the i3 workspace-return helper, two assignment lines for one workspace), the monitor division checks DISP-017, DISP-018, DISP-019 and DISP-020 (a monitor divided in one session only, sway split lines refused or never applied, display tools that cannot see the parts), the display scaling checks DISP-021, DISP-022, DISP-023 and DISP-024 (a text factor derived for i3 that enlarges sway too, an Xft.dpi X11 applications in sway inherit, toolkit scale variables both sessions read, a display scale only one session applies), the removable media checks MEDIA-001 to MEDIA-004, the Flatpak checks FLAT-001 to FLAT-004 (a Flatpak application a session starts that is not installed where the start looks, that cannot open a window there, that does not see the session's theme, also for strictly confined snaps, or that has no secret store or another one than the host), the monitor checks MON-001 to MON-005, the start-path checks START-001, START-002, START-003, START-004, START-005 and START-006, and the checks that ask the real programs, CFG-011, SES-005, LOOK-004, LOOK-007 and BAR-006, so far |
| `explain <ID or topic>` | Print a check's documentation. Topics ("how do I change the bar font") are planned. | works for check ids |
| `session [--session i3\|sway\|both] [VAR]...` | How each Regolith session is put together: its environment with the origin of every value, its autostart entries, portal backends and notification owners (see [Session](#session)). | works |
| `keys [--session S] [KEY]...` | Effective Xresources values per session, with the file and line that set each one (see [Keys](#keys)). | works |
| `settings [--session i3\|sway\|both] [SCHEMA[:PATH] [KEY]]` | Effective GSettings values per session, with the layer each one comes from (see [Settings](#settings)). | works |
| `bar [--session i3\|sway\|both]` | What each session's bar loads and where each entry comes from (see [Bar](#bar)). | works |
| `keyboard [--session i3\|sway\|both] [--layout L [--variant V] [--options O] [--model M]]` | The keyboard layouts each session settles on, and what every key types (see [Keyboard](#keyboard)). | works |
| `config [--session i3\|sway\|both]` | The window manager configuration of each session: the files read with their owning packages, the variables, every binding with its origin, the bars and the execs (see [Window manager configuration](#window-manager-configuration)). | works |
| `fix [--dry-run] [--id ID]... [--yes] [--plan FILE]` | Apply file fixes and actions in the running session, or show them as a patch (see [Fixes](#fixes)). | works; the apt-source fixes, the fix for autoremove, AUTO-002's comment-out of a duplicate user `exec` line, the session fixes (COMP-001's picom settings and NOTIF-004's saved notification queue among them), the resource fixes, the window manager configuration fixes, BAR-004's and LOOK-005's fixes, the bar and monitor-profile fixes, the guided input commands (INPUT-002, INPUT-003, the user-side causes of INPUT-005, and touchscreen resets in INPUT-007), PWR-004's move of swayidle files, PWR-007's comment-out of a power-key binding powerd replaces, the guided audio commands (AUD-001, AUD-002 and AUD-003), AUD-004's removal of a server assignment from a client configuration in the home, A11Y-001's user partial with the typing-aid lines sway is missing and its guided settings command for i3, SES-022's removal of a home mask link on GNOME's rfkill units, and the reload and restart-unit actions |
| `undo [TXID]` | Undo a fix transaction, the newest applied one by default. | works |
| `history` | List fix transactions. | works |
| `validate [--session i3\|sway\|both]` | Ask `i3 -C` and `sway -C -d` about each session's root configuration and map every message to a file and line (see [Validate](#validate)). | works, for the root `/` only |
| `live [--session i3\|sway\|both]` | What the running session (or a snapshot) reports: configuration, outputs, workspaces, bars, resources, bus, units and journal (see [Live](#live)). | works |
| `snapshot save <DIR>` | Record every probe's answer for replay with `--snapshot` (see [Snapshots](#snapshots)). | works |
| `compare --from SIDE --to SIDE [--from-snapshot DIR] [--to-snapshot DIR] [--area A]... [--session i3\|sway\|both] [--all]` | What changed for Regolith between two systems: two roots, two snapshots, or a root with its snapshot (see [Compare](#compare)). | works |
| `tui [--session i3\|sway\|both]` | A full-screen, keyboard-only console front end: the findings, the fixes with their patches, and the transactions with undo (see [Console](#console)). | works |
| `report [--session i3\|sway\|both] [--no-redact \| --redact] [-o FILE]` | A support report for bug reports: what `regolith-diagnostic` prints, then the findings, with private data replaced; `-o` writes it as one bundle file (see [Report](#report)). | works |
| `upgrade-check --to <CODENAME> [--lists <DIR>]` | Foretell what an Ubuntu release upgrade to CODENAME would do to Regolith: whether the upgrader offers it, what happens to the Regolith source and, from the target's package lists, to each Regolith package (see [Upgrade check](#upgrade-check)). | works |

Advice that names a package manager command names apt's on a dpkg system and dnf's on an rpm system (`sudo dnf install`, `sudo dnf reinstall`, `sudo dnf remove`), with Fedora's package names (`mate-polkit` for `mate-polkit-bin`, `xorg-x11-drv-synaptics-legacy` for `xserver-xorg-input-synaptics`).

`check --id` with a catalogued but not yet implemented id exits with status 4; an id that is not in the catalog exits with status 3.

The catalogue documents 288 checks. On a Debian-family root, a full `check` lists 287 checks, 242 with `--session i3` and 267 with `--session sway`. The APT area runs 15 checks. BAR-008 and BAR-009 cover the i3 and sway parsers respectively. BAR-010 and BAR-011 compare the two sessions. BAR-012 through BAR-015 cover external bar starts and configuration.
`check --area exit` runs the five end-session checks (EXIT-001 to EXIT-005).
`check --area gpu` runs the four NVIDIA checks (GPU-001 to GPU-004).
`check --area lnch` runs the thirteen launcher checks. LNCH-010 through LNCH-013 diagnose browser and media shortcuts, default application choices and the inputs to xdg-utils.
`check --area mon` runs the five monitor checks (MON-001 to MON-005): display profiles that nothing applies, sway colour profiles that regolith-displayd replaces, calibration loaders, automatic rotation and the primary display Xwayland sees.

The APT and package checks are about dpkg and apt, the DNF checks about rpm and dnf; the package checks with an rpm counterpart (PKG-002, PKG-003, PKG-004, PKG-005, PKG-007, PKG-008 and PKG-009) run on both, reading rpm's database and dnf's state on an rpm system, and PKG-012 and PKG-013, which are about rpm systems only, run on both and report nothing on a dpkg system. A system keeps its packages with rpm when its os-release `ID` or `ID_LIKE` names `fedora`, and with dpkg otherwise (no os-release file included). The checks of the other package system do not run: they are listed in `skipped` with reason `needs-dpkg` (on an rpm system) or `needs-rpm` (on a dpkg system), and the text output prints one line naming them before the summary.

`check --session i3` or `--session sway` runs the checks that concern that session and prints only the findings about it: a finding tagged for both sessions is printed tagged for the selected one alone, a finding tagged only for the other session is not printed, and a finding tagged for no session (one about the system as a whole) is printed. The summary line and the exit status count only the printed findings; the list of checks run (`checks` in `--json`) is unchanged. `--session both`, the default, prints every finding with all its sessions.

On Fedora Atomic (Silverblue, Kinoite, Sway Atomic and the other image-based variants), rpm-ostree changes the packages, not dnf. dnf5 refuses a package transaction there, except a `--transient` one that a reboot undoes. A root is Fedora Atomic when it is an rpm system and either `/run/ostree-booted` exists (a booted system) or its os-release `VARIANT_ID` is one of `silverblue`, `kinoite`, `kinoite-mobile`, `sway-atomic`, `budgie-atomic`, `cosmic-atomic`, `miraclewm-atomic`, `coreos` and `iot`, or the older `sericea` and `onyx` (a copy of an image). There, every finding's advice and every command of a fix plan is rewritten in one place (`doctor_core::atomic`), whatever check wrote it. `dnf install` becomes `rpm-ostree install`. `dnf upgrade` becomes `rpm-ostree upgrade`, which upgrades the whole image. `dnf remove` becomes `rpm-ostree uninstall` for a layered package, or `rpm-ostree override remove` for one the image has. The advice then says that rpm-ostree applies the change at the next boot. `dnf reinstall`, `dnf mark`, `dnf versionlock`, `dnf autoremove`, `dnf distro-sync`, `dnf downgrade` and `dnf swap` have no rpm-ostree counterpart, so the advice becomes a statement of why and of what to do instead, and a fix plan leaves the step to you. dnf commands that only change configuration under `/etc` (`dnf copr`, `dnf config-manager`) or only read (`dnf list`) stay as they are: they work on Atomic too, and rpm-ostree reads the same repository and override files. On every other root the advice is unchanged.

Findings name only the Regolith sessions installed on the system, by the rule the settings checks use: the i3 session is installed when `/usr/share/xsessions/regolith-x11.desktop` exists, the sway session when `/usr/share/wayland-sessions/regolith-wayland.desktop` does. On a system with only the sway session, a finding about both sessions is tagged `sway`, so `--session i3` does not print it. A finding that a check tags with a session that is not installed, and no installed one, keeps its tag; on a system with neither session, findings keep the sessions their check gives them.

The session checks look only at the Regolith sessions whose packages are installed: the X11 session (i3) when the package database has `regolith-session-flashback` installed, the Wayland session (sway) when it has `regolith-session-sway`. The package database is dpkg's status file, or, on Fedora and every system whose os-release `ID` or `ID_LIKE` names `fedora`, rpm's database (`/usr/lib/sysimage/rpm/rpmdb.sqlite`, else `/var/lib/rpm/rpmdb.sqlite`, with its write-ahead log), read without running rpm. On a tree with neither they report nothing, except SES-023 and SES-024, which judge Bluetooth power and the system's radio managers for the machine as a whole. Checks that read files in the home report nothing without a home. The display manager checks (SES-006, SES-014 and SES-015) read the display manager `display-manager.service` starts, its configuration and the user's remembered session from files on Debian and Ubuntu; they start no program, and SES-006 keeps its AccountsService rule on rpm systems and where no display manager can be told.

On dpkg systems, without the corresponding modern desktop file, the installed session package and the launch command in `regolith.desktop` (i3) or `regolith-sway.desktop` (sway) also identify an installed session. The i3 command is `/usr/bin/regolith-session`; the sway command invokes gnome-session with `--session=regolith-wayland`. When neither entry qualifies, the package-based checks still use the modern spec for an installed session package, so they can report a missing file.

The 59 checks that need the 3.2+ startup layout list builtin sessions from 3.0 and 3.1 as skipped with `needs-3.2-session`. These are A11Y-005, AUTO-001, AUTO-002, AUTO-003, SES-004, SES-009, SES-013, SES-016, LNCH-001, LNCH-002, LNCH-004, LNCH-005, LNCH-006, LNCH-007, LNCH-008, LNCH-009, LOC-001, LOC-002, LOC-003, LOC-004, COMP-001, COMP-002, COMP-005, COMP-006, COMP-007, COMP-008, NOTIF-001, NOTIF-003, NOTIF-004, NOTIF-005, PORT-001, PORT-003, PORT-004, KBD-005, KBD-006, KBD-007, KBD-008, KBD-009, KBD-010, KBD-011, PWR-004, PWR-005, PWR-006, PWR-007, PWR-008, PWR-009, PWR-010, PWR-011, PWR-012, PWR-013, INPUT-002, INPUT-005, INPUT-006, INPUT-007, INPUT-008, INPUT-009, XWL-001, XWL-002 and XWL-003; INPUT-005 through INPUT-009 skip only the sway session, since before 3.2 the sway configuration started regolith-inputd, and LNCH-006 to LNCH-009 list the skip only when ilia is installed, since without it they judge nothing. In a mixed installation the check keeps findings for the session it can judge. The text output also lists the skip reason.

PWR-014 through PWR-025 judge modern installed sessions. Builtin configurations stay quiet. PWR-018 through PWR-021 report ineffective brightness settings and controls, different device choices, and steps that can blank a raw panel. PWR-022 through PWR-025 cover keyboard-light keys, UPower device selection, per-session handling and competing writes.

The live checks (CFG-015, XRES-009, DISP-003, DISP-004, DISP-005, DISP-006, BAR-004, COMP-004, PORT-002 and NOTIF-002) take their facts from the running session's answers, or from a snapshot's, and name the session the answers belong to (see [The running session](#the-running-session)). They run only for an installed session. When there is no session data at all, because no snapshot was given and no running session was found, or the root is not `/` and no snapshot was given, each of them reports nothing and is listed as skipped: `check --json` carries `skipped`, a list of `{ "id", "reason" }` sorted by id with reason `needs-session`, and the text output prints one line naming them before the summary. A probe that did not answer `ok` makes its facts unknown, and a check whose facts are unknown reports nothing without being listed as skipped.

The checks that ask the real programs (CFG-011, SES-005, LOOK-004, LOOK-007 and BAR-006; see [Programs the doctor starts](#programs-the-doctor-starts)) run only for the root `/` without `--snapshot`, and never for `report`. Under any other root, with `--snapshot`, or in a report, each of them reports nothing and is listed in the same `skipped` list, in id order with the live checks, with reason `needs-programs`; the text output names them on a line of their own. Where it runs, CFG-011 is also listed as skipped, with reason `runs-commands`, when a session it covers (the one `--session` names, or any) came out `not-run` in [`validate`](#validate) because an include line would run a command: the window manager's checker never looked at that session's configuration, so no finding means nothing there. Its findings about the other session still count. The text output prints ``skipped, an include line would run a command, so the window manager's checker was not started (`validate` names the line): CFG-011``. A skip never changes the exit status. BAR-007 is never skipped: it asks the sway bar's i3status-rs its `--version` only under those same conditions, and otherwise judges from the package database alone.

The resource checks run only when the package database says `regolith-session-common` is installed (in dpkg's status file, `install ok installed`); on any other tree they report nothing. Except for the look selection and workspace names, they look only at the home's resource files, so without a home they report nothing either. They resolve both sessions, then keep, by the rule above, only the installed sessions in each finding: a problem only the session that is not installed has (a line continued with `\` on an i3-only system, which only sway misreads) is not reported, and its fix is not offered.

The window manager configuration checks judge a session only when its package is installed, by the session checks' rule, and only when it has a root configuration (see [Window manager configuration](#window-manager-configuration)); home files count only with a home. Every finding of these checks names exactly one session: a file both sessions load, such as a file of `~/.config/regolith3/common-wm/config.d`, draws one finding per session, each naming its own session.

The file-only checks cover screenshot tools (CAP-001), capture helpers (CAP-002), save destinations (CAP-003), the GNOME Flashback switch (CAP-004, i3 only) and the wlr backend's screen-share picker (PORT-005, sway only). The recording checks cover installed encoders (CAP-005), PATH shadowing (CAP-006), incompatible user commands (CAP-007), and the Videos destination (CAP-008). The text report lists the capture checks that ran above the summary.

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
        "configs": ["/usr/share/xdg-desktop-portal/regolith-portals.conf"],
        "frontend": { "version": "1.20.3-1", "reads_configuration": true },
        "ignored": []
      },
      "notifications": [
        { "source": "partial", "path": "/usr/share/regolith/common/config.d/82_rofication-ilia", "name": "rofication-daemon" }
      ]
    }
  }
}
```

- `sessions` holds the selected sessions that are installed, keyed `i3` and `sway`, `i3` first; with none installed it is an empty object.
- `layout` is present on builtin sessions, as `"builtin-3.0"` before session package version 1.0 and `"builtin-3.1"` from version 1.0 in Debian version order. The text output prints the same layout name.
- `desktops` is the session's desktop list, in order: the session file's `DesktopNames`, or the launcher's built-in list (`Regolith:GNOME-Flashback:GNOME`, `Regolith-Wayland:GNOME:sway`). `desktops_from` is the `{ "path", "line" }` of the `DesktopNames` key, or the string `"default"`.
- `environment` is keyed by variable name, sorted: every variable set in either scope, or the `VAR`s asked for. Each has a `session` and a `window_manager` entry: `value` (a string, `null` when unset in that scope or not known) and `origin`, the assignments that made the value, in the order they applied. A value the doctor cannot follow (a shell line it does not understand) has `"unknown": true`. Each origin is `{ "layer", "path", "line" }`. The layers are `systemd` (the user manager's own `HOME`, `USER`, `LOGNAME`, `SHELL`), `environment.d`, `display-manager`, `pam`, `profile` (a shell file), `xsession` (the X11 session's Xsession additions to `XDG_CONFIG_DIRS` and `XDG_DATA_DIRS`), `launcher`, `env-file` (the session's `~/.config/regolith3/<i3|sway>/env`) and `session-script` (sway's session script). `systemd`, `display-manager`, `launcher` and `pam` are built in: their `path` and `line` are `null`. `xsession` and `session-script` name their file with a `null` line.
- `autostart` has one entry per desktop-file id found, sorted by id: `path`, the winning file (`null` when no file of the id counts), `started`, `reason` (`null` when started) and `shadowed`, the other files of the id, in directory order. The reasons are `disabled` (`X-GNOME-Autostart-enabled=false`), `hidden` (`Hidden=true`), `not-shown` (`OnlyShowIn`/`NotShowIn`), and `hidden-under-systemd` (`X-GNOME-HiddenUnderSystemd=true`, except for classic builtin sessions), checked in that order. The final check yields `condition` (classic generation only) when `AutostartCondition` is false, or `systemd-skip` in the current generation when `X-systemd-skip=true`. The reason `ignored` means no file loads for the id. The current generation loads only entries in the `Application` phase or with no phase key.
- `portals` gives the first configuration file consulted in `config` (`null` when there is none), `fallback` (`true` when no configuration file was found), `interfaces`, the backend chosen for each of `FileChooser`, `AppChooser`, `Screenshot`, `ScreenCast`, `Settings`, `Secret`, `Notification`, `Inhibit` and `Print` (`null` for none; for `Settings` the first of its backends), `settings`, every backend serving `Settings` in order, and `configs`, every configuration file consulted, in order. `frontend` is `{ "version", "reads_configuration" }`: the installed `xdg-desktop-portal` package's version (`null` when it is not installed) and whether it reads configuration files, `false` for a release older than 1.17, whose 1.16 rules then pick the backends (see PORT-004): then `config` is `null`, `configs` is `[]`, `fallback` is `true`, and `ignored` lists the configuration files 1.17 would consult, in order; otherwise `ignored` is `[]`. The text form then gives the version, says that no configuration file is read and lists the ignored files.
- `notifications` lists who can own `org.freedesktop.Notifications`, sorted by path: `source` is `service` (a D-Bus service file), `autostart` (a started autostart entry whose program is a known daemon) or `partial` (Regolith's own daemon, started by its window manager partial); `path` is the file naming it and `name` the program.

## Keys

`keys [--session i3|sway|both] [KEY]...` prints what resource keys are set to in the i3 session (X11) and the sway session (Wayland), computed from the files under the root and the home, without starting any program and without asking a running session. It writes nothing and exits 0, or 3 on a usage error: a `KEY` holding `*` or `?`. The default is both sessions.

Without a `KEY` it lists every entry name of the selected sessions' resources (a loose X11 pattern under its pattern text) and every key the installed window manager configuration reads, in byte order. With `KEY` arguments it lists those names, in the order given; a name nothing sets or reads is listed with null values.

How each session gets its resources:

- **Load order.** The i3 session merges every file of `/etc/X11/Xresources` whose name matches `[A-Za-z0-9_-]+`, in name order (on Fedora, where `/etc/X11/Xresources` is one file, that file, without the preprocessor), then `~/.Xresources` when it exists, then `~/.config/regolith3/Xresources` when it exists, the look's `root` and the user file again; finally every entry whose line `name:<TAB>value` matches the regular expression `wm.workspace.` has each `"` of its value turned into `'`. The sway session merges `~/.Xresources` when it is a regular file, then twice the user file, the look's `root` and the user file, each when it is a regular file; finally every key containing `wm.workspace.` gets the same quote rewrite. The user file and the look's `root` are preprocessed with `-I ~/.config/regolith3/Xresources.d`.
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

## The running session

`check`, `live`, `snapshot save`, `report` and `fix` ask the running session itself, but only for the root `/` and only without `--snapshot`. Under another root or with `--snapshot` nothing live is read: no variable below is consulted, no socket is opened and no program is started.

Asking live, the doctor reads these environment variables and no others:

| Variable | Use |
|---|---|
| `SWAYSOCK` | Window manager IPC socket, tried first. |
| `I3SOCK` | Window manager IPC socket, tried when `SWAYSOCK` is unset or empty. |
| `DBUS_SESSION_BUS_ADDRESS` | Session bus address: its first entry when that is `unix:path=` or `unix:abstract=`. |
| `DISPLAY` | X11 display (`:N`, `:N.S` or `unix:N`), on i3 only. |
| `XAUTHORITY` | X11 authority file; when unset, `<home>/.Xauthority`. |
| `XDG_RUNTIME_DIR` | The bus address `unix:path=<XDG_RUNTIME_DIR>/bus` when `DBUS_SESSION_BUS_ADDRESS` gives none, and the journal call's environment. |
| `HOME` | The journal call's environment. |
| `XDG_SESSION_TYPE`, `DESKTOP_SESSION` | The `session.environment` probe; only `report` and `snapshot save` consult them. |

Every other command reads no environment variable except `$HOME` for the home when the root is `/`.

A run talks to one window manager session, the one whose socket answers `GET_VERSION`: a reply with `"variant": "sway"` is sway, one without `variant` is i3. When no socket answers within the timeout there is no running session; the bus, unit and journal probes still run, and `session` is `null`.

Each question is a *probe*, recorded with a status: `ok`; `unavailable` when it cannot be made at all (no address, no socket, no program, or a question for the other window manager); `timeout`; or `error` with the error text when it fails in flight. The timeouts are 5 s for one IPC request, one D-Bus call and one X11 request, and 10 s for the journal call as a whole.

| Probe | Asks |
|---|---|
| `wm.version`, `wm.outputs`, `wm.workspaces`, `wm.config`, `wm.binding_state` | `GET_VERSION`, `GET_OUTPUTS`, `GET_WORKSPACES`, `GET_CONFIG`, `GET_BINDING_STATE` over the IPC socket. |
| `wm.bar_ids`, `wm.bars` | `GET_BAR_CONFIG` for the list of bar ids, then for each bar. |
| `x11.resources` | i3 only: the `RESOURCE_MANAGER` property of the X11 root window. |
| `x11.screen` | i3 only: the first screen's size in pixels and millimetres from the connection setup; then, when the server has the RANDR extension, the version it agrees to for 1.6 (`RRQueryVersion`) and, from RANDR 1.5 on, its active monitors (`RRGetMonitors` with the active flag) with each name atom's string (`GetAtomName`). |
| `trawl.resources` | sway only: `org.regolith.trawl1.Query("")` on the session bus. |
| `bus.notifications` | The owner and the queued owners of `org.freedesktop.Notifications`, with each one's process id and `GetServerInformation` answer. |
| `bus.portal` | The owner of `org.freedesktop.portal.Desktop`, whether it is activatable, the portal object's interfaces, its Settings `version` and `ReadOne("org.freedesktop.appearance", "color-scheme")`. |
| `systemd.units` | The systemd user manager's state of `regolith-compositor-picom.service`. |
| `systemd.environment` | The systemd user manager's `Environment`. |
| `journal` | The compositor unit's entries in the user journal. |
| `session.environment` | The doctor's own `XDG_SESSION_TYPE` and `DESKTOP_SESSION`. |
| `system.uname` | The running kernel's identity, from `/proc/sys/kernel/{ostype,hostname,osrelease,version,arch}`: `error` when any of them cannot be read. |

`report` and `snapshot save` ask every probe; the other commands ask only the ones their checks need, and never `session.environment` or `system.uname`.

The journal reader is started only while asking live for `check`, `live`, `snapshot save` and `report`: `/usr/bin/journalctl --user --boot --output=json --no-pager --quiet --lines=200 --user-unit=regolith-compositor-picom.service`, with an environment holding only `HOME` and `XDG_RUNTIME_DIR`, standard input from `/dev/null`, killed after 10 s. A missing `journalctl`, a non-zero exit or a timeout makes the journal probe `unavailable`; the run goes on. The only other programs the doctor starts are the seven below.

### Programs the doctor starts

Besides the journal reader, `validate` and the checks CFG-011, SES-005, LOOK-004, LOOK-007, BAR-006 and BAR-007 (for `check`, the window and the console, and LOOK-004's fix commands for `fix` and the plans of the window and the console; never for `report`), and `bar` for the sway bar's status program, start exactly these programs, in exactly these shapes, and no other:

| Program | Arguments | Environment (nothing else) |
|---|---|---|
| `/usr/bin/i3` | `-C -V -c <root configuration or its copy>` | `HOME=<home>`, `XDG_RUNTIME_DIR=<private dir>` |
| `/usr/bin/sway` | `-C -d -c <root configuration or its copy>` | `HOME=<home>`, `XDG_RUNTIME_DIR=<private dir>`, `WLR_BACKENDS=headless`, `WLR_RENDERER=pixman` |
| `/usr/bin/bash` | `-n <file>` | empty |
| `/usr/bin/dash` | `-n <file>` | empty |
| `/usr/bin/zsh` | `-n <file>` | empty |
| `/usr/bin/fc-match` | one pattern, optionally preceded by `-f <format>` | `HOME=<home>`, `XDG_CACHE_HOME=<private dir>` |
| the sway bar's i3status-rs, by the path it resolves to (see [BAR-006](checks/BAR-006.md)) | `--version` (BAR-007 and `bar`, only for a binary no installed package owns), or `--doctor --doctor-skip-live --noicons --font=<font> <configuration>` (BAR-006) | `HOME=<home>`, `PATH=/usr/bin:/bin`, `XDG_CACHE_HOME=<private dir>` |

Without a home, `HOME` is left out. With root's rights the doctor starts the sway bar's i3status-rs only when that file and every directory above it belong to root and none can be written by its group or others, and then by its real path, so it never runs a build a user could replace. The copy is the one `validate` writes into the private directory when it expands the partials helper line itself (see [The partials helper line](#the-partials-helper-line)). No shell is started to carry a command line (sway itself runs `sh -c -- uname -a` at startup, and i3status-rs runs fontconfig's `fc-match` and `fc-list` from `PATH`), and no include line the doctor lets a checker read runs one. Each distinct run is made at most once per command. Standard input is `/dev/null` and the working directory is the private directory; no `LANG` or `LC_*` variable is set, so both window managers order glob matches by bytes. Each run gets a fresh private directory `/tmp/regolith-doctor-XXXXXX` with mode 0700, removed with everything in it before the command finishes; without a writable `/tmp` the command fails with status 3 and says why. A run gets at most 10 seconds, after which it is killed and reaped. The programs run only when the root is `/` and no `--snapshot` is given: both window managers resolve absolute include paths against the real filesystem, and fontconfig reads the real font configuration, so none of them can be pointed at another root.

[Architecture](architecture.md#reading-the-system) describes the protocols and where i3 and sway answer differently.

## Live

`live [--session i3|sway|both]` prints what the probes found, in one shape for both window managers, live or from `--snapshot`. It writes nothing and starts nothing but the journal call. It exits 0, or 3 on a usage error (an unreadable snapshot included).

`live --json` prints one object:

```json
{
  "schema_version": 1,
  "session": "i3",
  "source": "live",
  "wm": {
    "version": { "major": 4, "minor": 25, "patch": 1, "human_readable": "4.25.1" },
    "socket": "/run/user/1000/i3/ipc-socket.1234",
    "config": {
      "root": { "path": "/etc/regolith/i3/config", "matches_disk": true },
      "files": [{ "path": "/etc/regolith/i3/config", "matches_disk": true, "exists": true }]
    },
    "outputs": [{ "name": "eDP-1", "active": true, "primary": true, "rect": { "x": 0, "y": 0, "width": 1920, "height": 1080 }, "current_workspace": "1", "make": null, "model": null, "serial": null }],
    "workspaces": [{ "name": "1", "num": 1, "output": "eDP-1", "visible": true, "focused": true }],
    "bars": [{ "id": "bar-0", "mode": "dock", "position": "bottom", "tray_outputs": ["primary"], "status_command": "i3xrocks" }],
    "resources": { "wm.bar.trayoutput": "primary" }
  },
  "screen": {
    "width": 1920, "height": 1080, "width_mm": 508, "height_mm": 286, "randr": "1.6",
    "monitors": [{ "name": "eDP-1", "primary": true, "automatic": true, "x": 0, "y": 0, "width": 1920, "height": 1080, "width_mm": 344, "height_mm": 194 }]
  },
  "bus": { "notifications": { "owner": ":1.12", "queue": [] }, "portal": null },
  "systemd": { "units": [], "environment": [] },
  "journal": []
}
```

- `session` is `i3`, `sway` or `null`; `source` is `live`, `snapshot`, or `null` when there is no session data.
- `wm` is `null` without a window manager session, and when `--session` names the other one. `socket` is the socket that answered (from the snapshot under `--snapshot`). `config.root.matches_disk` is `true` when the loaded root configuration equals the file's current bytes under the root, `false` when they differ or the file is gone, and `null` when the file cannot be read. `config.files` is `null` on sway; on i3 it lists the loaded files in loaded order, root first, each compared the same way, with `exists`.
- `outputs` keeps the reply's order; on i3 `make`, `model` and `serial` are `null`, on sway `primary` is `false`. `workspaces` keeps the reply's order. `bars` keeps the bar-id order; on sway a bar without a tray list is shown with `["*"]`. `resources` is the loaded resource database, name to value in its order. Each of these is `null` when its probe was not `ok`.
- `screen` is the `x11.screen` data (see [Snapshots](#snapshots)), or `null` when that probe was not `ok` (always on sway). The text form prints one line per monitor: `monitor <name>: <width>x<height>+<x>+<y>, <width_mm>x<height_mm> mm` (a negative position written with `-` instead of `+`), followed by `, primary` and `, automatic` when those flags are set. `compare` takes no part in the screen.
- `bus` holds the `bus.notifications` and `bus.portal` data, each `null` when its probe was not `ok`, and is `null` when the bus could not be reached. `systemd` holds `units` and `environment`, and is `null` when the manager could not be reached. `journal` lists `{ "unit", "priority", "message", "timestamp" }`, oldest first, from each entry's `_SYSTEMD_USER_UNIT` (or `UNIT`), `PRIORITY`, `MESSAGE` and `__REALTIME_TIMESTAMP`, or is `null`.

The text form prints the same facts readably.

## Snapshots

`snapshot save DIR` records every probe's answer in `DIR/snapshot.json`, so that the session can be judged later, or elsewhere, with `--snapshot DIR`.

- `DIR` must not exist, or must be an empty directory. It is created with mode 0700 (missing parents with 0755); the document is written with mode 0600 to a temporary file in `DIR` and renamed into place. Any other `DIR` (a file, a link, a directory with something in it) is a usage error and nothing is written.
- Recording is live: with a `--root` other than `/`, or with `--snapshot`, `snapshot save` is a usage error.
- The document is written without a session too (`"session": null`), and the command exits 0. It writes nothing outside `DIR`.
- `snapshot save --json` prints `{ "schema_version", "snapshot", "session" }`: the document's path and the session recorded.

The document:

```json
{
  "schema_version": 1,
  "session": "sway",
  "socket": "/run/user/1000/sway-ipc.1000.1234.sock",
  "recorded_at": "2026-11-15T09:30:00Z",
  "probes": {
    "wm.version": { "status": "ok", "error": null, "data": { "variant": "sway", "human_readable": "1.11" } },
    "x11.resources": { "status": "unavailable", "error": null, "data": null }
  }
}
```

- `session` is `i3`, `sway` or `null`; `socket` is the socket that answered, or `null`.
- `recorded_at` is the recording time, RFC 3339 UTC to the second. Documents written before it existed lack the key, and load all the same.
- `probes` holds every probe by name with `status`, `error` (the text when the status is `error`, otherwise `null`) and `data` (`null` unless the status is `ok`):

| Probe | `data` |
|---|---|
| `wm.version`, `wm.outputs`, `wm.workspaces`, `wm.config`, `wm.binding_state` | The IPC reply's JSON, verbatim. |
| `wm.bar_ids` | The bar-id list (an array of strings). |
| `wm.bars` | Bar id to that bar's `GET_BAR_CONFIG` reply. |
| `x11.resources` | The `RESOURCE_MANAGER` property as a string, `null` when unset. |
| `x11.screen` | `{ "width", "height", "width_mm", "height_mm", "randr", "monitors" }`: the screen's size in pixels and millimetres; `randr` the agreed version as `"<major>.<minor>"`, `null` without the extension; `monitors` `[{ "name", "primary", "automatic", "x", "y", "width", "height", "width_mm", "height_mm" }]` in the server's order, `null` without RANDR 1.5. Snapshots written before the probe existed lack it. |
| `trawl.resources` | The string `Query("")` returned. |
| `bus.notifications` | `{ "owner", "queue": [{ "name", "pid", "server" }] }`: the current owner (`null` for none), then each queued owner, current owner first and newest last, with `server` the four strings of `GetServerInformation` or `null`. |
| `bus.portal` | `{ "owner", "activatable", "interfaces", "settings_version", "color_scheme" }`: interfaces sorted; `color_scheme` is `{ "value" }`, `{ "error": { "name", "message" } }` or `{ "timeout": true }`. |
| `systemd.units` | `[{ "unit", "load_state", "active_state", "sub_state", "result", "n_restarts" }]`; a unit the manager has not loaded is shown `inactive`/`dead`. |
| `systemd.environment` | The manager's `Environment` strings, in its order. |
| `journal` | The entries as `journalctl` printed them, parsed, oldest first. |
| `session.environment` | `{ "XDG_SESSION_TYPE", "DESKTOP_SESSION" }`, each a string or `null` when unset. |
| `system.uname` | `{ "sysname", "nodename", "release", "version", "machine" }`: the five files' contents, each without its final newline, as `uname -snrvm` prints them. |

`--snapshot DIR` replays the document for any command. A probe missing from it counts as `unavailable`; files still come from `--root`, so CFG-015, XRES-009 and DISP-003 compare the recorded session with the replay root's files. A missing or unreadable `snapshot.json`, invalid JSON, an unknown `schema_version`, or an unknown session or status word is a usage error (exit 3). Events are never recorded; they are used only to confirm a reload.
## Bar

`bar` prints what each selected session's bar loads, read from files, the way the bar program would read them (see [architecture.md](architecture.md#bars)). It never writes anything and exits 0, or 3 on a usage error.

- `--session` picks the session (`i3`, `sway`, or `both`, the default). Both sessions are shown whether they are installed or not.
- **i3** (X11): the effective `wm.bar.status_command` resource (default `i3xrocks -u ~/.config/regolith3/i3xrocks/conf.d -d /usr/share/i3xrocks/conf.d`). Only the form `i3xrocks -u DIR -d DIR` is modelled, `~/` at the start of a folder standing for the home; any other command shows the session as not modelled.
- **sway** (Wayland): the configuration named by the effective `wm.bar.status_config` resource (default `/etc/regolith/i3status-rust/config.toml`), located and judged as Regolith's i3status-rs 0.40.0 build does; and the status program of the first sway bar whose status command starts `i3status-rs`, found and versioned as [BAR-006](checks/BAR-006.md) describes. Its version comes from the owning package when there is one; only at the root `/` without `--snapshot` is a binary no package owns asked its `--version` (see [Programs the doctor starts](#programs-the-doctor-starts)).
- The text form lists the folders read, each file with its outcome, and each block with its properties; for sway, the configuration, its outcome, one line for the status program and the blocks.

## Keyboard

`keyboard` prints the keyboard layouts and what every key types, worked out from the XKB data under `/usr/share/X11/xkb` in the root (see [architecture.md](architecture.md#keyboards)). It never writes anything.

- Without `--layout` it answers for each selected session (`--session`, default `both`, installed or not), with the layouts that session settles on and where they come from.
- With `--layout L` it answers for that request alone, whatever the sessions say: comma-separated layouts, with `--variant` (variants by position), `--options` (comma-separated) and `--model` as `xkbcli compile-keymap` takes them. The rules are always `evdev`; the model defaults to `pc105`. `--variant`, `--options` and `--model` need `--layout`.
- A layout or variant without a symbols file or section is not an error of the command: that layout shows an error and the others are still compiled.
- Exit status 0; 3 on a usage error (or when the rules file is missing).

## Window manager configuration

`config` prints, for each session, which files its window manager reads, in which order, and what they contain, worked out from the files alone: it starts no program, asks no running session and never writes anything. Any tree works; both sessions are shown whether they are installed or not (`installed` says which). Exit status 0, or 3 for a usage error. The text form lists the files with their packages, what was skipped, the bindings with their origins (and the earlier binding of the same key), the bars and the execs.

- **Root configuration.** i3 starts with `~/.config/regolith3/i3/config` when that path exists, else `/etc/regolith/i3/config`; sway with `~/.config/regolith3/sway/config` when it is a regular file, else `/etc/regolith/sway/config`. `~/.config/i3/config`, `~/.i3/config` and `~/.config/sway/config` never count. A session whose root configuration is not a readable regular file has no configuration: `root` and `model` are `null` and every list is empty.
- **Includes.** On an `include` line, variables are replaced first (by the session's rules below), then a leading `~` or `$HOME` (which needs a home); a relative pattern starts from the directory of the file holding the line. Matches load in byte order; a name starting with `.` matches only a pattern component starting with `.`; a pattern matching nothing or a missing path loads nothing. Each match is taken by its real path inside the root, links resolved within the root: a directory never loads (`directory`), and a file whose real path was read already, the root configuration included, is skipped (`already-read`). An `include` inside a `bar` or `mode` block is refused. The released 3.5 root configurations include `/usr/share/regolith/common/config.d/*`, `/usr/share/regolith/<wm>/config.d/*`, `~/.config/regolith3/common-wm/config.d/*` and `~/.config/regolith3/<wm>/config.d/*`.
- **Two models.** A root configuration holding the line `include $(/usr/bin/regolith-wm-partials <wm>)` (quotes around the argument allowed) has the *replacement* model, any other the *additive* one. In the replacement model that line stands for the partials the helper puts in force; an include of `$XDG_RUNTIME_DIR/regolith3/wm-partials/…`, the helper's output, loads nothing. The helper reads the four folders above in that order (a missing one gives nothing) and ignores names starting with `.`, names starting and ending with `#`, and names ending in `.ucf-dist`, `.ucf-new`, `.ucf-old`, `.dpkg-tmp`, `.dpkg-dist`, `.dpkg-new`, `.dpkg-old`, `.tmp`, `.rej`, `.orig`, `.bak`, `.swo`, `.swp` or `~` (`ignored-name`). A shipped entry loads when it is a readable regular file or a link to one, empty or not. A user entry counts when it is a readable, non-empty regular file or a link chain ending at one; an empty file or a link chain ending at `/dev/null` switches the shipped partials of its name off (`switched-off`); anything else is passed over (`passed-over`). A user partial takes the place of every shipped partial of exactly its name (`replaced`), in the slot of the first; a session folder's entry that counts wins over the `common-wm` entry of the same name (which is then `passed-over`), and its switch-off also turns off a `common-wm` partial no shipped file is named like. User partials named like no shipped one follow the shipped ones, the `common-wm` folder's first, each folder in byte order. Every partial the helper picks has the helper line as `included_from`. i3 reads the partials in force as the one file the helper renders.
- **Lines.** A line whose first non-blank character is `#` is a comment. A line ending in `\` is joined with the next one, the backslash and newline removed; i3 never joins a comment, sway skips the join only when the line's very first character is `#`. A line is reported by its first physical line. `mode "<name>" {…}` owns the bindings inside it, `bar {…}` is a bar, and blocks nest; a bar's mouse bindings are not bindings.
- **Variables.** `set $name value` and `set_from_resource $name key default`; the latter takes the session's value of the key as [Keys](#keys) computes it, or the default (taken as written, quotes included) when the session uses the default. i3 gathers the definitions of a whole file first and then replaces, matching names without case, longest name first and nearest match; a definition reaches the files read after it but not the root configuration's own lines after its include lines, a value keeps its blank runs, and `set $b $a` keeps the text `$a`. sway replaces line by line in reading order, case-sensitive, longest name first; `set $b $a` takes `$a`'s value at that point, blank runs outside quotes become one blank, and a definition reaches everything read later. An unknown `$name` stays as it is in both.
- **Bindings.** `bindsym`, `bindcode` and `bindswitch` lines, in a mode or not. Each is shown canonically: the `mode` (`default` outside modes), the `type`, the flags sorted, the modifiers sorted under the names `Mod1` to `Mod5`, `Shift`, `Control`, `Mode_switch` and `Group1` to `Group4` (`Ctrl` is `Control`; sway's `Alt` and `Super` are `Mod1` and `Mod4`), the key (the keysym's own spelling when it is one, the number of a `bindcode`, `lid:on` and the like for a `bindswitch`) and the command with variables replaced. i3 knows the modifiers `Mod1` to `Mod5`, `Shift`, `Control`, `Ctrl`, `Mode_switch` and `Group1` to `Group4` without case; anything else in front of the key, an unknown flag included, becomes part of the keysym. i3 reads no `bindswitch`. `same_as` names the earlier binding of the same key. For i3: bindings outside modes of the same type (a key starting with `button`, without case, is a mouse binding), keysyms equal without case, the same modifiers and the same `--release`; the earlier binding keeps the key and the pair is a configuration error. For sway: the same mode, type, input device, flags among `--release`, `--border`, `--whole-window`, `--exclude-titlebar`, `--locked` and `--inhibited` (each on both bindings or on neither; any other flag, `--no-repeat` included, is ignored), modifiers and keys (keysyms without case); `--no-warn` does not count, while `--to-code` does: a binding carrying it is a different key from the same binding without it, and two `--to-code` bindings of one key are the same key; the later binding replaces the earlier one, with a warning unless it carries `--no-warn`. sway's `unbindsym`, `unbindcode` and `unbindswitch` remove the binding of that key (by the same rule, in the mode of the line) from the list, so a binding of the key after them is a new one; i3 has no unbind command and the lines change nothing.
- **Bars and execs.** Every `bar {}` block is a bar; one without `id` is `bar-N`, N counting every bar block from 0 in reading order. An explicit `id` another bar already has is shared under i3; sway refuses it (a configuration error) and the later bar keeps its `bar-N`. `status_command` is kept when set. Every `exec` and `exec_always` line is kept with its command; its program is what is left after a leading `--no-startup-id`, a leading `env` with its `NAME=value` words and a leading `systemd-run --user --scope`: the base name of the first word. Two lines start the same program when their programs are equal; for the generic launchers `systemctl`, `dbus-update-activation-environment`, `sh`, `bash`, `env`, `exec`, `nohup`, `setsid` and `systemd-run`, which only start or configure other programs, and the shell tests `[` and `test`, which only guard the command after them, the words after the program word must be equal as well.
- **Attribution.** A file under `/usr/share/regolith` is `shipped`, one in the home `user`, the root configuration `root`, anything else `other`. Its `package` is the installed package whose file list names it (dpkg's `.list` file with diversions and the dpkg path filters applied, or the files rpm's database records); `null` when none does (the file still counts) and for the root configuration.

`config --json` prints one document:

```json
{
  "schema_version": 1,
  "sessions": {
    "i3": {
      "installed": true,
      "root": { "path": "/etc/regolith/i3/config", "user": false },
      "model": "additive",
      "files": [
        { "path": "/etc/regolith/i3/config", "kind": "root", "package": null, "included_from": null, "replaces": [] },
        { "path": "/usr/share/regolith/common/config.d/15_base_launchers", "kind": "shipped", "package": "regolith-wm-base-launchers", "included_from": { "path": "/etc/regolith/i3/config", "line": 151 }, "replaces": [] }
      ],
      "skipped": [],
      "variables": [
        { "name": "mod", "value": "Mod4", "origin": { "path": "/etc/regolith/i3/config", "line": 23 }, "kind": "set_from_resource", "resource": { "key": "wm.mod", "uses_default": true } }
      ],
      "bindings": [
        { "mode": "default", "type": "bindsym", "flags": [], "modifiers": ["Mod4"], "key": "Return", "command": "exec --no-startup-id systemd-run --user --scope /usr/bin/x-terminal-emulator", "origin": { "path": "/usr/share/regolith/common/config.d/15_base_launchers", "line": 8 }, "same_as": null }
      ],
      "bars": [
        { "origin": { "path": "/usr/share/regolith/i3/config.d/70_bar", "line": 36 }, "id": "bar-0", "status_command": "i3xrocks -u ~/.config/regolith3/i3xrocks/conf.d -d /usr/share/i3xrocks/conf.d" }
      ],
      "execs": [
        { "kind": "exec", "command": "--no-startup-id /usr/bin/rofication-daemon", "program": "rofication-daemon", "origin": { "path": "/usr/share/regolith/common/config.d/82_rofication-ilia", "line": 8 } }
      ]
    },
    "sway": { "…": "…" }
  }
}
```

- `sessions` holds the selected sessions, `i3` first.
- `files` lists every file read, in reading order: `path` (the root configuration as named; a partial the helper picks by its folder and name; any other file by its real path), `kind`, `package`, `included_from` (the include line that brought it in) and `replaces` (the shipped files a user partial displaces, replacement model only).
- `skipped` lists, in reading order, what an include touched but did not load: `path`, `reason` (`already-read`, `directory`, and in the replacement model `replaced`, `switched-off`, `ignored-name` and `passed-over`) and `included_from`.
- `variables` has one record per definition, as read: the `name` without `$`, the `value` the session stores, the `origin` (file and first physical line), the `kind` (`set` or `set_from_resource`) and, for `set_from_resource`, the `resource` read with `uses_default`; `null` for `set`.
- `bindings`, `bars` and `execs` are in reading order, as described above.

The configuration checks judge this model with the session's own values: CFG-009 reads each workspace target the way that session's window manager does and compares it with the workspace names the bindings give; CFG-017 compares a user's `set_from_resource` default with the value in effect and with the stock default; CFG-019 compares the user's bindings' `same_as` links with those of the same configuration at the resource defaults.

## Report

```
regolith-doctor [GLOBAL OPTIONS] report [--session i3|sway|both] [--no-redact | --redact] [-o FILE]
```

`report` prints what `regolith-diagnostic` prints, section by section and in its order, then the findings, built from the doctor's own models rather than from running programs. It starts nothing but the journal call (live only) and writes nothing but the `-o` bundle.

- Sessions: `--session` when given; otherwise `XDG_SESSION_TYPE` from the `session.environment` probe, live or recorded (`wayland` reports sway, `x11` i3); otherwise every session whose session file exists; otherwise i3. Sway comes before i3 wherever both appear. The findings are those `check --session` prints for the reported sessions, except that the checks that ask the real programs are listed as skipped (`needs-programs`).
- Without `-o`, the text report goes to standard output, or the JSON report with `--json`. With `-o FILE`, the bundle is written and standard output gets `wrote FILE`, or with `--json` one line `{"schema_version":1,"bundle":"FILE","size":N,"sha256":"..."}`, `FILE` as given.
- The time shown is the current time live, the snapshot's `recorded_at` under `--snapshot`, and unknown otherwise (also for a snapshot without `recorded_at`).

### Sections

| Section | Text | JSON (`sections`) |
|---|---|---|
| header | `--- Regolith Diagnostic - <time>`, the time in RFC 3339 or `unknown` | (`generated_at`) |
| version | Dump of `/etc/regolith/version` | `version` |
| session | `XDG_SESSION_TYPE=`, `DESKTOP_SESSION=`, `Installed sessions:` with ` regolith-x11` and ` regolith-wayland` for each session file, or ` none` | `session` |
| System Info | `--- System Info`, then `uname -snrvm`'s line from `system.uname`, or `--- [kernel identity <status>]` | `system` |
| lsb-release | Dump of `/etc/lsb-release` | `lsb_release` |
| Distribution | `--- Distribution`, `Name:`, `Version:`, `Codename:`, `ID:`, `ID-like:` from the first readable of `/etc/os-release` and `/usr/lib/os-release` (an empty value counts as unset), then a dump of that file | `distribution` |
| Regolith packages | `--- Regolith packages`, `dpkg:` (`rpm:` on an rpm system, see [Commands](#commands)), then `name[:arch] version[ (state)]` for each listed package of the package database matching `*regolith*`, `i3xrocks*`, `i3-next-workspace`, `ilia`, `remontoire`, `trawl*`, `libtrawl*` or `xrescat`, by name then architecture; `[no Regolith packages installed]`; `[no dpkg database]` (`[no rpm database]`) instead of `dpkg:` (`rpm:`); an rpm package's version is `[epoch:]version-release` | `packages` |
| Regolith package sources | `--- Regolith package sources`, then `--- <path>:` and the lines but blank and comment lines of each source file that names Regolith before a `#` or `;`; or `--- [no Regolith package sources found]` | `sources` |
| Xresources | `--- Xresources`, dumps of `~/.Xresources`, `~/.config/regolith3/Xresources` and `~/.cache/regolith3/Xresources-generated` (or `--- [no home]`), then each reported session's loaded resources (`trawl.resources` for sway, `x11.resources` for i3), `--- [no loaded resources]` or `--- [loaded resources <status>]` | `xresources` |
| sway, i3 | For each reported session: `--- sway` or `--- i3`, `installed: <package> <version>` (the package whose file list has `/usr/bin/sway` or `/usr/bin/i3`) or `installed: not installed`, `running: <version>` or `running: not running`, dumps of `/etc/regolith/<wm>/config` and `~/.config/regolith3/<wm>/config` (or `--- [no home]`), and a listing of `/usr/share/regolith/<wm>/config.d` | `wm` |
| i3xrocks config | `--- i3xrocks config` and every path from `/usr/share/i3xrocks` down, links not followed, in byte order; or `--- [/usr/share/i3xrocks does not exist]` | `i3xrocks` |
| dconf | `--- dconf`, then per reported session `[sway]` or `[i3]` and `<schema> <key> <value>` lines, values as `gsettings get` prints them, for `org.gnome.desktop.interface`, `org.gnome.desktop.background`, `org.gnome.gnome-flashback` (i3 only), `org.regolith-linux.ilia`, `org.gnome.desktop.wm.keybindings`, `org.gnome.settings-daemon.plugins.media-keys` and `org.gnome.desktop.wm.preferences`; `--- [schema <name> is not installed]` | `dconf` |
| Findings | `--- Findings`, then what `check` prints | (`findings`) |

A dump of a path is `--- <path>:` and the file, with a final newline added when missing, for a readable regular UTF-8 file of at most 1 MiB without NUL bytes; otherwise `--- [<path> does not exist]`, `--- [<path> cannot be read]`, `--- [<path> is larger than 1 MiB]` or `--- [<path> is not UTF-8 text]`. A listing prints `<mode> <owner> <group> <size> <YYYY-MM-DD HH:MM> <name>[ -> <target>]` per entry not starting with a dot, by name, with names from the root's `passwd` and `group` and the time in UTC; `--- [<path> does not exist]` or `--- [<path> cannot be read]` otherwise. Paths are always the paths inside the root.

`report --json` prints one object; the bundle stores the same object:

```json
{
  "schema_version": 1,
  "generated_at": "2026-12-03T14:22:10Z",
  "source": "live",
  "redacted": true,
  "redactions": { "user": 1, "home": 1, "hostname": 1, "mac": 0, "email": 0, "secret": 0 },
  "sessions": ["sway", "i3"],
  "sections": { "version": { "path": "/etc/regolith/version", "state": "ok", "text": "3.5\n" } },
  "findings": { "schema_version": 1 }
}
```

- `generated_at` is the time shown, or `null`. `source` is `live`, `snapshot`, or `null` without session data. `redactions` counts the distinct values replaced per kind, all zeros with `--no-redact`. `findings` is the `check --json` document.
- A dump is `{ "path", "state", "text" }`, `state` one of `ok`, `missing`, `unreadable`, `not-text`, `too-large`, and `text` the contents when `ok`. `session` is `{ "xdg_session_type", "desktop_session", "installed" }`; `system` is `system.uname`'s data or `null`; `distribution` is `{ "name", "version", "codename", "id", "id_like", "file" }`; `packages` is `{ "dpkg" }`, a list of `{ "name", "arch", "version", "state" }` or `null`, and on an rpm system `{ "dpkg": null, "rpm" }` with `rpm` in the same form; `sources` lists `{ "path", "lines" }`; `xresources` is `{ "files", "loaded" }`, `loaded` keyed by session with `{ "probe", "status", "text" }`; `wm` is keyed by session with `{ "installed", "running", "config", "user_config", "partials" }`, `installed` `{ "package", "version" }` or `null`, `user_config` `null` without a home, `partials` a list of `{ "name", "mode", "owner", "group", "size", "mtime", "target" }` or `null`; `i3xrocks` lists the paths or is `null`; `dconf` is keyed by session, each schema mapping key to printed value, or `null` when not installed.

### Redaction

Unless `--no-redact` is given (`--redact` is the default, and giving both is a usage error), the text, the JSON strings (keys and values) and every bundle member have these replaced, one kind after the other in this order, never touching what an earlier replacement wrote:

1. Secrets, as `<redacted>`: a URL's userinfo (`scheme://userinfo@`); the value of a key naming `token`, `secret`, `password`, `passwd`, `api_key`, `api-key`, `apikey`, `access_key`, `access-key`, `private_key` or `private-key`, followed by `=` or `:`, to the end of the line or string; GitHub (`ghp_`, `gho_`, `ghu_`, `ghs_`, `ghr_`, `github_pat_`), GitLab (`glpat-`), Slack (`xoxa-`, `xoxb-`, `xoxp-`, `xoxr-`, `xoxs-`) and AWS (`AKIA`) tokens; the root's machine id, as `<machine-id>`; a D-Bus address's `guid=`.
2. E-mail addresses, as `<email-N>`. Systemd unit instance names such as `user@1000.service` are not addresses: a match whose last label is a unit type (`service`, `socket`, `target`, `timer`, `path`, `mount`, `automount`, `swap`, `slice`, `scope` or `device`, in any letter case) stays.
3. The home directories of the users below, as `<home-N>`.
4. MAC addresses (`:` or `-` separated, except all zeros and all `ff`), as `<mac-N>`.
5. The host names of `/etc/hostname` and `system.uname`, and their first labels, ignoring case, as `<hostname>` (`localhost` and `localhost.localdomain` stay, and so does a name that is one of the words user names are spared for below, so a machine called `ubuntu` or `sway` changes nothing).
6. User names, as `<user-N>`: the root's `passwd` logins with uids 1000 to 59999, the owner of the inspected home, and the home's last component when no login owns it. Names shorter than three characters, and names that are a word of the distribution's `ID`, `ID_LIKE` or `VERSION_CODENAME` or an installed package's name, stay (their homes are still replaced).

E-mail and MAC numbers follow the sorted distinct values, user and home numbers the logins' uids (a home no login owns comes last), so the same system always gives the same tokens; text, JSON and snapshot share one numbering. Numeric ids, `/run/user/<uid>` paths, package names and versions, output names, monitor strings and IP addresses are left as they are.

### Bundle

`-o FILE` writes a gzip-compressed POSIX ustar archive. `FILE` is a path on the machine the doctor runs on (not inside `--root`); it must not exist and its parent must be a directory, or the command is a usage error and writes nothing. The archive is written to a temporary file next to `FILE` with mode 0600 and renamed into place; nothing is left behind on failure.

- Members, in order, all regular files: `regolith-report/report.txt`, `regolith-report/report.json` and `regolith-report/snapshot.json`.
- Every header has mode 0644, uid and gid 0 without names, modification time 0 and type `0`; the archive ends with two zero blocks and is padded to 10240 bytes. The gzip member has no name, no time, XFL 0 and OS 3. The same `--root`, `--home` and `--snapshot` give the same bytes, apart from the time a live report shows.
- `snapshot.json` is the replayed document under `--snapshot`, the recording taken during the run when live (as `snapshot save` would write it), and otherwise `{ "schema_version": 1, "session": null, "socket": null, "recorded_at": null, "probes": {} }`. Journal entries keep only `_SYSTEMD_USER_UNIT`, `UNIT`, `PRIORITY`, `MESSAGE` and `__REALTIME_TIMESTAMP`. It loads with `--snapshot`; a `--no-redact` bundle replays to the findings the report shows.

`report` exits with 0 whenever the report was printed or the bundle written, whatever the findings, and with 3 for a usage error (an `-o` refusal included), an unreadable or invalid snapshot, or a write error.

## Compare

`compare --from SIDE --to SIDE [--from-snapshot DIR] [--to-snapshot DIR] [--area AREA]... [--session i3|sway|both] [--all]` sets two systems side by side and lists, area by area, what changed for Regolith from the "before" side (`--from`) to the "after" side (`--to`). It reads and never writes: no state directory, no transaction recovery. The global `--home`, `--json` and `--no-color` apply; `--root` and `--snapshot` do not and are usage errors with `compare`.

**Sides.** Each side is a directory:

- A directory that directly holds a regular file `snapshot.json` is a *snapshot side*: probe answers only, read by the rules of `--snapshot` (see [Snapshots](#snapshots)), and no files. A symlink named `snapshot.json` is not a regular file, so its directory is a root side.
- Any other directory is a *root side*, whose files are read as `--root` reads them: links resolve inside it and nothing outside it is read. `--from-snapshot DIR` and `--to-snapshot DIR` attach a recording to a root side, as `--snapshot` does for the other commands; given for a snapshot side they are a usage error. A root side `/` without a recording asks the running session (see [The running session](#the-running-session)); when both sides are `/` it is asked once. Any other root side without a recording has no session data.
- A side that is missing or not a directory, a `snapshot.json` the replay rules refuse, and an unknown `--area` are usage errors; a model the doctor cannot read on a side makes that side unreadable (exit 3 as well). `--user` is not supported by `compare` and exits 4. The same directory on both sides compares equal.

**The home.** `--home DIR` names the home inside both root sides; without it, when a root side is `/`, the home is `$HOME`'s path, for both. The home is used only when it is a directory in every root side; otherwise neither side has one (so a backup without `/home` does not turn every user setting into a removal) and `skipped` holds `{ "area": null, "reason": "no-home" }`. When no home was given or derived there is no such entry.

**Sessions.** The i3 and sway sessions are compared, except a session installed on one side only (by its session file, the rule of [Commands](#commands)): it gives one `system` change and nothing in `keys`, `settings` and `session`. `--session i3` or `--session sway` shows only the changes about that session or about none; a finding's change carries `session` `null` but is about the sessions the finding names on either side, and `summary.findings.persisting` counts with the same filter. `both` is the default.

**Areas.** In this order:

| Area | Compares | Needs | Without `--all` |
|---|---|---|---|
| `system` | `distribution` (os-release `ID` and `VERSION_ID`, `"ubuntu 26.04"`, or `ID` alone without `VERSION_ID`), `codename` (`VERSION_CODENAME`), `regolith` (the series of `/etc/regolith/version`, as APT-004 reads it: `"3.5"`), one `session` per installed session | two roots | everything |
| `packages` | the installed set of dpkg's status file, with apt's `extended_states`; on rpm systems, of rpm's database, with dnf's versionlock and dnf5's install reasons | two roots with the same package system | Regolith packages (PKG-001's version rule; on rpm systems, the packages the Regolith COPR built, by vendor) on either side, every name an installed Regolith package lists in `Depends` or `Pre-Depends` (`Requires`, every name of a rich dependency; any alternative), and installed packages that provide one of those names (or own that path); names match across architectures |
| `sources` | the entries of the live apt source files; on rpm systems, the repositories dnf5 reads | two roots with the same package system, outside the RHEL family | entries on a Regolith archive host (APT-001's host rule); on rpm systems, the Regolith COPR repositories (DNF-001's `baseurl` rule) on either side |
| `keys` | effective resources per session, as `keys` resolves them | two roots | everything |
| `settings` | effective GSettings per session, for every key of every schema with a fixed path, as `settings` resolves them | two roots | rows whose origin is not the schema default on either side, and every key of an `org.regolith` schema |
| `session` | per session: environment, autostart, portals, notification owners, desktops, as `session` works them out | two roots | everything |
| `findings` | the findings of the whole check registry, run as `check` runs it for the side | two roots | everything |
| `live` | the running session as `live` shows it | session data on both sides | everything |

With no `--area` every area is compared; `--area` (repeatable) limits the comparison to the areas named. An area whose needs are not met is not compared: it is left out of `areas`, has no changes, and is listed in `skipped` as `{ "area", "reason" }`, with `needs-root`, `needs-session`, `package-systems-differ` or `needs-fedora`. Which package system a side keeps its packages with follows the rule of [Commands](#commands). `packages` and `sources` compare one package system's records, so when one side keeps its packages with dpkg and the other with rpm both are skipped with `package-systems-differ`. On rpm systems `sources` reads dnf's configuration as the DNF checks do, and like them not in the RHEL family (an os-release `ID` or `ID_LIKE` that `data/platforms.toml` lists there): when a side is in it, `sources` is skipped with `needs-fedora`. A skipped area never counts as an area without changes: the summary line names it, and a run whose areas were all skipped compared nothing and exits 3.

**Changes.** Each change is `{ "area", "kind", "key", "session", "before", "after" }`; `session` is `"i3"` or `"sway"` for a per-session change and `null` otherwise, and `before`/`after` are `null` on the side that has nothing. Line numbers never take part in any identity or value.

- `system`: kinds `added`, `removed`, `changed`; the values are the strings (the session name for `session`), `null` where there is none.
- `packages`: a package is identified by name and architecture, `all` counting as the side's native architecture (the `Architecture:` of the installed `dpkg`), and keyed by its bare name when the architecture is the native one of every side that has the package, or `name:arch` otherwise. Installed means the states PKG-001 counts (`config-files` is not installed). Of two status stanzas for one package the first counts; of two `extended_states` stanzas the last. Kinds: `added` and `removed` (the version, or `null`); `upgraded` and `downgraded` (the two versions, in dpkg's order; versions that compare equal are no change, a version dpkg's order refuses compares byte by byte, and a stanza without `Version` never makes a version change); `state` (the last word of `Status:`); `hold` (the `hold` selection; booleans); `auto` (`Auto-Installed: 1` in `extended_states`, a missing file or stanza meaning manual; booleans). A package can have several of these at once. On rpm systems the records are rpm's database's, read as the session checks read it: `noarch` counts as the native architecture (the `Arch` of the installed `rpm` package) and a foreign architecture is keyed `name.arch`; of several installed versions of one package (an install-only package such as the kernel) the newest counts, and the `gpg-pubkey` entries of imported keys take no part. Versions are `[epoch:]version-release`, in rpm's order (epoch, none counting as 0, then version, then release, each as `rpmvercmp` compares them, `~` and `^` included). There are no dpkg states, so `state` never changes. `hold` is an entry for the name in dnf's `/etc/dnf/versionlock.toml`, whatever its conditions, and `auto` is dnf5's install reason `Dependency` or `Weak Dependency` in `/usr/lib/sysimage/libdnf5/packages.toml`, a missing file or entry meaning installed by the user. Either file that is not valid TOML makes its side unreadable.
- `sources`: an entry is one `(type, URI, suite)` of the expansion apt makes of a one-line entry or of each `Types` × `URIs` × `Suites` of a deb822 stanza; a URI counts as if it ended with `/`. The key is `"<type> <uri> <suite>"`. Only `/etc/apt/sources.list` and the valid `*.list` and `*.sources` names of `sources.list.d` count; the copies upgrades leave are not sources. An entry is `enabled`, or `disabled` when `Enabled:` is false or it is commented out. Its value object holds `components` and `architectures` (sorted sets), `signed_by` (the sorted set of keyrings and fingerprints, empty for none or for an empty field, or an inline key's text with each line's blanks trimmed) and `trusted`, `allow_insecure` and `allow_weak` (`true` or `false` in apt's spellings, `null` when absent). Of several entries with one identity the earliest enabled one in apt's file order counts, or the earliest. Kinds: `added` and `removed` (an object with `state` and the value object's members), `enabled` and `disabled` (booleans), `components` (the two sets) and `options` (objects with only the members among `architectures`, `signed_by`, `trusted`, `allow_insecure` and `allow_weak` that differ). Writing the same entries in the other format, in other files, split or merged, with other comments or with or without the final `/` is no change; a moved suite is one `removed` and one `added`. On rpm systems a repository is identified by its id, the key, and read as the DNF checks read it (see [DNF-001](checks/DNF-001.md)): the first definition of an id in the `reposdir` directories wins, and the override files apply. It is `enabled` or `disabled` by its effective `enabled`. Its value object holds `baseurl` and `gpgkey` (the lists of items, in order, as written: variables are not expanded, since `$basearch` comes from `/proc`, which a copy of a root does not have, and the release shows in `system`) and `gpgcheck` and `sslverify` (booleans; the main value when the repository sets none, and dnf5's defaults, off and on, when nothing does); other keys, `metalink` and `mirrorlist` among them, take no part. When a side has a file dnf refuses to read (DNF-005), dnf loads no repository, and the side has none. Kinds: `added` and `removed` (an object with `state` and the value object's members), `enabled` and `disabled` (booleans) and `options` (objects with only the members that differ). A repository file moved or renamed, with other comments or other key order, is no change.
- `keys`: per key and session, for every key either side lists; a key a side does not list is unset there, with no readers. Kinds: `value` (the two values, `null` for unset); `origin` (same value, but another supplying entry or file; values `{ "entry", "path" }`); `readers` (the sets of `{ "path", "variable", "default" }`); `look` (key `look`: the look's `{ "folder", "source" }`).
- `settings`: per schema, path, key and session, keyed `SCHEMA:PATH:KEY`. Kinds: `added` and `removed` (the value text, for a schema installed or removed); `value` (the two value texts); `origin` (same value, another origin kind, file, desktop or lock; the origins as `settings --json` gives them, without the line).
- `session`, per compared session whose model exists on both sides (installed by its session package, as `session` lists them, not by its session file); kinds in order `added`, `removed`, `started`, `value`, `origin`: `env.<scope>.<VAR>` with scope `session` or `window_manager`, kind `value` (the value, `null` when unset, `true` when unknown) or `origin` (same value, another list of `{ "layer", "path" }`); `autostart.<id>`, kinds `added`, `removed`, `started` (`"started"` or the reason it does not start) and `origin` (same outcome, another winning file; the paths); `portal.<Interface>`, kind `value` (the backend, `null` for none); `notifications.<program>`, kinds `added` and `removed` (the program's name, or `null`); `desktops`, kind `value` (the lists).
- `findings`: a finding is identified by its check and the multiset of its evidence `(path, package, probe, note)`, never its line, message or fix text. Findings with one identity pair in the order of their first evidence lines; unpaired ones are `new` or `resolved` (values `{ "severity", "sessions", "message" }`), and pairs whose severity or sessions differ are `changed` (values `{ "severity", "sessions" }`). The key is the check id; pairs that agree are counted in `summary.findings.persisting`. A check skipped or failed on one side, or on both, takes no part and is listed in `skipped` as `{ "area": "findings", "check", "reason" }`, with the reason `check` gives for skipping it (`needs-session`) or `failed`.
- `live`, kinds in order `added`, `removed`, `changed`, `value`: `wm.session` (kind `value`, the window managers; when they differ there is no `wm.version` change), `wm.version` (kind `value`, the `human_readable` texts), `output.<name>` and `bar.<id>` (kinds `added`, `removed` with the item as `live` shows it, and `changed` with only the differing members among `active`, `primary`, `rect`, `make`, `model`, `serial`, or `mode`, `position`, `tray_outputs`, `status_command`), `resource.<name>` and `environment.<VAR>` (kinds `added`, `removed`, `value`, with the values), and `unit.<name>` (kind `changed`, the differing members among `active_state`, `sub_state`, `result`). Workspaces, the journal, bus owners and whether the configuration matches the disk take no part. Items whose probe did not answer `ok` on at least one side are unknown: no change, and `skipped` holds `{ "area": "live", "probe", "reason": "probe-not-ok" }`.

`compare --json` prints:

```json
{
  "schema_version": 1,
  "from": { "root": "/mnt/backup", "snapshot": null, "home": "/home/user", "session": null },
  "to": { "root": "/", "snapshot": null, "home": "/home/user", "session": "sway" },
  "areas": ["system", "packages", "sources", "keys", "settings", "session", "findings"],
  "skipped": [{ "area": "live", "reason": "needs-session" }],
  "changes": [
    { "area": "sources", "kind": "disabled", "key": "deb-src https://archive.regolith-desktop.com/ubuntu/unstable/ noble", "session": null, "before": true, "after": false }
  ],
  "summary": { "sources": { "disabled": 1 }, "findings": { "persisting": 12 } }
}
```

- `from` and `to`: `root` and `snapshot` are the side's paths as given, made absolute without resolving links (`null` when the side has none); `home` is the home inside the root, `null` when there is none; `session` is the window manager the side's session data comes from, or `null`.
- `areas` lists the areas compared, in area order.
- `skipped` is ordered by area (`null` first, then area order), then by its other members in byte order.
- `changes` is ordered by area, then `key` in byte order, then `session` (`null`, `i3`, `sway`), then the kind's place in the area's kinds as listed above, then the JSON text of `before` and of `after`.
- `summary` counts the changes per area and kind, in those orders; `findings` also has `persisting` whenever the findings area was compared.
- The same inputs give the same bytes, in JSON and in text.

The text form prints one line per side, then each area compared with one line per change (`kind key [session]: before -> after`), the skipped items (`skipped area[ check or probe]: reason`, with what the reason means for an area or the home skipped as a whole, such as `skipped live: needs-session (a side has no session data)`), and one summary line: `N changes`, with the counts per area and kind and the persisting findings, or `nothing compared` when every area asked for was skipped, followed by `; skipped: ` and the areas skipped as a whole, in area order, when there are any.

## Upgrade check

`upgrade-check --to <CODENAME> [--lists <DIR>]` foretells, before an Ubuntu release upgrade, what it would do to Regolith on the system at `--root`. It reads files only: it writes nothing and starts no program (not apt, dpkg, `do-release-upgrade`, python or `lsb_release`). `--json`, `--root`, `--home` and `--no-color` apply: the home is resolved as for `check` (`--home`, else `$HOME` when the root is `/`, else none) and is read only for the kanshi configuration (see [The kanshi configuration](#the-kanshi-configuration)); `--snapshot` is a usage error, and `--user` exits with status 4 (only this command refuses it; the others accept it).

**Inputs.**

- The running release is `ID`, `VERSION_CODENAME` (else `UBUNTU_CODENAME`) and `VERSION_ID` (else `null`) of the root's os-release (`/etc/os-release`, else `/usr/lib/os-release`), as the apt checks read it. Only Ubuntu (`ID=ubuntu`) is supported: another system, a derivative, a missing os-release or one without a codename is a usage error.
- `--to` must be a codename of `data/releases.toml`, and not the running one; otherwise it is a usage error.
- `--lists <DIR>` is a directory on the machine the doctor runs on, not in the root. Every regular file directly in it whose name ends in `_Packages` is read as an uncompressed `Packages` list, in byte order of the names, and all of them make one pool whatever suite or component they belong to; everything else is skipped, compressed lists and symbolic links included. These are the names apt gives its lists, so `apt-get update -o Dir::State::Lists=<DIR>` against the target's sources fills such a directory. Only stanzas with a `Package` field, a valid version and an `Architecture` that is the native one (the installed `dpkg` package's) or `all` count. A `DIR` that is missing, not a directory or without a `_Packages` file is a usage error. Without `--lists` the route and source verdicts are made and no package or kanshi verdict is.

**The route.** `data/releases.toml` holds the four upgrade indexes Ubuntu publishes (`meta-release`, `meta-release-lts`, `meta-release-development`, `meta-release-lts-development`, as of the date in its header), each row with its codename, version and supported flag, and the LTS codenames. The Prompt setting is read as the release upgrader reads it: `/etc/update-manager/release-upgrades`, then every `/etc/update-manager/release-upgrades.d/*.cfg` whose name does not begin with a dot, in byte order of names. Each is an INI file: only exactly `[DEFAULT]` opens the default section, key and value are parted at the first `=` or `:`, an indented key line counts, an inline `#` is part of the value, and lines starting with `#` or `;` are comments. A `Prompt` key (any letter case) of the `[DEFAULT]` section sets it and the last assignment wins (a file that sets it twice or holds a line that does not parse is not supported); `never` and `no` mean never, `lts` means lts, any other value normal (any letter case), and normal when nothing sets it. The Prompt picks the index (`lts` on an LTS release, `normal` otherwise, nothing for never; development mode, the upgrader's `-d`, takes the `-development` variant), and the upgrader offers the first row after the running codename whose supported flag is set, or in development mode the first row after it; a running codename absent from the index gets nothing. From the offers under the root's Prompt and under a normal Prompt, each without and with development mode:

| Kind | Severity | When |
|---|---|---|
| (none) | | `--to` is the plain offer under the root's Prompt. |
| `prompt` | warning | A normal Prompt or development mode reaches `--to`, but neither offer under the root's Prompt is `--to`. |
| `development-only` | warning | A normal Prompt or development mode reaches `--to`, but neither plain offer (root's Prompt, normal Prompt) is `--to`. |
| `release-path` | error | Nothing reaches `--to`; `offered` gives what a normal Prompt offers without and with development mode. |

Route verdicts cite the file and line of the Prompt assignment that prevailed, or nothing when none did.

**The Regolith source.** The enabled `deb` entries the apt checks read as Regolith's (a one-line entry apt rejects as malformed takes no part; Launchpad PPA entries count as retired endpoints, and an entry on the current host without the `/<family>/<channel>` layout gets no source verdict):

| Kind | Severity | When |
|---|---|---|
| `no-suite` | error | For an entry on `archive.regolith-desktop.com` with the `/<family>/<channel>` layout, once per channel and component: `data/archive.toml` has no `--to` in `[suites.ubuntu.<channel>]` (the ubuntu table, whatever the family), or the component is neither `main` nor a series it lists for `--to`. Evidence: the entry's line, or the stanza's `Suites:` line. |
| `source-disabled` | warning | Once per entry of those and on retired Regolith endpoints (see APT-002). `how` is `renamed` for a one-line entry with an option other than `arch` and `trusted`, names compared exactly (`ARCH=`, `arch+=` and `arch-=` are other options; python-apt calls the entry invalid, so the upgrader renames the file to `<name>.disabled` and comments its lines out), else `enabled-no` (the upgrader converts a one-line entry to deb822, then adds `Enabled: no`, keeping the suite). Evidence: the entry's line, or the stanza's first field. |

**The packages.** The subjects are the installed Regolith packages, as PKG-001 tells them. A package's offered version is the newest counted one of its name, by Debian version order (a tie goes to the stanza read first: by byte order of file names, then by position in the file). The verdicts judge one view of the upgraded system, fixed before any of them: every installed package (native or `all`) at its offered version when that is newer and the package is not held (`Status:` starting with `hold`), at its installed version otherwise; any package that is not installed may be installed at its offered version. Installed packages of a foreign architecture are never subjects, are not in the view and satisfy nothing. A `Pre-Depends` or `Depends` group is *satisfiable* when one of its alternatives is met, by name or through `Provides` with PKG-003's relation rules, by a package of the view or by an offered package that is not installed; it is *satisfied now* when an installed package at its installed version meets it. Architecture qualifiers (`:any`, `:native`, `:<arch>`) are ignored; an unversioned `Provides` meets only an unversioned alternative, `name (= version)` a versioned one when that version does; a package provides what its view version declares. Each package is judged once against that view; no verdict changes it.

| Kind | Severity | When |
|---|---|---|
| `held` | warning | The package is held and a newer version is offered. |
| `no-candidate` | warning | No counted stanza has the name; `replaced_by` is the replacement `data/packages.toml` names for it, or `null`. |
| `kept-back` | warning | A newer version is offered, the package is not held, and the new version cannot be installed in the view: `reason` `unavailable` names the first alternative of its first group (`Pre-Depends` before `Depends`) that is not satisfiable; else `conflict` names the first package of the view, by name, that the new version's `Conflicts` or `Breaks` matches or whose own match it (as PKG-005 matches them), with the matching alternative as written as `relation`. |
| `breaks` | error | The package stays at its installed version (nothing newer, held or kept back) and a group of its installed version is satisfied now but not satisfiable; the dependency is the group's first alternative. One per such group; groups with the same first name count once. The real upgrade keeps that dependency back or removes the package; the message also names the installed packages that have a group only this package satisfies now, which a removal takes along. |
| `kanshi-refuses` | error | The target's kanshi refuses a file of the kanshi configuration that the installed kanshi accepts (see [The kanshi configuration](#the-kanshi-configuration)). One per refused file. |
| `obsolete-dependency` | warning | In the version the package ends with (the offered one when it upgrades, else the installed one), a group that has satisfiers in the view, all of them installed packages no list offers; the dependency is the first of them, in alternative order and then by name. A group without any satisfier gives none. One per package and dependency name. |
| `stays` | info | The offered version is not newer than the installed one, so the old release's build remains. |

A package that is not a Regolith package is never a subject, and an upgrade whose new dependencies the view satisfies and the distribution's own kept-back packages give no verdict. A held package with nothing newer offered gets `stays`, not `held`.

**The kanshi configuration.** The sway session's monitor profiles are read the way [DISP-001](checks/DISP-001.md) reads them, once as the installed kanshi does (its version from the status file; unknown means 1.9) and once as the target's kanshi does: the newest counted `kanshi` stanza of the lists, its upstream part (epoch and Debian revision dropped) mapped to a release line by Debian order, older than 1.2.0 counting as unknown (1.9). The `kanshi-refuses` verdicts are made only when `--lists` is given, a home was resolved, the lists hold a counted `kanshi` stanza, DISP-001's run gate is met under the root (the sway session installed, `kanshi` or `regolith-displayd` installed), `~/.config/regolith3/kanshi/config` exists and the installed kanshi refuses none of its files (what DISP-001 reports is not repeated). Then each file the target's kanshi refuses gets one verdict: `package` is `kanshi`, `installed` the installed `kanshi` version as the status file records it (`null` when only regolith-displayd is installed), `candidate` the counted stanza's version as written, the evidence the refused file and the refusal's line with the refusal as the note, and the message `kanshi <candidate's upstream part> refuses <path>: <refusal>`. A configuration that is exactly the line regolith-displayd writes for the home gets none, as in DISP-001; the wildcard warning of DISP-007 is not forecast.

**The document.** `--json` prints:

```json
{
  "schema_version": 1,
  "root": "/abs",
  "from": { "codename": "resolute", "version": "26.04", "lts": true, "prompt": "lts", "regolith": "3.5" },
  "to": { "codename": "stonking", "version": "26.10", "lts": false },
  "upgrader": { "offers": null, "offers_devel": null },
  "lists": { "directory": "DIR", "files": ["<name>_Packages"], "stanzas": 2178 },
  "findings": [
    {
      "kind": "breaks", "severity": "error",
      "package": "regolith-control-center", "installed": "1.50.5-2-1regolith-resolute", "candidate": "1.50.5-2-1regolith-resolute",
      "dependency": { "name": "gnome-control-center-data", "relation": "gnome-control-center-data (<< 1:51)", "installed": "1:50.3-0ubuntu0.2", "offered": "1:51.0-1ubuntu1" },
      "reason": null, "replaced_by": null, "how": null, "offered": null,
      "evidence": [ { "path": "/var/lib/dpkg/status", "line": 12345, "note": "installed 1.50.5-2-1regolith-resolute" } ],
      "message": "…"
    }
  ],
  "summary": { "error": 1, "warning": 0, "info": 0 }
}
```

- `from.version` is `VERSION_ID`, `from.lts` and `to.lts` the table's LTS mark, `from.prompt` the resolved Prompt (`lts`, `normal` or `never`), `from.regolith` the series of `REGOLITH_VERSION` in `/etc/regolith/version` (as APT-004 reads it) or `null`, `to.version` the table's version without point release and `LTS`. `upgrader` holds the offers under the root's Prompt, without and with development mode.
- `lists` is `null` without `--lists`; otherwise the directory as given (a relative path stays relative), the list files' names in the order read, and the number of stanzas counted.
- Every finding has all the members shown. `package`, `installed` and `candidate` (the offered version) are `null` for the route and source kinds; for `kanshi-refuses` they are `kanshi` and its installed and offered versions. `dependency` (`relation` is the alternative as written, the versions are the name's installed and offered ones) is set for `kept-back`, `breaks` and `obsolete-dependency`; `reason` only for `kept-back`, `replaced_by` only for `no-candidate`, `how` only for `source-disabled`, `offered` (`{ "normal", "devel" }`) only for `release-path`; unused members are `null`. A package verdict's evidence is the package's `Package:` line in the status file (note `installed <version>`), then, when the package has an offered version, the list file's name and that stanza's `Package:` line (note `offered <version>`). Route evidence notes `Prompt=<value>`, `no-suite` evidence `<channel> <target> <component>`, `source-disabled` evidence its `how`.
- Findings are ordered by kind (in the order of the tables above: `release-path`, `prompt`, `development-only`, `no-suite`, `source-disabled`, `held`, `no-candidate`, `kept-back`, `breaks`, `kanshi-refuses`, `obsolete-dependency`, `stays`), then by package (`null` first, then byte order), dependency name, the first evidence path and line, and message. The same inputs give byte-identical output.

The text form prints one line per finding (`<severity> <kind> [<package>]: <message>`) in that order, then a summary line.

The exit status is 0 without warnings or errors, 1 with warnings only, 2 with an error, 3 for a usage error or an input that cannot be read, and 4 for `--user`. `--snapshot` (3) is refused before `--user` (4), and both before any input is looked at (the root, os-release, `--to`, the status file, the lists); an unreadable input never prints a partial document.

## Validate

`validate [--session i3|sway|both]` asks the window managers' own configuration checkers (`i3 -C -V` and `sway -C -d`, see [Programs the doctor starts](#programs-the-doctor-starts)) about each selected, installed session's root configuration, as the user with the user's home, and maps every message to the file and line it concerns. Sessions are selected and judged installed as for `check`. Nothing is written but the private directories.

Each session comes out with one status:

- `checked`: the checker ran and its messages were read;
- `not-run`: the session is not installed, or an include line of its configuration (the `config` model's files) has an argument containing `$(` or a backquote, as written or once variables are replaced, which both window managers would run as a command, other than the two lines of regolith-wm-config the doctor expands itself (see [The partials helper line](#the-partials-helper-line) and [The terminal key line](#the-terminal-key-line)); then the reason is `runs-commands` with that include line;
- `unavailable`: `/usr/bin/i3` or `/usr/bin/sway` is not an executable regular file;
- `timeout`: the checker ran longer than 10 seconds;
- `no-config`: the session has no root configuration.

The first that applies wins, in this order: not installed, no root configuration, `unavailable`, `runs-commands`. A checker that is in place but fails, whether it cannot start or exits at once, still leaves its session `checked`.

### The partials helper line

regolith-wm-config's root configurations include the partials through a command, `include $(/usr/bin/regolith-wm-partials i3)` in i3's and `include "$(/usr/bin/regolith-wm-partials sway)"` in sway's. `validate` does not let the checker run it: it expands the line itself, the way `config` does (see [Window manager configuration](#window-manager-configuration)), and the checker never starts the helper or anything else. Only these lines are expanded:

- a line of the root configuration, outside any block, in the replacement model;
- one physical line whose bytes are exactly `include $(/usr/bin/regolith-wm-partials <wm>)` or `include "$(/usr/bin/regolith-wm-partials <wm>)"`, `<wm>` being the session's window manager: no other blank, no carriage return, no other command, path or argument, nothing after it;
- and only when every other include line of the root configuration that does not hold `$(` or a backquote names an absolute place: after variables, its argument starts with `/`, `~/`, `$HOME/`, `${HOME}/`, `$XDG_RUNTIME_DIR/` or `${XDG_RUNTIME_DIR}/`. The checker reads a copy of the root configuration from another directory, where a relative include would find other files.

Any other include line holding `$(` or a backquote, including the same command anywhere else, in another form or with something added, still makes the session `not-run` with `runs-commands`, as does a helper line when the last condition fails.

For an expanded line the doctor writes two files into the private directory, which is the checker's `XDG_RUNTIME_DIR`: `regolith3/wm-partials/<wm>`, the partials in force (the ones `config` lists for the helper line) one after the other, each under a comment naming its source and ended by a newline, byte for byte what the helper writes there; and `config`, the root configuration with each expanded line replaced by `include <private dir>/regolith3/wm-partials/<wm>`, every other byte and so every line number unchanged. The checker is run on the copy. What it says about the copy is about the root configuration; a message about a line of the rendered file belongs to the partial and the line it came from (no file or line for the comment lines). Paths of the copy in a message's text are replaced by the root configuration's, and the private directory in it by `$XDG_RUNTIME_DIR`. As on the real system, sway's own `include $XDG_RUNTIME_DIR/regolith3/wm-partials/sway` line reads the same file.

### The terminal key line

regolith-wm-config's launcher partials, `/usr/share/regolith/i3/config.d/15_base_launchers` and its sway counterpart, bind a second terminal key (Ctrl+Alt+T unless the `wm.binding.terminal_alt` resource names another combination or `none`) through a command: `include $(/usr/bin/regolith-terminal-alt binding i3 '$wm.binding.terminal_alt')` in i3's and `include "$(/usr/bin/regolith-terminal-alt binding sway '$wm.binding.terminal_alt')"` in sway's. On every load the helper decides whether Regolith binds the key and writes the file the line includes. `validate` does not let the checker run it either: when it expands the partials helper line, it also expands this line, and only this line:

- the first include line of a partial in force for the expanded helper line (shipped or the user's), outside any block;
- one physical line whose bytes are exactly the line above for the session's window manager, the i3 one unquoted and the sway one in double quotes: no other blank, no carriage return, no other command, path, argument or quoting, nothing after it;
- whose combination, the variable's value once variables are replaced (with every resource at its default, as the checker reads it), holds no `'`, `"`, `\`, backquote, `$(` or control character, so that it reaches the helper as one quoted word. An unset variable stays as written, which the helper takes as no combination.

Any other include line holding `$(` or a backquote, including the same command anywhere else, in another form, with another argument or with something added, or a second such line, still makes the session `not-run` with `runs-commands`.

For the expanded line the doctor works out what the helper would write and stages it at `regolith3/terminal-alt/<wm>` in the private directory, where the helper writes it under `XDG_RUNTIME_DIR`; in the rendered partials the line becomes `include <private dir>/regolith3/terminal-alt/<wm>`, every other byte unchanged. The file is a comment `# regolith-terminal-alt: bound` or `# regolith-terminal-alt: not bound`, for i3 a comment `# regolith-terminal-alt command: ` with the binding's command, and, when the key is bound, `bindsym <combination> exec --no-startup-id systemd-run --user --scope $wm.program.terminal`, the command Super+Enter runs; i3 gets the modifiers `Alt`, `Super` and `Logo` as `Mod1` and `Mod4`. The key is bound, as the helper decides it from the GSettings the doctor reads for the session (its desktop list, the schema directories and the dconf databases, see [Settings](#settings)):

- never for `none`, an unset variable or anything that is not a combination: binding options (`--name` or `--name=value`) and one combination of `+`-joined words of letters, digits and `_`, optionally ending in `++`;
- never when the media-keys schema `org.gnome.settings-daemon.plugins.media-keys` has a `terminal` key, the desktop's own terminal shortcut, whatever its value;
- otherwise always, unless a custom shortcut the schema's `custom-keybindings` list names has its `binding` on the same keys: modifiers compare by the X modifier they stand for (`<Primary>`, `<Control>`, `Ctrl` and `control` are one), in any order and case, and the key without case; an empty binding counts for nothing. Without that schema, or settings the doctor cannot read, the key is bound.

A follower the helper starts in a running session keeps its own copy of the custom shortcuts; `validate` reads the settings instead, which that copy follows. A message about the staged file belongs to the include line; in a message's text the private directory reads `$XDG_RUNTIME_DIR`.

### Messages

Only these entries of the checkers' output are messages; everything else (i3's `Including config file` and `Skipping` lines and its `Error(s) loading config!`, sway's debug lines and its `Loading config from` lines) is noise. The exit statuses of the checkers decide nothing.

| kind | i3 | sway | severity |
|---|---|---|---|
| `parse-error` | `CONFIG: Expected one of these tokens`, with `(in file P)` and the `Line N:` context | `Error on line N` | error |
| `duplicate` | `Duplicate keybinding in config file` | | error |
| `overwrite` | | `Overwriting binding` | warning |
| `directory` | `including config file P: Is a directory` | `P is a directory not a config file` | warning |
| `unreadable` | `including config file P: Permission denied` | `Unable to open P for reading` | warning |
| `variable` | `Malformed variable assignment`, `Failed to parse resource specification` | (a `parse-error`) | warning |
| `bar-id` | | `Error on line` with `Id 'X' already defined for another bar` | warning |

A message printed again collapses into the first: i3 prints a duplicate binding once for every later file it parses.

sway leaves a file with an error out of its list of files already included, so a later include of the same file reads it again. After an error in the partials, the root configuration's own `include $XDG_RUNTIME_DIR/regolith3/wm-partials/sway` line binds every key of them a second time, and sway prints an `Overwriting binding` for each, from a command to the same command. So when a sway run prints any other message (each is a sway error: a parse error, a bar id collision, a directory or an unreadable file), its overwrites whose old and new commands are the same are dropped. Every other overwrite stays, a user binding that replaces a shipped one with another command included, and without an error every overwrite stays. i3 is not affected.

Whether or not the run printed an error, an overwrite by a binding that carries `--no-warn` is dropped: sway logs the overwrite with or without the flag, but shows no swaynag warning for it. The binding is the one attribution finds (see below); an overwrite matched to no single binding stays.

### Attribution

Every message gets a `path` and a `line`, the file and the first physical line of the construct it concerns, or `null` where the doctor cannot tell; `wm_line` is the number the program printed.

- Parse errors name their file. i3 counts logical lines (a trailing `\` joins a line with the next one, except on a comment; a carriage return before a newline counts one more line); sway numbers a continued line by its last physical line. Either way the doctor names the first physical line.
- Duplicates and overwrites are matched against the configuration as the checkers judged it, with every resource at its default, and with the binding of an expanded terminal key line, when the key is bound, read at that line (its variables at the values they have at the end of the configuration). An i3 duplicate names no file: it is the default-mode binding with `same_as` whose modifiers make the printed state mask, whose key is the printed keysym (case aside) and whose command, expanded with the resource defaults, is the printed command. A sway overwrite is the binding with `same_as` whose key and expanded command are the new ones and whose earlier binding has the old command. The earlier binding is `related`. Without exactly one such binding, `path` and `line` are `null`.
- An i3 variable message names no file either: it belongs to the file of the last `Including config file` line before it (the root configuration before any), and the n-th such message of a file is the n-th `set` or `set_from_resource` line of that file that i3 rejects.
- For `directory` and `unreadable`, `path` is where the include led, `line` is `null`, and the include line is `related`.
- A sway `bar-id` is the `id` line inside the bar block.

A message whose `path` and `line` are the first evidence of a CFG-001, CFG-004, CFG-007 or CFG-014 finding for the same session gets that check's id as `reported_by` (`directory` and `unreadable` compare the path alone). Sway parse errors at the lines covered by CFG-024 get that check's id. A message whose line, or one of its `related` lines, uses a `set_from_resource` variable whose value for the session differs from its default gets `resource_defaults: true`: neither checker reads the user's resources, so it judged the line with the default. Of the line of an i3 parse error, only the part i3 read counts, up to the end of the word at the first `^` of its marker, when the file's line starts with that text (no variable changed it): a variable after it cannot change the error. CFG-011 reports the messages with neither.

### Output

The text form prints one block per session: a line with the session and its status, then one line per message, `path:line: severity: text`, with `text` the program's message without its timestamp or log prefix (the place is left out where it is unknown).

`validate --json` prints:

```json
{
  "schema_version": 1,
  "sessions": {
    "i3": {
      "installed": true,
      "root": "/etc/regolith/i3/config",
      "program": "/usr/bin/i3",
      "status": "checked",
      "reason": null,
      "exit_status": 1,
      "files": ["/etc/regolith/i3/config", "/usr/share/regolith/i3/config.d/10_bindings"],
      "messages": [
        {
          "kind": "duplicate",
          "severity": "error",
          "text": "Duplicate keybinding in config file: state mask 0x40 with keysym Return, command \"exec foot\"",
          "path": "/home/user/.config/regolith3/i3/config.d/90_mine",
          "line": 3,
          "wm_line": null,
          "related": [{ "path": "/usr/share/regolith/i3/config.d/10_bindings", "line": 12 }],
          "reported_by": "CFG-001",
          "resource_defaults": false
        }
      ]
    }
  }
}
```

- `sessions` holds the selected sessions, `i3` first. `root` is `null` without a root configuration; `program` is the checker's path; `reason` is `{ "kind": "runs-commands", "path", "line" }` or `null`; `exit_status` is the checker's, or `null` when it did not run or was killed.
- `files` lists the files the checker read, in order: the root configuration, then the files of i3's `Including config file` lines, or the files of sway's `Loading config from` lines. When the doctor expanded the helper line, the copy is listed as the root configuration and the rendered file as the partials in it; the staged file of an expanded terminal key line is listed as `$XDG_RUNTIME_DIR/regolith3/terminal-alt/<wm>`.
- `messages` are in the program's order, repeats collapsed.

Exit status: 0 when every selected installed session is `checked` and no message is a warning or an error; 1 for warnings only, or when an installed session is `not-run`, `unavailable`, `timeout` or `no-config`; 2 for at least one error message; 3 for a usage error, a root other than `/`, `--snapshot`, or no writable `/tmp`.

## Fixes

`fix` works from a plan: it runs the checks that have file fixes, fix commands or actions (all of them, or the ones given with `--id`) against `--root`. Each finding of those checks either brings the file edits that fix it or, when it has none, is listed as a manual item with its reason; selecting a check without file fixes with `--id` lists all its findings as manual items. The plan has one change per file, with every fix that touches it, ordered by the byte order of the paths. When one fix removes bytes, such as a whole line, that another fix rewrites in part, the removal takes the rewrite with it, so both fixes are made in the same run. Only the bytes a fix is about change: comments, blank lines, layout, other entries and a missing final newline stay as they are. What each fix changes is in the Fix section of its check's page under [checks](checks).

- `fix --dry-run` writes nothing at all and prints the plan as a unified diff on standard output, with `a/<path>` and `b/<path>` headers relative to the root (`/dev/null` for a file that is removed) and the file a symbolic link leads to named, so that `patch -p1` run from the root makes exactly the change `fix` would make. Manual items and notes go to standard error. With `--json` it prints the plan document instead.
- `fix` asks about each guided fix: it shows the change on standard error and reads one line from standard input, in the order the plan lists the fixes; `y` or `yes` in any letter case accepts, anything else or the end of input declines. `--yes` accepts them all. Auto fixes are applied without asking. Everything accepted is then written as one transaction.
- `fix --plan FILE` applies exactly the plan that `fix --dry-run --json` wrote to FILE, or nothing: when a listed file's bytes are not the ones the plan saw, when the fixes made from them would not give the bytes it promised, or when the plan was made for another root, it refuses with `changed`. Guided fixes are still confirmed.
- The doctor changes a file only when it can replace it, with its own rights, by a file with the same owner, group and mode. Otherwise the change is skipped, the other changes still apply, and the output names the command that would work: `sudo regolith-doctor [--root DIR] fix --id <ID>`. A dry run cannot know about rights; it reports only what file metadata shows.
- A file with more than one hard link is not changed (`hardlinked`); a deb822 stanza that also holds another archive's URI is not changed when the fix would rewrite that archive's entries too (`shared-stanza`); a source fix after which two entries would configure one URI and suite with different `Signed-By` values is left to you (`conflicting-signed-by`), since apt would then refuse to read any source (of two such fixes, the first in the report's order is made). When the values agree the fix is made, and `fix` names the entries to merge, which apt would otherwise warn about.
- A fix may create a file (the `create` change). CFG-003 migrates a Regolith 2 i3 partial this way: it creates `~/.config/regolith3/i3/config.d/<name>` holding the old partial's bytes with `i3-wm.` renamed to `wm.` on the lines CFG-007's rename changes, and leaves `~/.config/regolith2/i3/config.d/<name>` in place. The new file gets mode 0644 and the directories missing above it are made with mode 0755; the transaction records which directories it made. The doctor creates no file through a symbolic link: when a directory on the path is a link (for example `~/.config/regolith3` linked into a dotfiles checkout), the file is not created and every fix that writes it is skipped with `through-link`; when something already sits at the path (of any type, a link that leads nowhere included) or a directory above it is not a directory, they are skipped with `occupied`. The other fixes still apply, and `fix` exits with 2. The output says what is in the way and what to do by hand: make the change yourself (`fix --dry-run --id <ID>` shows it), or, for `occupied`, move the thing aside and run `fix` again. Once the file exists, a fix that adds lines to it edits it through the link, as it does any existing file. In the dry-run patch a created file has a `--- /dev/null` and `+++ b/<path>` header pair, so that `patch -p1` makes it.
- A fix may move a file (the `move` change): one regular file is renamed, unchanged, inside the home, and the directories missing above its destination are made with mode 0755. The window manager configuration fixes turn a partial off this way, moving it from `~/.config/regolith3/<common-wm|i3|sway>/config.d` to the `disabled/` folder next to it, which nothing loads. The bar fixes move a user leftover from `~/.config/regolith3/i3xrocks/conf.d` to `~/.config/regolith3/i3xrocks/disabled/`, and the monitor-profile fixes move a refused kanshi profile from `profiles/` to `invalid-profiles/` next to it. A file with a link on its path is not moved (`through-link`); a destination something already sits at when the plan is made leaves the fix to you (`destination-exists`). A file is moved only when, just before, its bytes and mode are still the planned ones, nothing at all sits at the destination (a link that leads nowhere included) and no component of either path has become a link; otherwise the run refuses with `changed`. In the dry-run patch a move is a pure git rename (`diff --git a/<src> b/<dst>`, `similarity index 100%`, `rename from`, `rename to`), which `patch -p1` from the root makes, creating the directories; once a plan holds a move, every other change also opens with a `diff --git` line, so that `patch` does not read an edit after a rename as part of it. A file a fix moves takes no other change: when fixes of several findings touch it, the first move in the report's order wins and the others are left to you (`file-moved`).
- Each transaction keeps backups and a journal in a transaction store. Changes to files outside the home use the root's store, `/var/lib/regolith-doctor/` inside the root; changes to files inside the home (the session, resource and window manager configuration fixes, and the bar and monitor-profile fixes) use the home's store, `<home>/.local/state/regolith-doctor/`, so that a user can fix and undo their own files without root. A run with changes of both kinds writes two transactions, the system's first, each with its own id. A store is created with mode 0700 (missing parents with 0755) only when a transaction is written to it: never by a dry run, nor for a change that is skipped or declined; the rights probe next to the file comes first. A write that fails rolls every file of the transaction back; a transaction interrupted by a crash is rolled back by the next `fix`, `undo` or `history` before it does anything else. `check`, `session`, `keys`, `config` and `explain` never write and never recover. A file whose bytes, owner, group or mode changed while `fix` waited for answers is not replaced (`changed`). Writes and restores follow no link: a file whose directory has become a link since the plan or the transaction was made, or that names a path outside the root, is not touched.
- `undo [TXID]` restores the files of a transaction (the newest `applied` one of either store without an id), in reverse order, with their bytes, owner, group and mode; files the transaction removed come back. A file the transaction created is removed only while its bytes and mode are still the ones it was created with, and then the directories the transaction made, deepest first, while they are empty; a created file that an enabled apt source entry still names in its `Signed-By`, in a source file another applied transaction changed, stays (the archive keyring a later fix relies on). A moved file goes back only while its destination holds exactly the bytes and mode the move left and nothing sits at its old place; then the directories the move made are removed, deepest first, while they are empty. It refuses with `changed`, writing nothing, when a file is no longer as the transaction left it, when the transaction's journal or backups do not verify, or when the transaction does not exist or is not `applied`.
- `history` lists the transactions of both stores, oldest first by id, with their id, state (`applied`, `undone` or `rolled-back`), the checks whose fixes they carry and the files they touched.
- The home store is found through the home of the run (`--home`, or `$HOME` when the root is `/`), so `undo` and `history` see a home's transactions only with that home.
- Writes of `fix` and `undo` land only in the directories of the files they change, in the directories a `create` or a `move` makes, at the destinations of the files they move, and in the store in use, all inside the root.

Running `fix` again after it succeeded changes nothing and starts no transaction.

The GSettings checks with guided fixes (LOOK-001, LOOK-002, LOOK-003, LOOK-009, KBD-001 and SES-007) have no file fixes: the doctor never writes a settings database, because a running session keeps its own copy of the database in memory and would overwrite a change made behind its back. Each of their findings is a manual item that carries a `command` and an `undo_command` instead:

- Each command uses POSIX shell words on one line. LOOK-009 joins two `gsettings` invocations with `&&` when both keys change. A word that holds a character outside `[A-Za-z0-9@%+=:,./_-]` is put in single quotes, with an embedded `'` written `'\''`. Values are written in the text form `gsettings get` prints (`'prefer-dark'`, `@as []`, `['<Super>Return']`), so `gsettings` reads them as the key's type; a key of a relocatable schema is named `SCHEMA:PATH KEY`.
- The command is run by the user in their own session. Once it has run, `check` no longer reports the finding; once `undo_command` has run, the user's database holds what it held before (`gsettings set` with the previous value, or `gsettings reset` when there was none).
- A finding with no such command keeps reason `manual`; a key the user cannot change, because the administrator's database locks it or the profile has no user database first, has reason `locked` and no command.
- `fix --dry-run` prints no patch for these items, so standard output stays empty when the plan has no file changes; the items and their commands go to standard error. `fix` applies nothing for them and exits as for any manual item.
- With a `--root` other than `/`, the commands are for a session of the system at that root, and the text output says so.

KBD-003's guided fix works the same way: its manual item carries the `gsettings set org.gnome.desktop.input-sources sources …` command storing the layouts the conflicting settings asked for, when they all asked for the same, with its `undo_command`; the item names the conflicting lines, which the user deletes. BAR-005's manual item carries `resources` instead: the `wm.bar.*` lines (`name: value`) to add to `~/.config/regolith3/Xresources` in place of a copied bar block.

XRES-009 and NOTIF-002 have command items of the same kind, with an `undo_command` of `null`: XRES-009's carries `regolith-look refresh`, NOTIF-002's `kill` with the process ids of every queued rofication daemon but the newest, in the queue's order. BAR-004's fix, and LOOK-005's for a wallpaper chosen in GNOME (`regolith.wallpaper.file`, with `regolith.wallpaper.options` when needed), are ordinary guided file fixes of the user's Xresources file through the home transaction; `fix` and `undo` write only that file, the directories its creation makes and the home store.

COMP-001's fixes are guided file fixes too: they append picom settings to the configuration a compositor start reads when it is a regular file in the home, or create `~/.config/regolith3/picom/config` with an `@include` of the configuration outside the home and the settings; any other finding is a manual item whose message names the settings and where they go.

**Actions** are what the doctor does in the running session itself. They change no file, start no transaction and never appear in `history`; nothing undoes them, and running one again does no harm.

| Action | Check | Does |
|---|---|---|
| `reload` | CFG-015 | On a connection of its own: subscribe to workspace events, send `RUN_COMMAND` `reload`, and wait up to 10 s for the workspace event whose `change` is `reload`; then ask the window manager for its configuration again. `done` when CFG-015 no longer finds anything; `failed` when it still does (the running configuration still differs from the files), or when the command reply's first entry has `"success": false` (the window manager's error text is the detail); `timeout` without the event. |
| `restart-unit` | COMP-004 | On the session bus: add a match for the systemd manager's `JobRemoved` signal, `ResetFailedUnit`, then `StartUnit(unit, "replace")`, and wait up to 10 s for the job's `JobRemoved`. Its result `done` is `done`; any other result is `failed` with the result as the detail; no signal is `timeout`. |

- `fix` performs the actions without asking, after any file transaction of the same run. An action that fails or times out counts as a finding that remains (exit status 1).
- `fix --dry-run` lists the actions on standard error (one line each: the check, the kind and what it does), so standard output still carries only the patch, and exits 1 when there is any. A change whose kind the patch does not show, a keyring or a saved notification queue replaced whole, gets a line there too: `keyring-replaced <path> (<ID>, …): …` or `notification-queue-replaced <path> (NOTIF-004): …`.
- Without a live session (with `--snapshot`, another root, or no session running) every action becomes a manual item with reason `needs-session`.
- `fix --plan FILE` performs a planned action only while the session it names still answers on the socket it was planned against; otherwise the action becomes a manual item with reason `needs-session`. A plan that has actions but no file changes is applied the same way.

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
| `destination-exists` | Something already sits where a moved file would land (a link that leads nowhere included). |
| `file-moved` | Another fix moves the file away, so this fix has nothing left to change. |
| `package-keyring-differs` | The installed `regolith-archive-keyring` package records another checksum for `/usr/share/keyrings/regolith-archive-keyring.gpg` than the archive keyring the doctor carries, or none, so the package manager would flag the file afterwards. |
| `file-exists` | The file the fix would create is there already (APT-009's `/etc/apt/sources.list.d/regolith.list`). |
| `needs-session` | The fix is an action in a running session and there is no session to act on: the run replays a snapshot, inspects another root, or the session is gone (for `--plan`, it no longer answers on the planned socket). |

## Console

`regolith-doctor [GLOBAL OPTIONS] tui [--session i3|sway|both]` starts a full-screen, keyboard-only front end for the moment the graphical session does not come up: on a virtual console (Ctrl+Alt+F3), over `ssh -t`, inside tmux or screen. It takes the global options as every command does; `--session` is the session filter it starts with (default `both`). It runs the checks in-process, as `check` does, and starts no program of its own: no `stty`, `tput` or pager, no journal reader and no other `regolith-doctor`. With a root other than `/` or with `--snapshot` it starts nothing at all; inspecting the running system, the checks that ask the real programs start what [Programs the doctor starts](#programs-the-doctor-starts) lists, as they do for `check`, with standard input from `/dev/null` and their output read by the doctor, so none of it reaches the terminal.

**Refusals.** It does not start, and exits with 3 after one line on standard error that points at `regolith-doctor check`, writing nothing to standard output, when standard input or standard output is not a terminal, or when `TERM` is unset, empty or `dumb`. Any other `TERM` is accepted (`xterm` and its variants, `screen`, `tmux`, `linux`, `vt100`, …); no terminfo entry is needed. `--json` with `tui` is a usage error (3), `--user` with `tui` exits with 4 (the option is planned), and a root or a `--snapshot` that cannot be read exits with 3 before anything is drawn.

**The terminal.** Keys are read from standard input and frames drawn on standard output, which must be the same terminal; no device is opened and nothing under `/proc` is read. While it runs the terminal is in raw mode, on the alternate screen, with the cursor hidden. On every way out (`q`, Ctrl-C, an error, `SIGINT`, `SIGTERM`, `SIGHUP`, a hang-up) it puts back the line settings exactly as it found them, shows the cursor and leaves the alternate screen. Any other signal it inherits as ignored stays ignored, with no handler installed: with `SIGXFSZ` ignored, a write past the file-size limit fails with an error rather than ending the program, and an apply refuses that file as `write-failed`. When the terminal goes away (an ssh connection drops, the terminal emulator closes) it notices at once and exits. A resize redraws at the new size and keeps everything, the selection included; below 80 columns or 24 lines it shows only `Too small: <W>x<H>; 80x24 required` and comes back once the terminal is big enough. With `NO_COLOR` set to a non-empty value, or `--no-color`, no colour is used, only bold and reverse video; the selected row is always marked with `> `. When the locale (the first of `LC_ALL`, `LC_CTYPE` and `LANG` that is set and not empty) does not say `UTF-8` or `utf8` in any letter case, frames are drawn with `+`, `-` and `|` and every character beyond printable ASCII shows as `?`; in either case a control character in a file name, a message or a patch line shows as `?`, so none reaches the terminal. The arrows work in both encodings (`ESC [ A` and `ESC O A`), and a lone Escape is a key. The screen is drawn only when something changes: a key, a resize, the start or the end of a scan; an idle screen is never redrawn, and there is no clock or spinner.

**Regions.** Line 1 is the header: `Regolith Doctor | <screen> | session: <filter> | grouped by <area|severity> | <E> errors, <W> warnings, <I> info`, the counts being the findings shown (so `<I>` is 0 while the info findings are hidden); while the checks run it reads `Regolith Doctor | Scanning...`. On a terminal narrower than the header, the header loses its tail at the right border, like an overlong row. The last line holds a pending question, else a one-line report of what the last key did (until the next key), else the current screen's keys; the scan it opens with is not a key, so until the first keypress the last line shows the keys. Between them are two framed panes, each titled on its top edge. In the left pane the selected row starts with `> `, every other row with two blanks; rows longer than the pane are cut at the frame. The right pane's text begins right after its left border, and prose there wraps at the frame; a patch line is cut, never wrapped, and its tabs reach the next column that is a multiple of eight.

**Keys.**

| Key | Does |
|---|---|
| `1`, `2`, `3` | The Findings, Fixes and History screens. |
| `Up`/`Down`, `k`/`j` | Move the selection by one row. |
| `Home`/`End` | The first or last row. |
| `PgUp`/`PgDn` | Page the right-hand pane. |
| `r` | Run the checks again with the same options. |
| `s` | The session filter: both, i3, sway, and back to both. |
| `?` | The key table, over the panes, until the next key (which does nothing else). |
| `Esc` | Close the key table or cancel a question; it never quits. |
| `q` | Quit (status 0). |
| `g` | Findings: group by area or by severity. |
| `i` | Findings: hide the info findings, or show them again. |
| `Enter`, `Space` | Findings: fold or unfold the selected group. |
| `Space` | Fixes: choose the selected guided fix, or take the choice back. |
| `a` | Fixes: ask `Apply the chosen fixes? [y/N]`. |
| `u` | History: ask `Undo <txid>? [y/N]` for the selected transaction. |

A question takes `y` or `Y` as yes; any other key, `q` and Escape included, declines and changes nothing. Keys pressed while the checks run are dropped, except `q` and Ctrl-C. Ctrl-C always ends the program with 130, with the key table open or a question pending too.

**Findings** (`Findings` and `Detail`). With `--snapshot` or a root other than `/`, the findings are exactly those of `check --json` for the same root, home, snapshot and session filter, in the report's order; at `/` without `--snapshot` the running session is asked as `fix` asks it, without the journal. Switching the session filter shows what `check --session <s> --json` reports, its choice of checks included, worked out from the last run without running the checks again. Grouped by area there is a group per area code with a shown finding, in alphabetical order, the errors first, then the warnings, then the info findings; grouped by severity the groups are `Errors`, `Warnings` and `Info`, each ordered by area code. A group row reads `- <name> (<n>)`, or `+ <name> (<n>)` when folded; a finding row `<ID> <severity>: <message>`. After the findings come `Skipped` (the checks the report skipped, as `<ID> <reason>`: `needs-session`, `needs-programs`, `needs-dpkg`, `needs-rpm` or `runs-commands`) and `Could not run` (as `<ID> failed to run: <message>`), which the header does not count. At the start every group is unfolded and the first row is selected. For a finding the right pane shows the check's id and title, the severity and sessions, the message, one row per evidence (`path:line`, the package, the probe and the note, those present joined by `, `), one row per fix proposal (`<class>: <summary>`), then the check's page. After a rescan, a grouping or filter change, or a fold, the selection stays on the same finding (same id, message and first evidence) or group when it is still listed, and goes to the first row otherwise.

**Fixes** (`Plan` and `Patch`). The plan is the one `fix --dry-run --json` makes for the same options and every check. The `Plan` pane lists each change as `<action> <path> (<ID>, …)` (`move <source> to <destination> (<ID>, …)` for a move), each with an indented row per fix it carries (`[ ] <ID> <summary>` for a guided fix not chosen, `[x]` for a chosen one, `[auto]` for an automatic one), then the manual items in the plan's order as `<ID> <reason>: <message>`, followed by `$ <command>` and `undo: $ <undo command>` rows when the item has them; actions in a running session are manual items with the reason `needs-session` here, as they are in a plan made from a snapshot or for another root, since the console does not perform them. For a change the `Patch` pane shows that file's section of the patch `fix --dry-run` prints, byte for byte; for a fix, the patch `fix` shows when it asks about it (for an automatic fix, which `fix` never asks about, the patch of that fix alone). Guided fixes start unchosen, automatic fixes always apply, and a change whose fixes are all guided and unchosen is left out. Applying (`a`, then `y`) writes exactly what `fix` writes when it is answered `y` for the chosen guided fixes and `n` for the others: the same files, bytes and modes, the same transactions in the same stores, the same skips with the same reasons. The right pane, now titled `Result` until a keypress selects a different row (a screen switch, a rescan and the rebuild after the apply keep it), then lists the transactions, every fix that was skipped with its reason, the declined guided fixes included (and for `needs-root` the `sudo regolith-doctor [--root DIR] fix --id <ID>` command, for a file that could not be created, `through-link` or `occupied`, what to do by hand, as `fix` prints them), and the changes written; a refusal (`changed`, `rollback-failed`, `state-not-writable`, `write-failed`) is shown with its reason and writes nothing more than `fix` would, a write that fails midway being rolled back first. The checks then run again. `--plan FILE` and the actions are left to the command line; browsing, rescanning, switching the session filter or the screen, and declining a question write nothing.

**History** (`Transactions` and `Files`). The transactions of both stores, oldest first, as `history` lists them (the home's store found through the home of the run), one row each as `<txid> <state> <ids>`; the right pane lists the selected transaction's files in the order it touched them, a path longer than the pane cut at the frame. Undoing (`u`, then `y`) has exactly the effect of `undo <txid>`: the same files restored, or the same refusal with the same reason, shown in the right pane, now titled `Result` until a keypress selects a different row (a screen switch, a rescan and the rebuild after the undo keep it). `Fixes` and `History` each keep a `Result` of their own: an apply's shows only on `Fixes`, an undo's only on `History`, and leaving a screen and coming back to it keeps that screen's `Result`. The transactions and the findings are then read again. Unlike `history`, listing them never rolls back an interrupted transaction; an apply or an undo does that first, as `fix` and `undo` do.

**Exit status.** `q` exits with 0, whatever was found; Ctrl-C typed as a key and `SIGINT` with 130, `SIGHUP` and a terminal that hangs up with 129, `SIGTERM` with 143; a refusal, a usage error or an unreadable root or snapshot with 3; `--user` with 4.

## Exit status

| Status | Meaning |
|---|---|
| 0 | No finding at warning level or above. |
| 1 | At least one warning, no errors. |
| 2 | At least one error. |
| 3 | Usage error, internal error, or a check that failed to run. |
| 4 | The command or option is not implemented yet. |

`settings` exits with 0, or with 3 for a usage error (unknown schema or key, missing or malformed path). `bar` and `keyboard` exit with 0, or with 3 for a usage error; a layout or variant `keyboard` cannot find is not one.

`compare` exits with 0 when it finds no change, with 1 when it finds at least one, and with 3 for a usage error, a side that cannot be read, or a run whose areas were all skipped, since nothing was compared; otherwise skipped areas and persisting findings do not count. `compare --user` exits with 4.

`upgrade-check` exits with 0, 1 or 2 by the most severe verdict, as `check` does, with 3 for a usage error or an input that cannot be read, and with 4 for `--user` (see [Upgrade check](#upgrade-check)).

`live` exits with 0, or with 3 for a usage error. `snapshot save` exits with 0, with no session as well, or with 3 when `DIR` is refused, with a root other than `/`, or with `--snapshot`. Any command given an unreadable or invalid snapshot exits with 3. Skipped live checks, and checks skipped with `needs-programs` or `runs-commands`, do not change the status of `check`. A check that needs the real programs fails to run (status 3) when `/tmp` has no room for its private directory. `validate` has statuses of its own (see [Validate](#validate)). `report` exits with 0, or with 3 for a usage error or a write error (see [Report](#report)). The planned `--user` option is accepted without effect.

The fix commands use these statuses:

| Command | 0 | 1 | 2 | 3 | 4 |
|---|---|---|---|---|---|
| `fix` | No selected finding remains: everything was applied, or nothing was found. | At least one selected finding stays: manual, declined or skipped for rights, or an action that failed or timed out. | A fix was skipped because the file it creates could not be made (`through-link` or `occupied`); the other fixes were applied. | A refusal, or a failure that was rolled back. | `--id` names a catalogued check that is not implemented yet. |
| `fix --dry-run` | The plan has no changes, no actions and no manual items. | There is something to show. | | An error. | As for `fix`. |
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
      "message": "Arch Linux is not Ubuntu, Debian or Fedora and not derived from them",
      "evidence": [{ "path": "/etc/os-release", "note": "ID=arch" }],
      "fixes": [{ "class": "report-only", "summary": "Regolith publishes packages for Ubuntu, Debian and Fedora; use one of those or a derivative of them." }]
    }
  ]
}
```

- `checks` lists the checks that ran, sorted.
- `findings` are sorted by id, then most severe first, then by the first evidence path and line, then by message. The findings of DISP-006 and BAR-004 keep the order their pages give instead, after the findings of lower ids and before those of higher ones.
- Evidence fields that are unknown are left out. Paths are as seen inside the root.
- Evidence about a file of a session's settings layers (`Xresources`, `Xresources.d`, `looks`, `<wm>/config`, `<wm>/env`, `flags`) carries `"layer"`: `"user"` or `"administrator <dir>"`, `<dir>` the administrator layer's directory inside the root, such as `/etc/xdg/xdg-regolith-x11/regolith3`. The text output ends that evidence's `at` line with ` (layer: user)` or ` (layer: administrator <dir>)`.
- `failures` (a list of `{ "id", "message" }`) appears only when a check failed to run.
- `skipped` lists the checks that were not run, as `{ "id", "reason" }` sorted by id: the live checks for want of session data, with reason `needs-session`, the checks that ask the real programs where those do not run, with reason `needs-programs`, the checks of the other package system, with `needs-dpkg` or `needs-rpm`, and CFG-011 when the window manager's checker was not started for a session it covers, with `runs-commands`; it is empty otherwise. A skipped check is still listed in `checks`.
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
- Each change has the file's `path` inside the root (links resolved; for `create`, the path as the fix names it), its `action` (`edit`, `remove`, `create` or `move`), the checks whose fixes it carries (`ids`), the SHA-256 of its current bytes (`before_sha256`, `null` for `create`) and of its new bytes (`after_sha256`, `null` for `remove`). A `create` change also lists in `dirs` the directories it will make, outermost first, when there are any. A change that replaces the archive keyring's bytes whole (APT-002, APT-003 and APT-009) has `kind` `keyring-replaced`, and one that rewrites Rofication's saved notification queue (NOTIF-004) has `kind` `notification-queue-replaced`. A `move` change has equal `before_sha256` and `after_sha256`, and also `kind` (`move` again), `source` (the file, as `path`), `destination` (where it lands, links resolved), `directories` (those it will make, outermost first) and `mode` (the file's permission bits in octal, such as `"0644"`).
- Each manual item has the finding's check, path, line, reason and message, and `command` and `undo_command`: the commands of a finding fixed by running one (see [Fixes](#fixes)), `null` for every other item. An item fixed by adding resources (BAR-005) also has `resources`, its lines.
- `actions` lists the actions to perform, one per check, kind and target: `{ "id", "session", "kind", "target", "message", "socket" }`, where `kind` is `reload` or `restart-unit`, `target` is the IPC socket path of a reload and the unit name of a restart, and `socket` is the IPC socket of the session the action was planned in (used by `fix --plan` to tell whether that session still answers).

`fix --json` prints `{ "schema_version", "root", "transaction", "transactions", "applied", "skipped", "manual", "actions" }`: the transaction id (`null` when nothing was written; the system's when a run wrote two), every transaction id written, in order, the changes written (as in the plan), the fixes not applied (`{ "id", "path", "reason", "command", "detail", "message" }`, `command` only for rights, `detail` only for a file that was not created: what is in the way and what to do by hand), the manual items, and the actions performed: the plan's entries with `outcome` (`done`, `failed` or `timeout`) and `detail` (the window manager's error text, the job result, or what still differs; `null` when done). A refusal or a rolled-back failure prints `{ "error": { "reason", "paths", "message" } }`, with `transaction` for a rolled-back one.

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

`bar --json` prints one document, with a member for each selected session:

```json
{
  "schema_version": 1,
  "i3": {
    "command": "i3xrocks -u ~/.config/regolith3/i3xrocks/conf.d -d /usr/share/i3xrocks/conf.d",
    "user_dir": "/home/user/.config/regolith3/i3xrocks/conf.d",
    "package_dir": "/usr/share/i3xrocks/conf.d",
    "read": ["/usr/share/i3xrocks/conf.d"],
    "files": [{ "path": "/usr/share/i3xrocks/conf.d/01_setup", "outcome": "loaded", "error": null }],
    "blocks": [{ "name": "time", "path": "/usr/share/i3xrocks/conf.d/80_time", "line": 3, "properties": { "command": "…", "interval": "1" } }],
    "dropped": [],
    "fatal": false
  },
  "sway": {
    "config": "/etc/regolith/i3status-rust/config.toml",
    "outcome": "loaded",
    "error": null,
    "blocks": [{ "block": "time", "index": 0, "line": 12, "settings": { "block": "time", "interval": 5 } }],
    "program": { "command": "i3status-rs", "path": "/usr/bin/i3status-rs", "package": "i3status-rs", "version": "0.40.0", "version_source": "package", "doctor": true }
  }
}
```

- `i3` is `null` when the status command is not the modelled i3xrocks form. `read` lists the folders read, in order; `files` every entry of both folders, the user folder's first, each in byte order, with `outcome` one of `loaded`, `not-read` (a user file after one that broke, or any file of a folder that is not read) and `failed`, and then `error` `{ "line", "reason" }` (`line` is `null` for a file that cannot be read at all; `reason` one of `syntax`, `trailing-characters`, `missing-equals`, `line-too-long`, `not-a-file` and `unreadable`). `blocks` are the blocks the bar shows, in its order, each with its last properties; `dropped` the last lines lost for want of a newline; `fatal` says the bar shows i3xrocks' single error entry.
- `sway.config` is the file i3status-rs reads (the name as given when it cannot be found); `outcome` is `loaded`, `refused` (the bar shows one error line; `error` is `{ "path", "line", "message" }`, with the theme or icon file at fault as `path` when it is one of them) or `missing`. Each block has its `block` name, its position, the line of its `[[block]]` header and its settings as JSON (dates as strings).
- `sway.program` is the status program of the first sway bar whose status command's first word is named `i3status-rs`, `null` when no bar's is: `command` is that word as configured; `path` the executable it resolves to, a path inside the root (`null` when none); `package` the installed package owning the binary's real path (`null` for none); `version` the release `"X.Y.Z"` and `version_source` where it comes from, `"package"` or `"program"` (both `null` when unknown; never `"program"` under another root or with `--snapshot`); `doctor` whether the release has `--doctor` (0.40.0 or newer; `null` when the version is unknown).

`keyboard --json` prints one document:

```json
{
  "schema_version": 1,
  "sessions": {
    "i3": {
      "origin": { "kind": "localed", "path": "/etc/default/keyboard", "line": 6 },
      "rmlvo": { "rules": "evdev", "model": "pc105", "layout": "fr", "variant": "", "options": "" },
      "kccgst": { "keycodes": "evdev+aliases(azerty)", "types": "complete", "compat": "complete", "symbols": "pc+fr+inet(evdev)", "geometry": "pc(pc105)" },
      "layouts": [{ "layout": "fr", "variant": "", "keys": { "10": [38, 49] } }]
    }
  }
}
```

- `sessions` has a member per selected session, or the single member `explicit` for a `--layout` request, whose `origin` is `null`.
- `origin.kind` is `gnome` (the GNOME input sources, with the database, override file or schema file their value comes from), `localed` (on dpkg systems `/etc/default/keyboard`, `line` that of `XKBLAYOUT`; on rpm systems such as Fedora the file localed keeps the layout in, `/etc/vconsole.conf` when it assigns any `XKB*` key, else `/etc/X11/xorg.conf.d/00-keyboard.conf`, `line` that of `XKBLAYOUT=` or `Option "XkbLayout"`; only that file is read, so a model it lacks shows as the default `pc105`), `xkbmap` (i3 on the Xinit start-up family: `/etc/X11/Xkbmap` or `~/.Xkbmap`, the file whose layout word set the layout last as the login's `setxkbmap` runs layer them over localed's settings, `line` that of the layout word; the text form is `xkbmap (<path>:<line>)`), `sway-type` (a `type:keyboard` input block), `sway-all` (an `input *` block), `environment` (`XKB_DEFAULT_*`) or `default` (`us`, with `path` and `line` `null`).
- `rmlvo` has the defaults filled in; `kccgst` is what the rules turned it into.
- Each layout has `keys`: every keycode from 8 up the layout gives a symbol, in numeric order (keycodes above 255, which xkeyboard-config names for newer keys such as KEY_SHUFFLE, exist for the sway session only: an X server stops at 255), to the keysyms of its levels 1 and 2, an empty level 2 left out (`0` for an empty level 1); a layout that cannot be compiled (no symbols file or section, or an empty name inside the list, as the first of `,us`) has `keys` `null` and an `error`, and the other layouts are still compiled.

On the Xinit (Fedora) start-up family the i3 member follows the login's keymap files. Say `/etc/X11/Xkbmap` holds `fr` on its first line and `-option ctrl:nocaps` on its second, and `~/.Xkbmap` holds `-layout de -variant nodeadkeys`: the login applies the system file and then the user's, so `keyboard --session i3` starts with

```
i3: from xkbmap (<home>/.Xkbmap:1)
  rules evdev, model pc105, layout de, variant nodeadkeys, options ctrl:nocaps
```

and the JSON origin is `{ "kind": "xkbmap", "path": "<home>/.Xkbmap", "line": 1 }`. The user's file gave the layout and variant, so the origin moved to it; it gave no options, so the system file's `ctrl:nocaps` stayed. The same files on the Xsession (Debian) family leave the i3 member at localed's file or `us`.

Other keys may be added to these documents.

## The window

```
regolith-doctor-gtk [--root DIR] [--home DIR] [--snapshot DIR] [--session i3|sway|both]
regolith-doctor-gtk --help | --version
```

`regolith-doctor-gtk` is a GTK 4 window over the same core as `regolith-doctor`: every finding, plan, transaction and explanation it shows comes from the core, in process, and it holds no check logic of its own. `regolith-doctor` itself does not link against GTK, so it keeps working when the graphical stack is what is broken. The window follows the desktop's GTK theme and runs in X11 and Wayland sessions alike. Each start opens its own window; a second instance does not join the first.

`--root`, `--home` and `--snapshot` mean what they mean for the command line, and everything the window shows is computed for them. `--session` picks the session filter the window starts with (default `both`). `--user NAME` is accepted and exits with status 4: looking up another user is not implemented in the window yet. `--help` prints the usage text, and `--version` prints `regolith-doctor-gtk` and the version, the same version `regolith-doctor --version` prints; both exit 0 without opening a window.

| Status | When |
|---|---|
| 0 | The window was open and is now closed. |
| 3 | A usage error; a root that is not a directory; an unreadable or invalid `--snapshot`; or no display could be opened. A message on standard error says which, and no window opens. |
| 4 | `--user` was given. |

The window starts only what `check` and `fix` start, under the same conditions. With a root other than `/` or with `--snapshot` it starts nothing at all, and the checks that ask the real programs are listed under `Skipped` with `needs-programs`; inspecting the running system it may make the journal call, and those checks start the programs listed in [Programs the doctor starts](#programs-the-doctor-starts).

**Findings.** The `Findings` page lists the findings `check` reports for every check and both sessions, filtered by the session toggles (`Both sessions`, `i3`, `sway`) with the rules of `check --session`, grouped by area (in area-code order, errors first) or by severity (`Errors`, `Warnings`, `Info`, each in area-code order), with a count on every group, and with the report's `skipped` and `failures` lists as the groups `Skipped` (each check with the reason it was skipped, such as `needs-session`) and `Could not run`. A switch hides info findings, and the header counts what is shown (`2 errors, 1 warning, 0 info`, or `No findings`). Selecting a finding shows its check and title, severity, sessions, message, evidence (path and line, or probe; package; note), fix proposals and the check's explanation, the text `explain` prints. `Rescan` runs the checks again off the main loop, keeping the selected finding when the new report has a finding with the same id, message and first evidence; switching the session filter, the grouping or the info switch only filters the last report again.

**Repairs.** The `Fixes` page shows the plan `fix --dry-run` makes for every check: the changes in plan order (a move with its destination), each with its part of the dry-run patch; one toggle per guided fix, in the order `fix` asks for confirmation, none pressed; and the manual items with their commands or the resource lines to add, including the actions that have no session to run in. `Apply` applies the plan the page shows rather than planning again, so its before-hashes guard every file and a file that changed since the preview refuses the run with `changed`, as `fix --plan` does; it does what `fix` does when the pressed guided fixes are accepted and the others declined, and `Result` lists the transactions written, the fixes skipped with their reasons, a `sudo regolith-doctor [--root DIR] fix --id <ID>` line for each fix skipped for want of rights, a refusal with its reason, or `nothing to apply`. The `History` page lists the transactions `history` lists, with the state words `applied`, `undone`, `rolled-back`, `applying` and `undoing`, but it does not recover an interrupted transaction first, so one shows as `applying` or `undoing` until `Apply` or `Undo` recovers it; `Undo` undoes the selected transaction, or the newest applied one when none is selected, as `undo` does. After `Apply` or `Undo` the window rescans; while a scan, an apply or an undo runs, `Rescan`, `Apply` and `Undo` cannot be pressed. Actions in the running session are not performed from the window.

**Writes.** Browsing, rescanning and switching filters write nothing; the window reads the transaction stores without recovering them. `Apply` and `Undo` make exactly the writes `fix` and `undo` make, recovery of an interrupted transaction first: the changed files, the directories a `create` change makes, and the transaction stores (`/var/lib/regolith-doctor` under the root and `~/.local/state/regolith-doctor` in the home).
