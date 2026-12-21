# LNCH-003: ilia GSettings schema missing or not compiled

| | |
|---|---|
| Area | LNCH |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.0, 3.1, 3.4, 3.5 |
| Needs | files only |
| Fix class | guided |
| Status | implemented |

## What it detects

ilia does not start, or runs with settings that do not match its schema, because GLib's compiled schema cache is missing or out of date.

## How it is detected

The doctor works from its model of each Regolith session that is installed (see the session model in [architecture](../architecture.md) and the `session` command in [cli](../cli.md)); with no Regolith session package installed it reports nothing. One finding per cause names every session it affects. When the `ilia` package is installed and `/usr/share/glib-2.0/schemas/org.regolith-linux.ilia.gschema.xml` exists, the doctor reports `/usr/share/glib-2.0/schemas/gschemas.compiled` when it is missing or older than the schema (by modification time). One warning.

## Fix

The doctor names the command: `sudo glib-compile-schemas /usr/share/glib-2.0/schemas`. Guided: nothing is changed; you run it.

## Sources

- https://github.com/regolith-linux/ilia/issues/64
