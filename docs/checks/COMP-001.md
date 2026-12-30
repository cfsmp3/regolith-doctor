# COMP-001: GLX compositor on a machine where it misbehaves

| | |
|---|---|
| Area | COMP |
| Sessions | i3 (X11) |
| Releases | Regolith 3.4, 3.5 |
| Needs | files only |
| Fix class | guided |
| Status | implemented |

## What it detects

picom runs with its `glx` backend on a renderer that cannot carry it: software rendering (a virtual machine without 3D acceleration such as QEMU/SPICE, VirtualBox, VMware or ESXi) without the software fallback, or the proprietary NVIDIA driver without `xrender-sync-fence`. Users see what feels like dropped keys (a new terminal, a workspace switch or a closed window shows up only when focus moves), terminals that do not repaint, flicker, black or white windows, or parts of the screen that stop updating.

## How it is detected

The doctor skips builtin sessions from Regolith 3.0 and 3.1 with reason `needs-3.2-session`.

Only for the i3 session, when it is installed (see the session model in [architecture](../architecture.md)); sway composites by itself, and its proprietary-driver problem is SES-003's. The check reads package records from dpkg on Debian and Ubuntu and rpm on Fedora. Everything comes from files under `--root` and `--home`: the doctor starts no program, and reads the same files with `--snapshot`.

**Compositor starts.** Every top-level `exec` and `exec_always` line of the i3 session's effective configuration, as `config` shows it (variables replaced with the user's resources), is read the way `sh` reads it, without expanding anything: a leading `--no-startup-id` is dropped; the text is split into simple commands at `;`, `&&`, `||`, `|` and `&` outside quotes and backslash escapes; leading `NAME=value` words are skipped (names of `[A-Za-z_][A-Za-z0-9_]*`); quotes and backslashes are removed (a backslash outside quotes keeps the next character, single quotes keep everything, inside double quotes a backslash counts only before `$`, a backquote, `"`, `\` or a newline, and adjacent pieces make one word). A leading `env` and its assignments are skipped too. The first word left is the program. [PKG-004](PKG-004.md) uses the same compositor command parsing.

- An **init start** runs exactly `/usr/share/regolith-compositor/init` when that path exists and `regolith-compositor-picom-glx` is on the system by PKG-001's rule (an `unpacked` package counts, `config-files` does not). The same script of `regolith-compositor-none` or of another compositor provider starts no picom.
- A **direct start** runs a program whose last `/`-component is `picom`.
- Anything else is not a start. Bindings, comments and words in another program's arguments never count.

**Configuration and backend.**

- An init start reads `~/.config/regolith3/picom/config` when that path leads to a regular file, otherwise the file the resource `regolith.compositor.picom.config` names (resolved as `keys` resolves it), by default `/etc/regolith/picom/config`.
- A direct start reads the file of its `--config FILE` or `--config=FILE`. Without one it searches as picom does, with the window manager's `XDG_CONFIG_HOME` (default `~/.config`) and `XDG_CONFIG_DIRS` (default `/etc/xdg`) from the session model: `picom.conf`, `picom/picom.conf`, `compton.conf` and `compton/compton.conf` in the user directory, then `~/.compton.conf`, then the four names in each system directory. When none is found picom uses its defaults.
- The file is read with libconfig's rules as picom sets them: only top-level settings with exactly the names `backend` and `xrender-sync-fence` count (one inside a group, or `xrender_sync_fence`, does not); the last assignment wins except on the libconfig 1.5 build, where a duplicate name makes the file unreadable. The reader resolves an include from its absolute path or the directory of the including file, following symlinks. The libconfig 1.5 build rejects absolute includes, and builds that require a backend also search XDG picom include directories, and a setting from an included file is reported at that file; booleans are `true` and `false` in any letter case, and any other value of a boolean setting counts as unset; a bare word such as `yes` is a syntax error; adjacent strings join; `=` and `:` both assign; the last `;` may be missing; comments are `#`, `//` and `/* … */`; CRLF lines read normally.
- A configuration that cannot be opened, that holds a syntax error, or whose include cannot be found makes picom refuse to start, so that start is not judged, even with `--backend` on its command line.
- A direct `--backend X` or `--backend=X` overrides the file, and `--xrender-sync-fence` turns the fence on. With neither a command-line nor a file backend, picom uses xrender only when its binary lacks the `Backend not specified` marker. [COMP-005](COMP-005.md) reports a missing backend on builds that require it. Backend names compare without letter case. Only a start whose backend is `glx` is judged.

**Software fallback.** The init switches picom to xrender on a software renderer when `regolith-compositor-picom-glx` is at version 1.4.1 or later in Debian version order on both package families (`1.4.1-1-1regolith+git…` builds count; `1.4.0-…+git…` builds do not) and the resolved resource `regolith.compositor.picom.software_fallback` is exactly `true`, its default. `True`, `yes`, `1` or an empty value switch it off. A direct start never has the fallback.

**Renderer of screen 0**, decided in this order:

1. The X server's log: the newest regular file named `Xorg.<N>.log` (`N` digits only) in `~/.local/share/xorg/` or `/var/log/`; on equal modification times the home's wins, then the smaller `N`. `.old` files and other names are not read, and no older log is read when the newest decides nothing. A line holding `NVIDIA(0):` means NVIDIA (the proprietary driver's screen may log `GLX: Another vendor is already registered for screen 0` instead of a provider line); otherwise `GLX: Initialized DRISWRAST GL provider for screen 0` means software; otherwise `GLX: Initialized DRI2 GL provider for screen 0` means hardware. An `NVIDIA(G0):` line of a PRIME offload screen alone decides nothing.
2. Otherwise SES-003's driver rule: `/sys/module/nvidia` as a directory, or a `/proc/modules` line starting with `nvidia `, means NVIDIA.
3. Otherwise `/sys/class/drm`: a directory with `card<N>` entries but no `renderD<N>` entry (links included) means software. Anything else leaves the renderer unknown.

**Virtual machine.** systemd's DMI rule: the first line of `product_name`, `sys_vendor`, `board_vendor`, `bios_vendor` and `product_version` under `/sys/class/dmi/id/`, in that order, starting with one of `KVM`, `OpenStack`, `KubeVirt`, `Amazon EC2`, `QEMU`, `VMware`, `VMW`, `innotek GmbH`, `VirtualBox`, `Oracle Corporation`, `Xen`, `Bochs`, `Parallels`, `BHYVE`, `Hyper-V`, `Apple Virtualization` or `Google Compute Engine` (case-sensitive, in this order). The message names the hypervisor. DMI never changes the renderer; it only matters when the renderer is unknown.

**Findings**, at most one per glx start, for the i3 session:

- **warning**: the renderer is software and the start has no fallback in effect;
- **warning**: the renderer is NVIDIA and `xrender-sync-fence` is not true, from the file or the command line (the fallback does not matter here);
- **info**: the renderer is unknown, the machine is a virtual machine, and the start has no fallback in effect.

A hardware renderer, an unknown renderer outside a virtual machine, and software with the fallback in effect give nothing, so a stock Regolith 3.5 install and the `regolith-compositor-none` package are quiet.

The evidence, in order: the start's line; the winning `backend` setting's file and line when the backend comes from a file (nothing for a command-line backend); the renderer's proof (the log at its last deciding line, SES-003's evidence, `/sys/class/drm`, or the matching DMI file); then, for software and virtual-machine findings of an init start, why there is no fallback: an older package at its `Package:` line of `/var/lib/dpkg/status` (with the package and its installed version, as PKG-001 gives it) or the located rpm database (with the package and its recorded epoch, version and release in PKG-008 form), otherwise the line that sets `regolith.compositor.picom.software_fallback`; for NVIDIA findings, the winning top-level `xrender-sync-fence` setting's file and line when there is one, whatever it holds.

## Fix

The settings are the init's own: `backend = "xrender";` then `use-damage = false;` for software and virtual-machine findings, `xrender-sync-fence = true;` for NVIDIA.

- When the backend comes from a file and the configuration the start reads leads to a regular file inside the home, the lines are appended to that file (to what a link inside the home leads to): nothing else changes, a newline is added first only when the file does not end with one, and each line ends with a newline. Appending an override works on builds whose reader accepts repeated settings.
- When an init start reads a configuration outside the home, the doctor creates `~/.config/regolith3/picom/config` holding `@include "<that configuration's path>"` and then the lines. When something already sits there, or a directory on the way is a link, the creation is skipped (`occupied`, `through-link`) and `fix` exits 2.
- Otherwise the finding is a manual item: its message names the lines and where they belong, and for a command-line `--backend` the invocation to change.

The libconfig 1.5 build rejects an absolute include or a duplicate name. Review any generated override for that build before applying it. The usual plan, preview, transaction and undo apply. The doctor shows a guided edit for confirmation.

## Sources

- https://github.com/regolith-linux/regolith-desktop/issues/1072
- https://github.com/regolith-linux/regolith-desktop/issues/559
- https://github.com/regolith-linux/regolith-desktop/issues/510
- https://github.com/regolith-linux/regolith-desktop/issues/506
