//! Keyfiles as GLib reads them for override files, session files and
//! gnome-session files.
//!
//! - A line is first stripped of leading blanks; an empty line or one that
//!   then starts with `#` is a comment. Nothing else is: a `;` line is a
//!   syntax error.
//! - `[name]` starts a group; blanks and tabs may follow the `]`. A group
//!   name may not be empty or hold `[`, `]` or control characters.
//! - `key=value`: the key loses trailing blanks and the value leading
//!   ones. Keys may not be empty, start or end with a space or hold `]`;
//!   a key with `[` is a localized key (`name[locale]`).
//! - A key before the first group, or any other line, is a syntax error,
//!   and a syntax error rejects the whole file.
//! - `\r\n` line ends count as `\n`. Values are kept verbatim: no escape is
//!   processed.
//! - A repeated group adds to the first one; a repeated key replaces the
//!   earlier value.

use std::collections::BTreeMap;

/// One value of a keyfile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The value text, verbatim.
    pub value: String,
    /// The 1-based line of the `key=` line that set it last.
    pub line: u32,
}

/// The groups of a keyfile, each a map of keys to their last value.
pub type Groups = BTreeMap<String, BTreeMap<String, Entry>>;

/// Parses a keyfile; `None` when it has a syntax error.
pub fn parse(text: &str) -> Option<Groups> {
    parse_with(text, |group: &mut BTreeMap<_, _>, key, entry| {
        group.insert(key, entry);
    })
}

/// A keyfile's groups with every assignment in file order.
pub type GroupEntries = BTreeMap<String, Vec<(String, Entry)>>;

/// Parses a keyfile and keeps every assignment in its group's file order.
pub fn parse_entries(text: &str) -> Option<GroupEntries> {
    parse_with(text, |group: &mut Vec<_>, key, entry| {
        group.push((key, entry))
    })
}

fn parse_with<T: Default>(
    text: &str,
    insert: impl Fn(&mut T, String, Entry),
) -> Option<BTreeMap<String, T>> {
    let mut groups: BTreeMap<String, T> = BTreeMap::new();
    let mut current: Option<String> = None;
    for (index, raw) in text.split('\n').enumerate() {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let line = raw.trim_start_matches(|c: char| c.is_ascii_whitespace());
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = group_name(line) {
            if name.is_empty() || name.chars().any(|c| c == '[' || c == ']' || c.is_control()) {
                return None;
            }
            groups.entry(name.to_owned()).or_default();
            current = Some(name.to_owned());
            continue;
        }
        let eq = line.find('=')?;
        if eq == 0 {
            return None;
        }
        let key = line[..eq].trim_end_matches(|c: char| c.is_ascii_whitespace());
        let value = line[eq + 1..].trim_start_matches(|c: char| c.is_ascii_whitespace());
        if !valid_key(key) {
            return None;
        }
        let group = current.as_ref()?;
        insert(
            groups.get_mut(group).expect("current group"),
            key.to_owned(),
            Entry {
                value: value.to_owned(),
                line: index as u32 + 1,
            },
        );
    }
    Some(groups)
}

/// The name of a group line: `[name]` with only blanks or tabs after it.
fn group_name(line: &str) -> Option<&str> {
    let rest = line.strip_prefix('[')?;
    let close = rest.find(']')?;
    rest[close + 1..]
        .chars()
        .all(|c| c == ' ' || c == '\t')
        .then_some(&rest[..close])
}

fn valid_key(key: &str) -> bool {
    let base_end = key.find(['[', ']']).unwrap_or(key.len());
    let base = &key[..base_end];
    if base.is_empty() || base.starts_with(' ') || base.ends_with(' ') {
        return false;
    }
    match key[base_end..].chars().next() {
        None => true,
        Some('[') => {
            let locale = &key[base_end + 1..];
            locale.ends_with(']')
                && !locale[..locale.len() - 1].is_empty()
                && !locale[..locale.len() - 1].contains(['[', ']'])
        }
        Some(_) => false,
    }
}

/// Whether a key is a localized key such as `name[de]`.
pub fn is_localized(key: &str) -> bool {
    key.contains('[')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_keys_comments_and_lines() {
        let text =
            "# c\n[a]\n  # indented comment\n  k  =   'v'   \nk2=x\\ny\n[b] \t\nz=1\n[a]\nk=2\r\n";
        let groups = parse(text).unwrap();
        assert_eq!(groups["a"]["k"].value, "2");
        assert_eq!(groups["a"]["k"].line, 9);
        assert_eq!(groups["a"]["k2"].value, "x\\ny");
        assert_eq!(groups["b"]["z"].value, "1");
        let entries = parse_entries(text).unwrap();
        assert_eq!(
            entries["a"]
                .iter()
                .map(|(key, entry)| (key.as_str(), entry.value.as_str(), entry.line))
                .collect::<Vec<_>>(),
            [("k", "'v'   ", 4), ("k2", "x\\ny", 5), ("k", "2", 9)]
        );
    }

    #[test]
    fn syntax_errors_reject_the_file() {
        for bad in [
            "[a]\n; c\n",
            "k=v\n[a]\n",
            "[a]\nnonsense\n",
            "[]\nk=v\n",
            "[a]\n=v\n",
            "[a] x\n",
            "[a]\nk]=v\n",
        ] {
            assert!(parse(bad).is_none(), "{bad:?}");
        }
        assert!(parse("[a]\nov 2=x\nk[de]=y\n").is_some());
        // A key name may not be empty, nor begin or end with a space, as
        // in GLib's key files.
        for bad in ["[a]\n[de]=y\n", "[a]\nk [de]=y\n"] {
            assert!(parse(bad).is_none(), "{bad:?}");
        }
    }
}
