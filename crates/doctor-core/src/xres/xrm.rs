//! The X resource manager's matching, as the i3 session looks keys up.
//!
//! An entry's name is a pattern: components joined by tight (`.`) or
//! loose (`*`) bindings, where `*` stands for any number of components
//! and the component `?` for exactly one. A key (a plain dotted name) is
//! matched component by component against every entry, by name only, and
//! the best match wins under the resource manager's precedence rules,
//! applied level by level from the left:
//!
//! 1. an entry that matches the level with a component beats one that
//!    skips the level through a loose binding;
//! 2. a component that is the name beats `?`;
//! 3. a tight binding beats a loose one.
//!
//! The i3 session also reads values the way Xlib decodes them for
//! `xrescat`, which selects the look: [`xlib_value`].

/// One component of a pattern, with the binding before it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Component<'a> {
    loose: bool,
    /// `None` for `?`.
    name: Option<&'a [u8]>,
}

/// Splits an entry name into components, or `None` when it cannot match
/// anything (empty, or ending in a binding).
fn components(pattern: &[u8]) -> Option<Vec<Component<'_>>> {
    let mut out = Vec::new();
    let mut loose = false;
    let mut start = 0;
    let mut i = 0;
    while i <= pattern.len() {
        let at_binding = i < pattern.len() && matches!(pattern[i], b'.' | b'*');
        if i == pattern.len() || at_binding {
            if i > start {
                let text = &pattern[start..i];
                out.push(Component {
                    loose,
                    name: (text != b"?").then_some(text),
                });
                loose = false;
            } else if i == pattern.len() {
                // A trailing binding, or nothing at all.
                return None;
            }
            if at_binding && pattern[i] == b'*' {
                loose = true;
            }
            start = i + 1;
        }
        i += 1;
    }
    (!out.is_empty()).then_some(out)
}

/// The best way `pattern` matches `key`: one score per level of the key,
/// higher is better; `None` when it does not match.
fn score(pattern: &[Component<'_>], key: &[&[u8]]) -> Option<Vec<u8>> {
    let (first, rest) = match pattern.split_first() {
        Some(split) => split,
        None => return key.is_empty().then(Vec::new),
    };
    let (level, deeper) = key.split_first()?;
    let mut best: Option<Vec<u8>> = None;
    let matches = first.name.is_none_or(|name| name == *level);
    if matches {
        if let Some(tail) = score(rest, deeper) {
            let here = match (first.name.is_some(), first.loose) {
                (true, false) => 6,
                (true, true) => 5,
                (false, false) => 2,
                (false, true) => 1,
            };
            let mut candidate = vec![here];
            candidate.extend(tail);
            best = Some(candidate);
        }
    }
    if first.loose {
        if let Some(tail) = score(pattern, deeper) {
            let mut candidate = vec![0];
            candidate.extend(tail);
            if best.as_ref().is_none_or(|b| candidate > *b) {
                best = Some(candidate);
            }
        }
    }
    best
}

/// The entry name among `names` that the resource manager returns for
/// `key`, if any.
pub fn best_match<'n>(names: impl IntoIterator<Item = &'n [u8]>, key: &[u8]) -> Option<&'n [u8]> {
    let levels: Vec<&[u8]> = key.split(|&b| b == b'.').collect();
    let mut best: Option<(Vec<u8>, &[u8])> = None;
    for name in names {
        let Some(pattern) = components(name) else {
            continue;
        };
        let Some(found) = score(&pattern, &levels) else {
            continue;
        };
        if best.as_ref().is_none_or(|(b, _)| found > *b) {
            best = Some((found, name));
        }
    }
    best.map(|(_, name)| name)
}

/// Whether `pattern` matches `key`.
pub fn matches(pattern: &[u8], key: &[u8]) -> bool {
    let levels: Vec<&[u8]> = key.split(|&b| b == b'.').collect();
    components(pattern).is_some_and(|p| score(&p, &levels).is_some())
}

/// Whether a name holds a loose binding or a `?` component.
pub fn is_pattern(name: &[u8]) -> bool {
    components(name).is_some_and(|p| p.iter().any(|c| c.loose || c.name.is_none()))
}

/// A stored value as Xlib hands it to `xrescat`, and as the look selection
/// in the i3 session then reads it: escapes decoded (`\\`, `\n`, three
/// octal digits; the backslash of any other escape dropped), one pair of
/// surrounding double quotes removed, the text cut at a NUL byte, and
/// trailing newlines removed as the shell's command substitution does.
pub fn xlib_value(stored: &[u8]) -> Vec<u8> {
    let mut decoded = Vec::with_capacity(stored.len());
    let mut i = 0;
    while i < stored.len() {
        let b = stored[i];
        if b == b'\\' && i + 1 < stored.len() {
            let next = stored[i + 1];
            let octal = stored
                .get(i + 1..i + 4)
                .filter(|d| d.iter().all(|c| (b'0'..=b'7').contains(c)));
            if let Some(digits) = octal {
                let value = digits.iter().fold(0u32, |v, d| v * 8 + u32::from(d - b'0'));
                decoded.push(value as u8);
                i += 4;
                continue;
            }
            decoded.push(if next == b'n' { b'\n' } else { next });
            i += 2;
            continue;
        }
        decoded.push(b);
        i += 1;
    }
    let mut value =
        if decoded.len() >= 2 && decoded[0] == b'"' && decoded[decoded.len() - 1] == b'"' {
            decoded[1..decoded.len() - 1].to_vec()
        } else if decoded == b"\"" {
            Vec::new()
        } else {
            decoded
        };
    if let Some(nul) = value.iter().position(|&b| b == 0) {
        value.truncate(nul);
    }
    while value.last() == Some(&b'\n') {
        value.pop();
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick<'a>(names: &[&'a str], key: &str) -> Option<&'a str> {
        best_match(names.iter().map(|n| n.as_bytes()), key.as_bytes())
            .map(|n| std::str::from_utf8(n).unwrap())
    }

    #[test]
    fn tight_names_beat_loose_patterns() {
        let names = ["wm*gaps.inner.size", "wm.gaps.inner.size", "*size"];
        assert_eq!(
            pick(&names, "wm.gaps.inner.size"),
            Some("wm.gaps.inner.size")
        );
        assert_eq!(
            pick(&names[..1], "wm.gaps.inner.size"),
            Some("wm*gaps.inner.size")
        );
        assert_eq!(pick(&["*size", "wm*size"], "wm.gaps.size"), Some("wm*size"));
        assert_eq!(pick(&["wm.?.q", "wm*q"], "wm.a.q"), Some("wm.?.q"));
        assert_eq!(pick(&["wm.?.q"], "wm.q"), None);
        assert_eq!(
            pick(&["*customization"], "customization"),
            Some("*customization")
        );
        assert_eq!(pick(&["Wm.cls"], "wm.cls"), None);
        assert_eq!(
            pick(&["regolith*look.path"], "regolith.look.path"),
            Some("regolith*look.path")
        );
        assert!(is_pattern(b"wm.?.q") && is_pattern(b"*x") && !is_pattern(b"wm.x"));
        assert!(!matches(b"wm.", b"wm"));
        assert!(matches(b"wm*x", b"wm.a.x") && !matches(b"wm*x", b"wm.a.y"));
        // A loose `?`, a name that matches nothing, and a match that
        // skipping a level does not beat.
        assert_eq!(pick(&["wm*?"], "wm.a.b"), Some("wm*?"));
        assert_eq!(pick(&["wm.", "wm.x"], "wm.x"), Some("wm.x"));
        assert_eq!(pick(&["*a*b"], "a.a.b"), Some("*a*b"));
    }

    #[test]
    fn values_as_xlib_reads_them() {
        assert_eq!(xlib_value(br#""\101bc\q\\x""#), b"Abcq\\x");
        assert_eq!(xlib_value(br"a\tb\\c\101d\nE"), b"atb\\cAd\nE");
        assert_eq!(xlib_value(br#"" /p ""#), b" /p ");
        assert_eq!(xlib_value(br#"""#), b"");
        assert_eq!(xlib_value(br#""a"#), b"\"a");
        assert_eq!(xlib_value(br"a\000b"), b"a");
        assert_eq!(xlib_value(br"a\n\n"), b"a");
    }
}
