# LNCH-007: A bound ilia quick panel cannot show anything

| | |
|---|---|
| Area | LNCH |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.2 and later, with quick-panel support in ilia |
| Needs | files only |
| Fix class | report-only |
| Status | implemented |

## What it detects

A shortcut opens the Wi-Fi, Bluetooth, or power panel without a usable
system service for that panel.

## How it is detected

ilia's binary or loaded UI module must carry the quick-panel marker.
The check looks at installed unit files, masks and enablement links for
NetworkManager, BlueZ, power-profiles-daemon and tuned-ppd. The tuned
provider also needs tuned. A power provider with no active conflicting
unit can serve the power panel.

## Fix

Use the unit paths and links in the finding to identify the service
that needs to be installed, unmasked, or enabled. For power, review the
conflicting service links before choosing a provider.

## Sources

- https://github.com/regolith-linux/ilia
- https://www.freedesktop.org/software/systemd/man/latest/systemd.unit.html
