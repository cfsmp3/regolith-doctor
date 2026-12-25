# DISP-015: The i3 helper that returns workspaces to their monitor is missing, replaced or never started

| | |
|---|---|
| Area | DISP |
| Sessions | i3 (X11) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

sway puts a workspace back on its monitor when the monitor comes back; i3 does not. Regolith ships a helper for i3, `regolith-i3-workspace-memory`, started by the shipped partial `/usr/share/regolith/i3/config.d/40_workspace-memory`. The i3 root configuration package only Recommends it, so it can be missing, and the user's configuration can keep it from starting.

## How it is detected

From files, in the i3 session only. The check applies when the i3 session is installed and the installed `regolith-i3-root-config` Recommends the helper: its dpkg status stanza's `Recommends:` field names it, alternatives included, or its rpm header's `RECOMMENDNAME` tag does, read from the rpm database. A root configuration package without that Recommends (older builds) is quiet.

At most one finding, the first kind that holds:

| Kind | When | Evidence |
|---|---|---|
| `not-installed` | the helper package is not installed. The fix gives `apt install regolith-i3-workspace-memory` when dpkg listed the Recommends, `dnf install regolith-i3-workspace-memory` when rpm did. On rpm, when dnf's main configuration (`/etc/dnf/dnf.conf` and its drop-ins, combined as the dnf checks combine them) sets `install_weak_deps` false in any boolean spelling dnf reads, the finding says so: dnf then never adds Recommended packages by itself | the dpkg status `Recommends:` line, or the rpm database; on rpm the file and line setting `install_weak_deps` |
| `replaced` | only with the partial helper (`include $(/usr/bin/regolith-wm-partials i3)`): a user partial `~/.config/regolith3/i3/config.d/40_workspace-memory` takes the shipped partial's place, as [CFG-002](CFG-002.md) finds it, and has no `exec` or `exec_always` line starting the helper. An empty file or a link to `/dev/null` counts | the user partial; the shipped partial it replaces |
| `not-loaded` | a user root configuration leaves out shipped partials, as [CFG-004](CFG-004.md) finds it, and nothing it loads starts the helper | the user root configuration |

With the additive include lines the shipped partial still loads next to a user partial of the same name, so `replaced` stays quiet there. CFG-002 and CFG-004 keep their own findings; this check cites them and does not repeat them. Missing dependencies of the helper itself belong to [PKG-013](PKG-013.md).

The helper puts back only workspaces that i3 placed by itself; a workspace the user pins with a `workspace … output` line is left to i3's own placement. That is not a finding.

## Fix

Report-only. Install the helper with the command the finding gives; start it with `exec --no-startup-id regolith-i3-workspace-memory` from a partial that replaces the shipped one or from a user root configuration, or remove the file that keeps the shipped partial from loading.

## Sources

- https://github.com/regolith-linux/regolith-wm-config/blob/v4.13.1/debian/control#L55
- https://github.com/i3/i3
