# LOOK-004: Font named in the bar, look or Xresources is not installed

| | |
|---|---|
| Area | LOOK |
| Sessions | i3 (X11) and sway (Wayland) |
| Releases | Regolith 3.4, 3.5 |
| Needs | the real programs: the root `/` only, never with `--snapshot` |
| Fix class | guided |
| Status | implemented |

## What it detects

The configuration names a font family that fontconfig does not have: the bar shows hollow boxes where icons should be, or the text falls back to a default face.

## How it is detected

Per installed session, the doctor gathers the font families the configuration names:

- every resource whose key ends in a component `font` or in `font_name` (`wm.bar.font`, `gtk.font_name`, `gtk.monospace_font_name`, `gtk.document_font_name`, `gnome.terminal.font`, `i3xrocks.*.font`), with the value the session resolves;
- every `font` directive of the session's configuration, at the top level and inside `bar {}` blocks, expanded with the session's values.

From each value a leading `pango:` is dropped and an X core font name (one starting with `-`) is skipped; the rest is read as a Pango font description, the way Pango reads it, from the end:

- a trailing `#` feature list and `@axis=value` variations after the size are dropped (`Sans 11 @wght=200`); ahead of the size they remain part of the family (`DejaVu Sans Mono @wght=700 12` has the family `DejaVu Sans Mono @wght=700`);
- a trailing size such as `12`, `10.5` or `14px` goes away;
- trailing style, variant, weight, stretch and gravity words are dropped, ignoring case and dashes (`Small-Caps`, `smallcaps` and `ultra-light` alike). Styles: `normal`, `roman`, `oblique`, `italic`; variants: `normal`, `small-caps`, `all-small-caps`, `petite-caps`, `all-petite-caps`, `unicase`, `title-caps`; weights: `thin`, `ultralight`, `extralight`, `light`, `semilight`, `demilight`, `book`, `regular`, `medium`, `semibold`, `demibold`, `bold`, `ultrabold`, `extrabold`, `black`, `heavy`, `ultraheavy`, `extraheavy`, `ultrablack`, `extrablack`; stretches: `ultra-condensed`, `extra-condensed`, `condensed`, `semi-condensed`, `normal`, `semi-expanded`, `expanded`, `extra-expanded`, `ultra-expanded`; gravities: `south`, `east`, `north`, `west`, `not-rotated`, `rotated-left`, `rotated-right`, `upside-down`;
- what remains is a comma-separated family list.

So `Source Code Pro Medium 13` names `Source Code Pro`, `DejaVu Sans Mono Book 10` names `DejaVu Sans Mono` and `Ubuntu Semi-Condensed 11` names `Ubuntu`. Words such as `Retina`, `Display`, `Variable`, `Term`, `Emoji` and `auto` are not Pango names and stay in the family. fontconfig cannot do this parsing: asked for `DejaVu Sans Mono 12` it looks for a family of that whole name and falls back to another font.

Programs that use Xft (urxvt, xterm, Emacs) take a fontconfig pattern instead. The value of a resource that is not Regolith's own (its first component is none of `wm`, `i3-wm`, `gtk`, `gnome`, `i3xrocks`, `rofi`, `ilia` and `regolith`) is read as a fontconfig pattern list when it is written as one: a leading `xft:`, a `:name=value` property, or a size after a dash. Each comma-separated pattern names the text before its first `:`, without the `xft:` prefix and a trailing `-size`: `URxvt.font: xft:MesloLGS NF:size=10` names `MesloLGS NF`, `Emacs.font: JetBrains Mono-11` names `JetBrains Mono`. Any other value is read the Pango way above.

The generic families `sans`, `sans-serif`, `serif`, `monospace`, `mono` and `system-ui` never produce a finding. For each other family the doctor runs `fc-match -f '%{family}\n' <family>` with the user's home, so fonts in `~/.local/share/fonts` count. The family is present when the answered font's family list contains it, compared fontconfig's way: case does not matter and blanks are ignored. A style the family lacks is irrelevant.

One warning per family and session. The message names the family and the font fontconfig fell back to; the evidence is every place naming the family: the resources first, then the `font` lines.

Under any other root, or with `--snapshot`, the check is skipped with the reason `needs-programs`.

## Fix

Where the family is in the table below (`data/fonts.toml`), the fix is a guided manual step: run `sudo apt install <package>` (`sudo dnf install <package>` on an rpm system such as Fedora, where Regolith's COPR ships the Nerd Font packages under the same names). Otherwise the finding is report-only: install a font that provides the family, or name one that is installed.

On an rpm system the fonts table also holds Fedora's own package names, looked up first: a family Fedora packages (`JetBrains Mono`, `Hack`, `Bitstream Vera Sans Mono`, `Fira Code` and so on) gets `sudo dnf install` with Fedora's package as the guided step. For a family no Fedora repository has, the report-only advice says so and names the nearest family Fedora packages, with the command that installs it:

- Ubuntu's own fonts (`Ubuntu`, `Ubuntu Mono`, `Ubuntu Sans`, ...): Noto Sans or Noto Sans Mono;
- a Nerd Font (`<base> Nerd Font`, or `<base> NF`) that Regolith's COPR does not ship: the same font from the COPR under the name Nerd Fonts 3 gave it (`BitstreamVeraSansMono Nerd Font` is now `BitstromWera Nerd Font`), or its plain `<base> Nerd Font` variant (the COPR has no `Propo` variants); else the base family's Fedora package, which lacks the icons, together with `fonts-nerd-font-symbols`, which adds them; Nerd Fonts' own names for bases (`SauceCodePro`, `BlexMono`, `CaskaydiaCove`, ...) are mapped back; a base Fedora does not have gets DejaVu Sans Mono.

An old name of a family Fedora packages under a new one gets the new name: `Source Sans Pro` is now `Source Sans 3` (adobe-source-sans-pro-fonts). Installed, that package answers the old name with the new family, which is not the family named, so the advice is to install it and name the new family.

A name written as an Xft pattern (`xft:Fira Code:pixelsize=12`, `Fira Code-12`) is looked up on an rpm system by the family it starts with: a leading `xft:`, everything from the first `:` on, a trailing `-<size>` and a trailing `;` are left out. This lookup is all it changes: the family the finding reports and asks fontconfig about is the one read above.

Packages rpm's database lists as installed are left out of the advice. When the package that has the family, or the font to name instead, is already installed, the advice says so and only which family to name: `BitstreamVeraSansMono Nerd Font` with fonts-nerd-font-bitstreamverasansmono installed (Regolith's desktop pulls it in) gets "write BitstromWera Nerd Font in its place", without a `dnf install`.

The advice on a dpkg system is unchanged by the Fedora tables, the Xft lookup and the installed packages.

| Family | Package |
|---|---|
| `BitstromWera Nerd Font`, `BitstromWera Nerd Font Mono` | `fonts-nerd-font-bitstreamverasansmono` |
| `Symbols Nerd Font`, `Symbols Nerd Font Mono` | `fonts-nerd-font-symbols` |
| `Bitstream Vera Sans`, `Bitstream Vera Sans Mono`, `Bitstream Vera Serif` | `ttf-bitstream-vera` |
| `Hack` | `fonts-hack` |
| `FontAwesome` | `fonts-font-awesome` |
| `Cousine Nerd Font`, `Cousine Nerd Font Mono` | `fonts-nerd-font-cousine` |
| `DejaVuSansM Nerd Font`, `DejaVuSansM Nerd Font Mono` | `fonts-nerd-font-dejavusansmono` |
| `Hack Nerd Font`, `Hack Nerd Font Mono` | `fonts-nerd-font-hack` |
| `MesloLGL`, `MesloLGM`, `MesloLGS` and their `DZ` variants, each as `… Nerd Font` and `… Nerd Font Mono` | `fonts-nerd-font-meslo` |
| `Mononoki Nerd Font`, `Mononoki Nerd Font Mono` | `fonts-nerd-font-mononoki` |
| `RobotoMono Nerd Font`, `RobotoMono Nerd Font Mono` | `fonts-nerd-font-robotomono` |
| `SauceCodePro Nerd Font`, `SauceCodePro Nerd Font Mono` | `fonts-nerd-font-sourcecodepro` |

## Sources

- https://github.com/regolith-linux/regolith-look-extra/issues/10
- https://github.com/regolith-linux/remontoire/issues/16
- https://github.com/regolith-linux/regolith-st/issues/7
