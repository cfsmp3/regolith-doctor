# AUTO-002: A program starts through multiple mechanisms

| | |
|---|---|
| Area | AUTO |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.2 and later |
| Needs | files only |
| Fix class | guided |
| Status | implemented |

## What it detects

Two or more different startup mechanisms launch the same program in a Regolith session.

## How it is detected

The doctor compares session autostart, loaded window-manager commands, the legacy program resources, enabled home user units, and the desktop entries an explicit dex autostart command selects. Each mechanism counts once. Programs with their own checks and known single-instance programs are excluded. AUD-002 owns PulseAudio startup warnings, and INPUT-009 checks device configuration commands from `xinput` and `xsetwacom`. PWR-016 owns `sway-audio-idle-inhibit`. All contributing locations appear in the warning. The check skips builtin startup layouts.

Removable-media automounters `udiskie`, `devmon` and `pcmanfm` belong to
[MEDIA-003](MEDIA-003.md). That check reports programs whose startup
arguments enable automounting.

## Fix

A guided edit can comment out the user's direct window-manager launch of the program. With other sources, review the evidence and decide which launch to disable. A desktop file in the user's autostart folder can be disabled by setting `Hidden=true`. The doctor leaves dex invocations and desktop files untouched.

## Sources

- [Desktop Application Autostart Specification](https://specifications.freedesktop.org/autostart-spec/latest/)
- [dex autostart implementation](https://github.com/jceb/dex)
- [systemd unit configuration](https://www.freedesktop.org/software/systemd/man/latest/systemd.unit.html)
