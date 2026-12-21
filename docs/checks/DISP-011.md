# DISP-011: A monitors.xml that GNOME Flashback refuses as a whole

| | |
|---|---|
| Area | DISP |
| Sessions | i3 (X11) |
| Releases | Regolith 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

In the i3 session GNOME Flashback keeps the monitor layouts saved in Settings in `monitors.xml`. Whatever is wrong with one configuration in it, the whole file is refused: it contributes no layout, and every saved layout comes up at the defaults at each login. A common cause is a home shared with GNOME on Wayland, which writes logical-mode configurations with mixed scales into the same file.

## How it is detected

From files, when the i3 session and the `gnome-flashback` package are installed. GNOME Flashback reads `monitors.xml` from each entry of the X11 session's `XDG_CONFIG_DIRS` (default `/etc/xdg`) in order, then from its `$XDG_CONFIG_HOME` (the first absolute entry the session model has in the i3 session's environment, which GNOME Flashback runs in, else `~/.config`; not read when a line the model cannot follow sets it). Each existing file is judged on its own; one **error** per refused file, at its first refusal, with GNOME Flashback's reason text and the file and line of the element where the refusal is decided.

The rule set follows the installed `gnome-flashback`'s upstream version (epoch and revision dropped; Debian order on dpkg systems, rpm order on rpm systems, where a `3.58.0^…` snapshot is 3.58): 3.58.0 and newer, or a missing or unparsable version, use the 3.58 rules, older versions the 3.52 rules.

The modelled grammar: `<monitors version="…">` holding `<configuration>` elements (and `<policy>` and `<stores>`, whose contents are not modelled); `<configuration>` holding `<logicalmonitor>`, `<disabled>` and (3.58 only) `<layoutmode>`; `<logicalmonitor>` holding `<x>`, `<y>`, `<scale>`, `<primary>`, `<transform>` and `<monitor>`; `<monitor>` holding `<monitorspec>` and `<mode>`; `<disabled>` holding `<monitorspec>`. An unknown element directly under `<monitors>`, `<configuration>` or `<logicalmonitor>` is skipped (under 3.52 `<layoutmode>` is such an element).

Refusals, each decided where noted:

- the root element is not `monitors`: `Invalid document element '<name>'` (root line);
- a version other than `2`: `Invalid or unsupported version '<version>'` (root line); under 3.52 a version `1` file is not reported (the user's file is migrated, and a system file's refusal with its warning to the administrator is out of scope);
- `<x>` or `<y>` text that is a whole number below 0 or above 32767: `Expected a number, got <text>`, at that element, as it is read (ahead of the checks of its own configuration, behind those of earlier configurations);
- 3.58, `<layoutmode>` text other than `logical` or `physical`: `Invalid layout mode <text>` (its line). An empty pair, `<layoutmode></layoutmode>`, is refused this way too, with nothing after `mode `; an empty-element tag, `<layoutmode/>`, counts as no `<layoutmode>` at all. With `<layoutmode>` the configuration is verified in that mode; without it, as physical and as logical, and it is refused only when both fail: `Detected neither physical (<reason>) nor logical (<reason>) layout mode` (configuration line). Under 3.52 the mode is always physical.

The configuration checks use each logical monitor's size, derived from its first monitor's mode (divided by the scale in logical mode; width and height swapped for the 90 and 270 degree rotations), and its `<x>`/`<y>` position. In 3.58 order: `Monitors config incomplete` (no logical monitor); then, monitor by monitor in document order, all of one monitor's checks before the next: (1) logical mode, a size divided by the scale that is not whole: `Scaled logical monitor size is fractional`; (2) physical mode, a scale that is not whole by one hundredth or more: `A fractional scale with physical layout mode not allowed`; (3) a scale unlike the previous monitor's: `Logical monitor scales must be identical`; (4) a rectangle overlapping an earlier monitor's: `Logical monitors overlap`; (5) a second `<primary>yes</primary>`: `Config contains multiple primary logical monitors`; (6) monitors that do not form one group connected by shared edges of nonzero length: `Logical monitors not adjacent`; then (7) a smallest x or y other than 0: `Logical monitors positions are offset`; (8) no primary: `Config is missing primary logical`. Checks 1 and 2 are decided at the `<logicalmonitor>` line, the others at the `<configuration>` line. Under 3.52 there are no checks 1 and 2, the monitor-by-monitor pass runs checks 3 to 6, and check 6 only asks each monitor to share an edge with at least one other (a single monitor always passes).

Out of scope, never reported (a file stops silently at such a refusal): `Assigned monitor explicitly disabled`; the mode-size and modes-equal refusals (3.58 `Monitor mode size doesn't match scaled monitor layout` and `Monitors modes in logical monitor not equal`; 3.52 `Monitors in logical monitor incompatible` and the verifier's `Monitor modes in logical monitor conflict`); the parsing of the `<monitorspec>` and `<mode>` fields; `<primary>` values other than `yes` and `no`; a `<logicalmonitor>` without a `<monitor>`; `<x>` and `<y>` text in any other spelling (a plus sign, blanks, anything not numeric); a physical-mode scale within one hundredth of a whole number; a root element without a `version` attribute; the `<policy>` and `<stores>` sections; and any refusal outside the modelled set, including markup GNOME Flashback cannot parse.

## Fix

Report-only: fix or remove the file and save the layout again in Settings ▸ Displays. When the home is shared with a GNOME on Wayland session, that session's logical-mode configurations with mixed scales are the usual cause.

## Sources

- https://gitlab.gnome.org/GNOME/gnome-flashback/-/blob/3.58.0/backends/gf-monitor-config-store.c
- https://gitlab.gnome.org/GNOME/gnome-flashback/-/blob/3.58.0/backends/gf-monitor-config-utils.c
- https://gitlab.gnome.org/GNOME/gnome-flashback/-/blob/3.58.0/backends/gf-logical-monitor-config.c
- https://gitlab.gnome.org/GNOME/gnome-flashback/-/blob/3.52.1/backends/gf-monitors-config.c
- https://github.com/regolith-linux/regolith-displayd/pull/55
