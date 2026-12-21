# DISP-009: kanshi profiles that an earlier profile shadows

| | |
|---|---|
| Area | DISP |
| Sessions | sway (Wayland) |
| Releases | Regolith 3.5 |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

kanshi applies the first profile, in its reading order, that matches the connected monitors, at login, at each hotplug and after each reload. A saved layout whose profile comes after an earlier profile for the same monitors therefore never applies: the scaling or arrangement the user saved in Settings is lost at every login. regolith-displayd names the files it writes so that profiles naming monitors by description sort last, and an upgrade that changed the names can leave old-named files next to new ones.

## How it is detected

From files, with the run gate of [DISP-001](DISP-001.md) and the kanshi unit gate of [DISP-008](DISP-008.md); nothing is reported while DISP-001 reports a refusal, since kanshi then applies no profile.

The profiles are those of `~/.config/regolith3/kanshi/config` and the files its `include` directives pull in, in reading order: configuration lines in order, each include's glob matches in byte order, includes expanded depth-first. regolith-displayd's `profiles-on-hold` folder lies outside the shipped include pattern and is not read.

Within a profile the outputs are compared in the order kanshi stores them, which depends on the installed kanshi (DISP-001 reads its version; a missing or unparsable version is 1.9):

- kanshi 1.9 and newer: the regular criteria in file order, then the criteria holding a `*` in file order, then the `...output` entries, those without a `*` before those with one;
- before 1.9 (1.5.1 on Ubuntu 24.04 and 25.10): the regular criteria in reverse file order, then the lone `*` criteria in file order; a `*` inside a longer criterion is regular.

The group is decided on the criterion as written; a `$alias` (kanshi 1.7 and newer) is then replaced by the name of the global output that defines it.

Left out entirely: profiles with no outputs (regolith-displayd's placeholder), and, on kanshi 1.8 and newer, any profile with a criterion that [DISP-007](DISP-007.md)'s wildcard recognition flags (the standalone `*` aside).

An earlier profile Q **shadows** a later profile P when:

- neither uses `...output`: they have as many outputs, and position by position Q's criterion is the same text as P's or the standalone `*`;
- Q uses `...output` and one of its `...output` entries has the standalone `*`: Q's other outputs stand, position by position, for P's leading non-`...output` outputs, and Q has no more of them than P;
- Q uses `...output`, none of them with the standalone `*`, and P uses none: Q's plain outputs and P's outputs satisfy the first rule.

Whenever a comparison relies on a standalone `*` of Q standing for another criterion of P, every entry Q stores after that `*` must be a standalone `*` or a `...output` entry; otherwise the pair is not reported, since the `*` may take the monitor a later entry needs. When P uses `...output` and Q does not, or both use it and Q has no standalone `*` among them, nothing is reported. Criteria compare as exact text. These conditions are sufficient, not exhaustive: kanshi's matcher can also shadow in cases they do not cover (two profiles naming the same connectors in opposite order), and the doctor stays silent about those.

One **warning** per shadowed profile, naming the earliest profile that shadows it (profiles are named as the kanshi model names them: the name, or `<anonymous profile N>` in reading order). The evidence is the shadowed profile's `profile` line, then the shadowing one's.

The finding holds under the working assumptions of [DISP-008](DISP-008.md): profiles are picked by kanshi's automatic matching, and a profile applied by hand through kanshictl is outside what this check speaks about.

## Fix

Report-only: remove or rename the earlier profile file so that the saved profile comes first.

## Sources

- https://gitlab.freedesktop.org/emersion/kanshi/-/blob/v1.9.0/main.c
- https://gitlab.freedesktop.org/emersion/kanshi/-/blob/v1.9.0/config.c
- https://gitlab.freedesktop.org/emersion/kanshi/-/blob/v1.5.1/parser.c
- https://github.com/regolith-linux/regolith-displayd/blob/v0.6.0/src/lib.rs
- https://github.com/regolith-linux/regolith-desktop/issues/1136
- https://github.com/orgs/regolith-linux/discussions/1144
