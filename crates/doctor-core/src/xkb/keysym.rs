//! Keysym names and values, as libxkbcommon resolves them: the names of the
//! X keysym headers (`keysymdef.h` and `XF86keysym.h`, plus the vendor
//! headers libxkbcommon also reads, compiled in from `data/keysyms.txt`),
//! `Unnnn` and `U+nnnn` Unicode forms and `0x…` hexadecimal values.

use std::collections::HashMap;
use std::sync::LazyLock;

const KEYSYMS: &str = include_str!("../../../../data/keysyms.txt");

/// `NoSymbol`.
pub const NO_SYMBOL: u32 = 0;
/// `VoidSymbol`.
pub const VOID_SYMBOL: u32 = 0x00ff_ffff;

/// The table in file order: names and values.
fn table() -> &'static [(&'static str, u32)] {
    static TABLE: LazyLock<Vec<(&'static str, u32)>> = LazyLock::new(|| {
        KEYSYMS
            .lines()
            .filter(|l| !l.starts_with('#') && !l.is_empty())
            .filter_map(|l| {
                let (name, value) = l.split_once(' ')?;
                let value = u32::from_str_radix(value.strip_prefix("0x")?, 16).ok()?;
                Some((name, value))
            })
            .collect()
    });
    &TABLE
}

fn by_name() -> &'static HashMap<&'static str, u32> {
    static MAP: LazyLock<HashMap<&'static str, u32>> =
        LazyLock::new(|| table().iter().copied().collect());
    &MAP
}

fn by_lower_name() -> &'static HashMap<String, Vec<u32>> {
    static MAP: LazyLock<HashMap<String, Vec<u32>>> = LazyLock::new(|| {
        let mut map: HashMap<String, Vec<u32>> = HashMap::new();
        for (name, value) in table() {
            let list = map.entry(name.to_ascii_lowercase()).or_default();
            if !list.contains(value) {
                list.push(*value);
            }
        }
        map
    });
    &MAP
}

/// The keysym of a Unicode code point written in hexadecimal, as
/// libxkbcommon maps `Unnnn`: control characters have none, Latin-1
/// characters are their own keysym, anything else is `0x01000000` plus
/// the code point.
fn unicode(hex: &str) -> Option<u32> {
    if hex.is_empty() || hex.len() > 8 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let code = u32::from_str_radix(hex, 16).ok()?;
    match code {
        0..=0x1f | 0x7f..=0x9f => None,
        0x20..=0xff => Some(code),
        0x100..=0x10_ffff => Some(code | 0x0100_0000),
        _ => None,
    }
}

/// The keysym of a name, matched exactly; `None` for an unknown name.
pub fn from_name(name: &str) -> Option<u32> {
    if let Some(&value) = by_name().get(name) {
        return Some(value);
    }
    if let Some(hex) = name.strip_prefix("U+").or_else(|| name.strip_prefix('U')) {
        return unicode(hex);
    }
    if let Some(hex) = name.strip_prefix("0x") {
        if !hex.is_empty() && hex.len() <= 8 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return u32::from_str_radix(hex, 16).ok();
        }
    }
    None
}

/// The keysym of a name in any letter case, as sway looks binding keys up:
/// among the names equal but for case, the lower-case keysym (`A` gives
/// `a`).
pub fn from_name_case_insensitive(name: &str) -> Option<u32> {
    if let Some(value) = from_name_lower_variant(name) {
        return Some(value);
    }
    let lower = name.to_ascii_lowercase();
    if let Some(hex) = lower.strip_prefix("u+").or_else(|| lower.strip_prefix('u')) {
        return unicode(hex);
    }
    if let Some(hex) = lower.strip_prefix("0x") {
        return from_name(&format!("0x{hex}"));
    }
    None
}

/// Among the names equal to `name` but for case, the lower-case keysym, or
/// the first one in table order when none is lower case.
fn from_name_lower_variant(name: &str) -> Option<u32> {
    let list = by_lower_name().get(&name.to_ascii_lowercase())?;
    list.iter()
        .copied()
        .find(|&v| is_lower(v))
        .or_else(|| list.first().copied())
}

/// The character of a keysym that stands for one.
fn character(keysym: u32) -> Option<char> {
    match keysym {
        0x20..=0x7e | 0xa0..=0xff => char::from_u32(keysym),
        0x0100_0100..=0x0110_ffff => char::from_u32(keysym - 0x0100_0000),
        _ => None,
    }
}

fn is_lower(keysym: u32) -> bool {
    character(keysym).is_some_and(|c| c.is_lowercase())
}

/// Whether a keysym is on the keypad (`KP_*`).
pub fn is_keypad(keysym: u32) -> bool {
    (0xff80..=0xffbd).contains(&keysym)
}

/// A name of a keysym: the first in the headers' order, else `U` with the
/// code point, else the value in hexadecimal.
pub fn name(keysym: u32) -> String {
    if let Some((name, _)) = table().iter().find(|(_, v)| *v == keysym) {
        return (*name).to_owned();
    }
    if (0x0100_0100..=0x0110_ffff).contains(&keysym) {
        return format!("U{:04X}", keysym - 0x0100_0000);
    }
    format!("0x{keysym:08x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_resolve_like_libxkbcommon() {
        assert_eq!(from_name("a"), Some(0x61));
        assert_eq!(from_name("A"), Some(0x41));
        assert_eq!(from_name("Prior"), Some(0xff55));
        assert_eq!(from_name("Page_Up"), Some(0xff55));
        assert_eq!(from_name("XF86AudioMute"), Some(0x1008_ff12));
        assert_eq!(from_name("U20AC"), Some(0x0100_20ac));
        assert_eq!(from_name("U+20AC"), Some(0x0100_20ac));
        assert_eq!(from_name("U00E9"), Some(0xe9));
        assert_eq!(from_name("U0001"), None);
        assert_eq!(from_name("0x61"), Some(0x61));
        assert_eq!(from_name("return"), None);
        assert_eq!(from_name("NoSuchKey"), None);
    }

    #[test]
    fn case_insensitive_lookups_prefer_lower_case() {
        assert_eq!(from_name_case_insensitive("A"), Some(0x61));
        assert_eq!(from_name_case_insensitive("a"), Some(0x61));
        assert_eq!(from_name_case_insensitive("return"), Some(0xff0d));
        assert_eq!(from_name_case_insensitive("EACUTE"), Some(0xe9));
        assert_eq!(
            from_name_case_insensitive("xf86audiomute"),
            Some(0x1008_ff12)
        );
        assert_eq!(name(0xff55), "Prior");
    }

    #[test]
    fn malformed_unicode_and_hexadecimal_names_are_unknown() {
        // `U` alone is the keysym of the letter.
        assert_eq!(from_name("U"), Some(0x55));
        assert_eq!(from_name("Uzz"), None);
        assert_eq!(from_name("U110000"), None);
        assert_eq!(from_name("U123456789"), None);
        assert_eq!(from_name("0x"), None);
        assert_eq!(from_name("0xzz"), None);
        assert_eq!(from_name("0x123456789"), None);
    }

    #[test]
    fn case_insensitive_lookups_of_unicode_hexadecimal_and_unknown_names() {
        assert_eq!(from_name_case_insensitive("u+20ac"), Some(0x0100_20ac));
        assert_eq!(from_name_case_insensitive("u20AC"), Some(0x0100_20ac));
        assert_eq!(from_name_case_insensitive("0X61"), Some(0x61));
        assert_eq!(from_name_case_insensitive("nosuchkey"), None);
        // Among Armenian_AYB and Armenian_ayb, the lower-case one.
        assert_eq!(
            from_name_case_insensitive("ARMENIAN_AYB"),
            Some(0x0100_0561)
        );
    }

    #[test]
    fn keysyms_without_a_name_are_written_as_code_points_or_values() {
        assert_eq!(name(0x0101_f600), "U1F600");
        assert_eq!(name(0x1234_5678), "0x12345678");
        assert!(is_keypad(0xff8d) && !is_keypad(0xff0d));
    }
}
