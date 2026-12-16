# LOOK-007: An icon character no installed font can draw

| | |
|---|---|
| Area | LOOK |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.5 |
| Needs | the real programs: the root `/` only, never with `--snapshot` |
| Fix class | report-only |
| Status | implemented |

## What it detects

The X11 bar or the keybinding viewer prints a character, usually an icon glyph, that no installed font has. The bar shows an empty box in its place; in the keybinding viewer the rows grow and the window overflows. This typically follows copying an older bar or look configuration, whose icons came from Nerd Fonts code points that later releases moved.

## How it is detected

The characters judged are the UTF-8 code points from U+00A1 on, apart from the line separators U+2028 and U+2029, the space separators (U+1680, U+2000 to U+200A, U+202F, U+205F, U+3000), the invisible format characters U+200B to U+200F, U+2060 to U+2064 and U+FEFF, and the variation selectors U+FE00 to U+FE0F and U+E0100 to U+E01EF. Bytes that are not valid UTF-8 are passed over.

Where the characters come from:

- **The X11 bar** (i3 only), when its bar is in effect as [XRES-001](XRES-001.md) defines it. Block by block, in bar order:
  - every property of the block; an `xresource:` value stands for what i3xrocks shows: the session's value of the resource when it has one, otherwise the text after the first space, otherwise nothing;
  - the file the block's command runs (resolved as [BAR-002](BAR-002.md) does, when it is a regular file), read as text in any language. A resource call (`xrescat` or `trawlcat`, found as XRES-001 finds it) prints the session's value of its key, or its default when the session has none. Every other judged character on a line that is not a comment line prints too, except the calls' keys and defaults.
- **The keybinding viewer** (both sessions): every line of the files the session's window manager reads, in reading order, that starts with `##` after blanks. No remark grammar is applied.

Not judged: the sway bar's own icons and formats (BAR-006 asks i3status-rs about those), workspace names, pango entities such as `&#x…;`, and what the notification viewer shows.

For each distinct code point, the doctor asks fontconfig once per command with `fc-match -f <format> :charset=<hex>` (lowercase hexadecimal), with `HOME` set to the home and a private `XDG_CACHE_HOME`. fontconfig ranks the charset above everything else, so the answer is a font that has the character whenever one is installed. The code point is provided when the answered font's `%{charset}` (blank-separated hexadecimal values and `low-high` ranges) contains it. A run that fails or times out tells nothing about the code point.

One **warning** per session and code point no font provides, i3 before sway. The message gives the code point as `U+XXXX` and the family fontconfig falls back to. The evidence lists every place printing it, each once: first the X11 bar's, block by block, the property lines and then the script lines, each in line order and each followed by the place that sets the resource when the value came from one; then the session's `##` lines, in reading order.

A missing family ([LOOK-004](LOOK-004.md)) and a missing character are different facts; both may be reported.

## Fix

Install a font that has the character, or change the setting that prints it. Report-only: nothing is changed.

## Sources

- https://github.com/regolith-linux/regolith-i3xrocks-config/issues/147
- https://github.com/regolith-linux/regolith-i3blocks/issues/1
- https://github.com/regolith-linux/remontoire/issues/16
