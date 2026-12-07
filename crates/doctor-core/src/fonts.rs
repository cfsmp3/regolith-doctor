//! Font names as the bar, the looks and the toolkits write them, and as
//! fontconfig compares them.
//!
//! A configuration names a font as a Pango font description
//! (`pango:Source Code Pro Medium 13`), which fontconfig cannot read: asked
//! for `DejaVu Sans Mono 12` it looks for a family of that whole name and
//! falls back to another font. [`families`] reads a description the way
//! Pango does, from the end: a trailing `#` feature list and `@` variation
//! list, then a size, then the style, variant, weight, stretch and gravity
//! words, leaving the comma-separated family list.

/// The style, variant, weight, stretch and gravity words a description may
/// end with, written with dashes; matching ignores case and dashes.
const STYLE_WORDS: &[&str] = &[
    // styles
    "normal",
    "roman",
    "oblique",
    "italic",
    // variants
    "small-caps",
    "all-small-caps",
    "petite-caps",
    "all-petite-caps",
    "unicase",
    "title-caps",
    // weights
    "thin",
    "ultra-light",
    "extra-light",
    "light",
    "semi-light",
    "demi-light",
    "book",
    "regular",
    "medium",
    "semi-bold",
    "demi-bold",
    "bold",
    "ultra-bold",
    "extra-bold",
    "black",
    "heavy",
    "ultra-heavy",
    "extra-heavy",
    "ultra-black",
    "extra-black",
    // stretches
    "ultra-condensed",
    "extra-condensed",
    "condensed",
    "semi-condensed",
    "semi-expanded",
    "expanded",
    "extra-expanded",
    "ultra-expanded",
    // gravities
    "not-rotated",
    "south",
    "upside-down",
    "north",
    "rotated-left",
    "east",
    "rotated-right",
    "west",
];

/// The generic family names, which always resolve to some font.
pub const GENERIC_FAMILIES: [&str; 6] = [
    "sans",
    "sans-serif",
    "serif",
    "monospace",
    "mono",
    "system-ui",
];

/// A word without dashes, in lower case.
fn folded(word: &str) -> String {
    word.chars()
        .filter(|&c| c != '-')
        .flat_map(char::to_lowercase)
        .collect()
}

/// Whether Pango reads a word as a style, variant, weight, stretch or
/// gravity.
pub fn is_style_word(word: &str) -> bool {
    let word = folded(word);
    STYLE_WORDS.iter().any(|w| folded(w) == word)
}

/// Whether Pango reads a word as a size: a non-negative number, optionally
/// followed by `px`.
fn is_size(word: &str) -> bool {
    let number = word.strip_suffix("px").unwrap_or(word);
    number
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_digit() || b == b'.')
        && number.parse::<f64>().is_ok_and(|n| n >= 0.0)
}

/// The value with a leading `pango:` removed; `None` for an X core font
/// name (one starting with `-`), which is no Pango description.
pub fn description(value: &str) -> Option<&str> {
    let value = value.trim();
    let value = value.strip_prefix("pango:").unwrap_or(value).trim();
    (!value.starts_with('-')).then_some(value)
}

/// Whether Pango separates words with this character.
fn is_separator(c: char) -> bool {
    c.is_whitespace() || c == ','
}

/// The text before the last word, separators trimmed, and the last word.
fn last_word(text: &str) -> Option<(&str, &str)> {
    let start = text
        .char_indices()
        .rev()
        .find(|&(_, c)| is_separator(c))
        .map_or(0, |(at, c)| at + c.len_utf8());
    let word = &text[start..];
    (!word.is_empty()).then(|| (text[..start].trim_end_matches(is_separator), word))
}

/// The family names of a Pango font description, in order.
pub fn families(description: &str) -> Vec<String> {
    let mut rest = description.trim_end_matches(is_separator);
    let trailing: [fn(&str) -> bool; 3] = [|w| w.starts_with('#'), |w| w.starts_with('@'), is_size];
    for wanted in trailing {
        if let Some((before, word)) = last_word(rest) {
            if wanted(word) {
                rest = before;
            }
        }
    }
    while let Some((before, word)) = last_word(rest) {
        if !is_style_word(word) {
            break;
        }
        rest = before;
    }
    rest.split(',')
        .map(str::trim)
        .filter(|f| !f.is_empty())
        .map(str::to_owned)
        .collect()
}

/// A family name as fontconfig compares it: without case and blanks.
pub fn fold_family(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Whether a family is one of the generic names.
pub fn is_generic(family: &str) -> bool {
    let family = fold_family(family);
    GENERIC_FAMILIES.iter().any(|g| fold_family(g) == family)
}

/// A family name as an `fc-match` pattern: the characters fontconfig's
/// pattern syntax gives a meaning (`\`, `-`, `:`, `,`) escaped.
pub fn pattern(family: &str) -> String {
    let mut out = String::with_capacity(family.len());
    for c in family.chars() {
        if matches!(c, '\\' | '-' | ':' | ',') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The `fc-match` format that prints the matched font's family list.
pub const FAMILY_FORMAT: &str = "%{family}\n";

/// The family list `fc-match -f '%{family}\n'` printed: the names are
/// separated by commas, a comma inside a name escaped with `\`.
pub fn answer_families(output: &str) -> Vec<String> {
    let line = output.lines().next().unwrap_or_default();
    let mut names = Vec::new();
    let mut current = String::new();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => current.extend(chars.next()),
            ',' => names.push(std::mem::take(&mut current)),
            c => current.push(c),
        }
    }
    names.push(current);
    names.retain(|n| !n.is_empty());
    names
}

/// Whether `family` is among the families fontconfig answered.
pub fn answered(family: &str, answer: &[String]) -> bool {
    let wanted = fold_family(family);
    answer.iter().any(|f| fold_family(f) == wanted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptions_read_as_pango_reads_them() {
        let cases: &[(&str, &[&str])] = &[
            ("Source Code Pro Medium 13", &["Source Code Pro"]),
            ("DejaVu Sans Mono Book 10", &["DejaVu Sans Mono"]),
            ("Ubuntu Semi-Condensed 11", &["Ubuntu"]),
            ("Sans 11 @wght=200", &["Sans"]),
            (
                "DejaVu Sans Mono @wght=700 12",
                &["DejaVu Sans Mono @wght=700"],
            ),
            ("Sans @wght=200", &["Sans"]),
            ("Hack, DejaVu Sans 10", &["Hack", "DejaVu Sans"]),
            ("Foo 14px", &["Foo"]),
            ("Foo 10.5", &["Foo"]),
            ("Foo 12pt", &["Foo 12pt"]),
            ("Foo Bold Italic 12", &["Foo"]),
            ("Foo 12 Bold", &["Foo 12"]),
            ("Foo Bar,Bold 12", &["Foo Bar"]),
            ("Foo 12 @wght=200 #liga=0", &["Foo"]),
            ("Foo Small-Caps smallcaps ultra-light 9", &["Foo"]),
            ("Foo Bar auto 12", &["Foo Bar auto"]),
            ("Foo Black 12", &["Foo"]),
            ("Foo Roman 12", &["Foo"]),
            ("Inter Extra-Black 12", &["Inter"]),
            ("Foo DemiBold All-Small-Caps 12", &["Foo"]),
            ("Foo extralight Petite-Caps unicase title-caps 12", &["Foo"]),
            ("Foo SemiBold 12", &["Foo"]),
            (
                "Foo Retina Display Variable Term Emoji 12",
                &["Foo Retina Display Variable Term Emoji"],
            ),
            ("Foo -12", &["Foo -12"]),
            ("Bold 12", &[]),
            ("BitstromWera Nerd Font 12", &["BitstromWera Nerd Font"]),
        ];
        for (text, expected) in cases {
            assert_eq!(families(text), *expected, "{text}");
        }
    }

    #[test]
    fn an_empty_description_has_no_family() {
        assert!(families("").is_empty());
        assert!(families(" , ").is_empty());
    }

    #[test]
    fn pango_prefix_and_core_names() {
        assert_eq!(description("pango:Hack 10"), Some("Hack 10"));
        assert_eq!(description(" Hack 10 "), Some("Hack 10"));
        assert_eq!(description("-misc-fixed-medium-r-normal--13-*"), None);
        assert_eq!(description("pango:-misc-fixed"), None);
    }

    #[test]
    fn fontconfig_comparison_ignores_case_and_blanks() {
        let answer = answer_families("DejaVu Sans Mono,DejaVu Sans Mono Book\n");
        assert_eq!(answer, ["DejaVu Sans Mono", "DejaVu Sans Mono Book"]);
        assert!(answered("dejavusansmono", &answer));
        assert!(answered("DejaVu  Sans   Mono", &answer));
        assert!(!answered("DejaVu Sans", &answer));
        assert_eq!(answer_families("A\\,B,C"), ["A,B", "C"]);
    }

    #[test]
    fn generic_names_and_patterns() {
        for g in [
            "sans",
            "Sans-Serif",
            "serif",
            "Monospace",
            "mono",
            "system-ui",
        ] {
            assert!(is_generic(g), "{g}");
        }
        assert!(!is_generic("emoji"));
        assert_eq!(pattern("Foo-Bar:baz,qux\\"), "Foo\\-Bar\\:baz\\,qux\\\\");
    }
}
