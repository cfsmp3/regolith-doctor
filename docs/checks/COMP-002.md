# COMP-002: A second compositor starts from the distribution's autostart

| | |
|---|---|
| Area | COMP |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | auto |
| Status | implemented |

## What it detects

A second compositor starts from autostart: the distribution's `picom.desktop` (or another compositor's entry) runs next to the compositor Regolith starts on X11, and has no place at all in the sway session.

## How it is detected

The doctor skips builtin sessions from Regolith 3.0 and 3.1 with reason `needs-3.2-session`.

The doctor works from its model of each Regolith session that is installed (see the session model in [architecture](../architecture.md) and the `session` command in [cli](../cli.md)); with no Regolith session package installed it reports nothing. One finding per cause names every session it affects. Autostart is evaluated as gnome-session does it (see the `session` command). A started entry whose program is `picom`, `compiz`, `compton` or `xcompmgr` is one warning: in the i3 session while a Regolith compositor package (`regolith-compositor-*` other than `regolith-compositor-none`) is installed, and in the sway session always. The evidence is the winning autostart file.

## Fix

The doctor creates `~/.config/autostart/<same id>` holding exactly:

```
[Desktop Entry]
Type=Application
Name=<the entry's Name>
Exec=<the entry's Exec>
Hidden=true
```

which hides the entry for the user. When you already have an autostart file of that id (for example one that does not count because its `TryExec` is missing or it has a phase key), the fix is left to you. When anything else sits at that path (a link that leads nowhere, say), or a folder on the way is a link (a `~/.config/autostart` linked into a dotfiles checkout), the doctor does not create the file: `fix` skips this fix (`occupied` or `through-link`), says what is in the way, applies the other fixes and exits with 2. Create the file yourself (`regolith-doctor fix --dry-run --id COMP-002` shows it), or move what is in the way aside and run `fix` again. Auto: applied without asking, with undo.

## Sources

- https://github.com/regolith-linux/regolith-session/issues/39
- https://github.com/regolith-linux/regolith-desktop/issues/1024
- https://github.com/orgs/regolith-linux/discussions/877
