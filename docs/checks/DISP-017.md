# DISP-017: A monitor is divided in one session only, or the division is defeated

| | |
|---|---|
| Area | DISP |
| Sessions | i3 (X11), sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A wide monitor cut into areas in one session and left whole in the other. The i3 session cuts it with RandR 1.5 monitors (`xrandr --setmonitor`), which i3 takes as outputs of their own, each with its workspaces and bar; the sway session cuts it with sway-regolith's `output <name> split …` command. Nothing links the two, so the user who logs into the other session finds one bar across the whole screen and workspaces opening on the wrong side. It also reports i3 settings that undo the RandR monitors, xrandr monitor commands sway never honours, and area names written for the other session.

## How it is detected

From files, when both sessions are installed. Only home files are read (the user partials of the common, i3 and sway folders, and a user root configuration), once per session that loads the file, with that session's variables and resource values.

**The i3 session's areas.** The commands are those [DISP-012](DISP-012.md) reads for the session (`exec`/`exec_always` lines, `exec` bindings, and for i3 the first-column lines of the X11 login scripts of the root's start-up family: `~/.xprofile` and `~/.xsessionrc` on the Xsession (Debian) family, where `/etc/X11/Xsession.d` is a directory; neither on the Xinit (Fedora) family, where there is no `/etc/X11/Xsession.d` and `/etc/X11/xinit/xinitrc-common` exists, because Fedora's `/etc/X11/xinit/Xsession` never reads them), with the same launch prefixes dropped and quotes undone. In each `xrandr` command, every `--setmonitor <name> <geometry> <outputs>` and `--delmonitor <name>` is applied in the order written, commands in DISP-012's order. A leading `*` (primary) is not part of the name; the geometry is `auto` or `W/mmWxH/mmH+X+Y`; the outputs are `none` or a list split at commas. A delete removes the area of exactly that name, and a second definition replaces the first and moves to the end. xrandr reads all its arguments before acting, so a command with a malformed monitor option changes nothing. Layout options in the same command stay DISP-012's.

**The sway session's divisions.** The last `output <name> split …` line of each output (names compared without case) that sway accepts, on a build with the command ([DISP-018](DISP-018.md) reports the others). `split off` leaves the output whole.

Kinds:

| Kind | Session | Severity | When | Evidence |
|---|---|---|---|---|
| `x11-only` | sway | warning; info without the command | the areas that name exactly one output O, while sway does not divide O; one finding per O, at its first surviving area | the line; the build; the other area lines of O |
| `sway-only` | i3 | info | a sway division of O with no i3 area naming exactly O; only on a build with the command | the line; the build |
| `xwayland-only` | sway | warning | an xrandr command of the sway session with `--setmonitor` or `--delmonitor`: it reaches only Xwayland's outputs | the line |
| `xinerama` | i3 | warning | `force_xinerama` set true in a home file, or i3 started with `--force-xinerama` or `--force_xinerama` from an `exec` line or binding, while an area survives | the line; an area line |
| `randr15-off` | i3 | warning | `disable_randr15` set true, or i3 started with `--disable-randr15`, under the same condition | the line; an area line |
| `names` | the line's session | warning | an output word of a `workspace … output`, `move … output` or `focus output` line, or of an `output` line in a `bar { }` block, that only the other session uses as an area name | the line; the other session's defining lines |

Each setting line and each command carrying a flag is its own finding, and one command can carry both flags. With Xinerama forced the areas still exist, but i3 calls them `xinerama-0`, `xinerama-1` … from a list read once at start, so no line can name them; with RandR 1.5 off, i3 uses the CRTC outputs and the areas never apply.

For `x11-only` on a build with the command, the advice writes the matching split line from the areas in their surviving order when every area has an explicit geometry; with an `auto` area it gives none. An area listing `none` or several outputs belongs to no single output and takes no part in the comparison. A sway build is said to have the command when `/usr/bin/sway` holds `Cannot split all outputs.`; a missing binary has none.

Name words are read as DISP-013 reads them (directions, `*`, `primary` and `nonprimary` name nothing), and every `output` line of a bar block counts. An i3 name is a surviving area; a sway name is a part of any split line. Names are compared without case. A difference in case between two names of the same session is not reported. For reference: sway's bar compares its `output` word with part names byte for byte, so a word in another case does not match there; i3's bar ignores case for the same word; every other name word is compared without case in both sessions.

Under GNOME Flashback, an area naming one output or `none` survives; an area spanning several outputs is dropped once, when the session starts; an area with an explicit geometry keeps its rectangle when the mode changes.

[DISP-024](DISP-024.md) compares display scales across sessions for whole outputs.

## Fix

Report-only. Divide the monitor in each session's own folder: RandR monitors in `~/.config/regolith3/i3/config.d`, a split line in `~/.config/regolith3/sway/config.d`, with matching names when lines refer to the areas.

## Sources

- https://gitlab.freedesktop.org/xorg/app/xrandr/-/blob/master/xrandr.c
- https://github.com/i3/i3/blob/next/src/randr.c
- https://github.com/regolith-linux/sway-regolith
