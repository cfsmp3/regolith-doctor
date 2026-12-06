The root configurations regolith-wm-config ships as `/etc/regolith/i3/config`
(package regolith-i3-root-config) and `/etc/regolith/sway/config` (package
regolith-sway-root-config), unchanged, from
https://github.com/regolith-linux/regolith-wm-config at commit 2be395d
(4.13.1-1regolith+git20261204.213943.2be395d). MIT licence, Copyright 2022
Ken Gilmer and contributors.

`common/config.d/15_base_launchers`, `i3/config.d/15_base_launchers` and
`sway/config.d/15_base_launchers` are the launcher partials as
https://github.com/regolith-linux/regolith-wm-config/pull/153 ships them
under `/usr/share/regolith/` (package regolith-wm-base-launchers),
unchanged, from its head 904042a: the session partials include the file
`/usr/bin/regolith-terminal-alt` writes for the alternate terminal key.
Same licence.
