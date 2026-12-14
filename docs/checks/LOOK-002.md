# LOOK-002: Look not applied to GTK settings

| | |
|---|---|
| Area | LOOK |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | guided |
| Status | implemented |

## What it detects

GTK theme, icon theme, font or colour-scheme settings that differ from what the session's look writes, while nothing is going to write them again soon. A session applies the look at login only while `~/.config/regolith3/flags` does not exist; once it does, only `regolith-look refresh` and `regolith-look set` apply it. Typical causes: a fresh install whose first login did not apply the look, a settings folder restored from a backup over the applied look, or a theme changed in Tweaks or by High Contrast, which the next refresh quietly undoes.

## How it is detected

From files, for each installed session with a home, on the prediction of what the session's look loader writes (see [the loader prediction](../architecture.md#gsettings)):

- Nothing is reported unless `~/.config/regolith3/flags` exists. Links are followed, so a link that leads nowhere counts as missing: the next login applies the look, and there is nothing to say.
- For each of the six `org.gnome.desktop.interface` keys the loader writes (`gtk-theme`, `icon-theme`, `font-name`, `document-font-name`, `monospace-font-name`, `color-scheme`), the expected value is compared with the effective value in that session (see [the settings model](../architecture.md#gsettings)). A key with no expected value, or whose effective value already is the expected one, is not reported.
- `color-scheme` is left to LOOK-003 in a session where LOOK-003 reports.
- **Severity:** a warning when the effective value does not come from the user's database (the look never reached GNOME's settings); info when it does (someone chose that value, and the next `regolith-look refresh` or `set` will replace it).
- The message names the key, the effective value and the look's value, both as `gsettings get` prints them, and says that no login changes this; the next `regolith-look refresh` or `regolith-look set` does.
- The evidence is where the effective value comes from (the user's database, or the override or schema file and line), noted `schema key = value`, then the resource line behind the expected value, noted `name: value`.
- One finding per key and situation: sessions are merged when message, evidence and repair are the same.

## Fix

`gsettings set org.gnome.desktop.interface KEY VALUE`, run in the session, with the look's value written as `gsettings get` prints it (and quoted as described in [cli.md](../cli.md#fixes)); the undo command restores the user's current value, or resets the key. There is no command (reason `manual`) when both installed sessions expect a value for the key and their looks disagree (the message names the other session's value: one settings database cannot suit both), or when the expected GTK or icon theme is not installed by LOOK-001's lookup. A locked key has reason `locked`. Guided.

## Sources

- https://github.com/orgs/regolith-linux/discussions/1158
- https://github.com/regolith-linux/regolith-desktop/issues/1119
- https://github.com/regolith-linux/regolith-look-extra/issues/19
- https://github.com/regolith-linux/regolith-desktop/issues/649
