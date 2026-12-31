# DISP-013: Output names that only the other session's naming scheme produces

| | |
|---|---|
| Area | DISP |
| Sessions | i3 (X11), sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A `workspace … output`, `move … output` or `focus output` line written with the output names of one session and read by the other. sway names each monitor after the kernel's DRM connector (`HDMI-A-1`); the X server's names come from the video driver (`HDMI-1`, `HDMI-A-0`, `HDMI1` or `HDMI-0` for the same port). A name the session never has is silently ignored: the workspace opens somewhere else, and `move` or `focus` does nothing.

## How it is detected

From files, for each installed session with a root configuration. Only lines of home files are judged (the user partials in `~/.config/regolith3/common-wm/config.d`, `…/i3/config.d` and `…/sway/config.d`, and a user root configuration), once per session that loads the file, with that session's variables and resource values; shipped files are never judged. The lines and words are read the way [CFG-009](CFG-009.md) reads them (variables replaced, quotes undone):

- top-level `workspace <target> output <words…>` lines;
- each command of a `bindsym` or `bindcode` binding, modes included, the list split at `;` and `,` as CFG-009 splits it;
- in sway only, top-level `move …` and `focus output …` lines (i3 has no such statement, so in i3 these commands are read only inside bindings).

The commands read are `move [window|container] [to] output <word>`, `move workspace to output <word>` and `focus output <word>`. `exec` and `exec_always` bodies, `for_window` and `assign` lines (the window-rules check's), `bar { }` blocks (the bar check's) and `gaps` lines are never read. The words `left`, `right`, `up`, `down`, `next`, `prev`, `current` and `*` name no output; `primary` and `nonprimary` are [DISP-014](DISP-014.md)'s.

**sway's names** are `<type>-<N>`: one of the kernel's twenty-one connector types (`Unknown VGA DVI-I DVI-D DVI-A Composite SVIDEO LVDS Component DIN DP HDMI-A HDMI-B TV eDP Virtual DSI DPI Writeback SPI USB`), a dash, and a number from 1 without leading zeros.

**The X server's names**, by driver:

| Driver | Names | Index | MST sinks | Second GPU |
|---|---|---|---|---|
| modesetting | `<type>-<N>` (`DP`, `HDMI`, `eDP`, `DVI-D`, `VGA` …), `Unknown<t>-<N>` | 1-based | `DP-1-8` | `HDMI-1-1` |
| amdgpu | `DisplayPort-<n>`, `HDMI-A-<n>`, `HDMI-B-<n>`, `DVI-D-<n>`, bare `eDP` / `LVDS` | 0-based | `DisplayPort-1-8` | `HDMI-A-1-0` |
| ati/radeon | `DisplayPort-<n>`, `HDMI-<n>`, `DVI-<n>`, `VGA-<n>`, bare `eDP` / `LVDS` | 0-based | parent plus port path | `<type>-<g+1>-<n>` |
| intel | `HDMI1`, `DP1`, `eDP1`, `VGA1`, `LVDS1` | 1-based | `DP1-2` | none |
| NVIDIA | `DP-<n>`, `HDMI-<n>`, `DVI-D-<n>`, `DVI-I-<n>`, `VGA-<n>`, `eDP-<n>`, `LVDS-<n>` | 0-based | `DP-1.8` | `DP-1-0` |

Kinds, one finding per line, kind and session (several words or commands of a line share it):

| Kind | Session | When | Evidence |
|---|---|---|---|
| `x11-name` | sway | a word that fails sway's shape and has one of the X shapes above (`HDMI-1`, `DisplayPort-0`, `DP-0`, `DP-1-3`, `DP-1.8`, `HDMI1`, `eDP`) | the line; the X server's log line that named the driver, when there is one |
| `no-connector` | sway | a sway-shaped word that `/sys/class/drm` does not list, when the root has `card<k>-<name>` entries there (the names without `card<k>-` are exactly sway's outputs); `x11-name` wins on the line | the line; `/sys/class/drm` |
| `wayland-name` | i3 | a sway-shaped word that the X server's log does not record | the line; the log |

The message of `x11-name` names one scheme: `modesetting`, `amdgpu`, `radeon`, `intel` or `nvidia`. With a readable X server log, it is the driver of the log's earliest line carrying a screen tag (`modeset`, `AMDGPU`, `RADEON`, `intel` or `NVIDIA`, followed by `(<n>)` or `(G<n>)`), for every word of the line. A newest log without such a tag (fbdev or vesa only) counts as no log. Without one, the line's first X-only word picks the scheme by its shape, first match in this order: a type glued to its number, with an optional port path (`HDMI1`, `DP1-2`) is intel; `DisplayPort-<n>`, `HDMI-A-<n>` or `HDMI-B-<n>` at any index, or a bare `eDP` / `LVDS`, is amdgpu; another modesetting shape (`HDMI-1`, `DP-1-3`, `DVI-D-1`) is modesetting; another radeon shape (`HDMI-0`, `DVI-0`) is radeon; a remaining NVIDIA shape (`DP-0`, `DP-1.8`) is nvidia.

The X server's log is the newest regular file `Xorg.<n>.log` by modification time in `~/.local/share/xorg`, then `/var/log` (as [COMP-001](COMP-001.md) finds it). For i3, it gives the names on its `Output <name> connected`, `Output <name> disconnected`, `Output <name> has no monitor section`, `Output <name> using monitor section …` and `EDID for output <name>` lines, under any screen tag and either timestamp shape. Without a log, or with a log holding none of these lines (the proprietary NVIDIA driver shows its names only in `Setting mode "<name>: …"` lines), the i3 session is not judged by this check.

A word that is the session's own name for an area of a divided monitor, compared without case, is the user's choice and never judged: in i3 the RandR monitors that survive the session's `xrandr --setmonitor` and `--delmonitor` commands, in sway the parts of every `output … split` line (see [DISP-017](DISP-017.md)). The i3 commands are those [DISP-012](DISP-012.md) reads, so the X11 login scripts among them follow the session's start-up family: on the Xsession (Debian) family, where `/etc/X11/Xsession.d` is a directory, the first-column lines of `~/.xprofile` and `~/.xsessionrc` count; on the Xinit (Fedora) family, where there is no `/etc/X11/Xsession.d` and `/etc/X11/xinit/xinitrc-common` exists, Fedora's `/etc/X11/xinit/Xsession` never reads those two files, so an area defined only there is not the session's own name.

Words matching neither scheme (output identifiers with blanks, misspellings) are left alone, and so is a line that [DISP-003](DISP-003.md) reports for the same session in the same run (with a running session or `--snapshot`).

[DISP-023](DISP-023.md) uses these naming schemes to check whether shared Qt screen scale factors can match in both sessions.

## Fix

Report-only. Keep two lines, one in each session's own folder: the X session's name of the port in `~/.config/regolith3/i3/config.d`, sway's name of the same port in `~/.config/regolith3/sway/config.d`.

## Sources

- https://github.com/swaywm/sway/blob/990b23c0e584114c3694447344d6bbf44b2d748f/sway/sway.5.scd
- https://gitlab.freedesktop.org/xorg/xserver/-/blob/master/hw/xfree86/drivers/modesetting/drmmode_display.c
- https://gitlab.freedesktop.org/mesa/drm/-/blob/main/xf86drmMode.c
