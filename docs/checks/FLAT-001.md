# FLAT-001: A Flatpak application the session starts is not installed where it looks

| | |
|---|---|
| Area | FLAT |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A Flatpak application that a session starts, but that `flatpak run` would not find: the line names an application no installation has, searches an installation that lacks it while another one has it, or asks for an arch or branch that is not deployed. Such a key binding or autostart entry does nothing at login or on the key press.

## How it is detected

The starts come from the window manager configuration (`exec` and `exec_always` lines and `exec` bindings, after the `env` and `--no-startup-id` prefixes) and from the autostart entries each session starts: their `Exec=`, or their `X-Flatpak=<id>` key when `Exec=` runs no Flatpak application. A start is `flatpak run` with `--user`, `--system`, `--installation`, `--arch` and `--branch` in either the `--opt=value` or the `--opt value` form, before or after `run`, followed by the application id (optionally `<id>//<branch>`); or an installation's `exports/bin/<id>` wrapper, whose baked-in branch and arch are read from the script.

The installations are the user's `~/.local/share/flatpak`, then the system ones (`/var/lib/flatpak`, or the path an `[Installation "default"]` group gives, and every group in `/etc/flatpak/installations.d/*.conf`) ordered by `Priority=`, highest first. `--user`, `--system` and `--installation` narrow the search to one of them; otherwise all are searched in that order. A branch or arch the line does not give is taken from the first `app/<id>/current` link in that same order, else `master` and the machine's architecture.

The kinds, the first that applies:

- `missing`: no installation has `app/<id>`.
- `other-installation`: the searched installations lack it, another one has it. An `exports/bin` path in an installation without the application is this kind or `missing`, and the evidence says that the start file does not exist.
- `other-arch`: the arch is not deployed in the searched installations.
- `other-branch`: the branch is not deployed at that arch.

Each start line gives at most one finding per session. The evidence is the kind, the start line, the reference `app/<id>/<arch>/<branch>` with the installations searched, and for `other-installation` the installation that has the application.

## Fix

Install the application where the line looks, or change the line's installation, arch or branch. Report-only: the doctor changes nothing.

## Sources

- https://docs.flatpak.org/en/latest/flatpak-command-reference.html#flatpak-run
- https://docs.flatpak.org/en/latest/tips-and-tricks.html#adding-a-custom-installation
