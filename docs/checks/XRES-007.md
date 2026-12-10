# XRES-007: Workspace names that break workspace keys

| | |
|---|---|
| Area | XRES |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | guided |
| Status | implemented |

## What it detects

`wm.workspace.NN.name` values that do not start with the workspace's number, so the keys that switch to workspace NN by number miss it, and names with characters that end the window manager commands they are used in.

## How it is detected

The check runs when `regolith-session-common` is installed, with or without a home. For each session it looks up every `wm.workspace.NN.name` key that the key catalogue or the session's resources name, after the session's quote rewrite (`"` becomes `'`). A key nothing installed reads is left out: it names no workspace, and [XRES-001](XRES-001.md) reports it (`wm.workspace.2.name` where Regolith reads `wm.workspace.02.name`), so the two checks never say both that the setting is ignored and that the name breaks its workspace. A value sway leaves empty falls back to the configuration's default and is not judged. Each problem is a warning at the line of the definition that wins, for the sessions concerned:

- the value, after its leading blanks, does not start with a decimal number, or starts with a number other than NN's (`web` or `3: web` for workspace 1);
- the value contains `;` or `,`.

## Fix

For a name without its number whose winning definition is in a home file and reads `key: value` literally, `regolith-doctor fix` asks whether to insert `N:` (the workspace's number and a colon) at the start of the value, after its leading blanks; nothing else changes. Guided: applied only after confirmation. Otherwise, and for `;` and `,`, the finding is left to the user (`manual`).

## Sources

- https://github.com/orgs/regolith-linux/discussions/1053
- https://github.com/regolith-linux/regolith-desktop/issues/909
- https://github.com/orgs/regolith-linux/discussions/691
- https://github.com/regolith-linux/regolith-desktop/issues/614
