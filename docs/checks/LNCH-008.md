# LNCH-008: ilia skips or hides a user-defined page

| | |
|---|---|
| Area | LNCH |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.2 and later, with page-file support in ilia |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

ilia skips an invalid or duplicate page, an earlier file hides a usable
page farther down the search path, or a binding reaches a page the session
cannot show.

## How it is detected

When ilia supports page files, the check walks the launcher search path
from the window manager's configuration environment. It compares page
IDs without regard to ASCII case. It inspects the winning file's group,
name, and content key, and checks visibility for each window manager that
binds the page. Shadowing reports identify both files.

## Fix

Use the reported path, line and reason to repair or rename the page, or
update the shortcut or visibility list.

## Sources

- https://github.com/regolith-linux/ilia
- https://docs.gtk.org/glib/struct.KeyFile.html
