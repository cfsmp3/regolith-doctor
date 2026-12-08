//! The text format of XKB keycodes and symbols files: tokens, sections,
//! statements and include strings.

/// A token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Token {
    /// A name: letters, digits and `_`, not starting with a digit.
    Ident(String),
    /// A double-quoted string, escapes resolved.
    Str(String),
    /// A key name, `<…>`, without the brackets.
    Key(String),
    /// A decimal or `0x` hexadecimal integer.
    Int(i64),
    /// Any other character.
    Punct(char),
}

/// Splits a file into tokens. `//`, `#` and `/* … */` comments are
/// skipped.
pub(crate) fn tokens(text: &str) -> Vec<Token> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        match c {
            b' ' | b'\t' | b'\r' | b'\n' => i += 1,
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'#' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i < bytes.len() && !(bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/')) {
                    i += 1;
                }
                i += 2;
            }
            b'"' => {
                let mut s = Vec::new();
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    if bytes[i] == b'\\' && i + 1 < bytes.len() {
                        i += 1;
                        s.push(match bytes[i] {
                            b'n' => b'\n',
                            b't' => b'\t',
                            other => other,
                        });
                    } else {
                        s.push(bytes[i]);
                    }
                    i += 1;
                }
                i += 1;
                out.push(Token::Str(String::from_utf8_lossy(&s).into_owned()));
            }
            b'<' => {
                let start = i + 1;
                let end = bytes[start..]
                    .iter()
                    .position(|&b| b == b'>' || b == b'\n')
                    .map_or(bytes.len(), |p| start + p);
                out.push(Token::Key(
                    String::from_utf8_lossy(&bytes[start..end]).into_owned(),
                ));
                i = end + 1;
            }
            b'0'..=b'9' => {
                let start = i;
                if c == b'0' && matches!(bytes.get(i + 1), Some(b'x' | b'X')) {
                    i += 2;
                    while i < bytes.len() && bytes[i].is_ascii_hexdigit() {
                        i += 1;
                    }
                    let value = i64::from_str_radix(&text[start + 2..i], 16).unwrap_or(-1);
                    out.push(Token::Int(value));
                } else {
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                    out.push(Token::Int(text[start..i].parse().unwrap_or(-1)));
                }
            }
            c if c.is_ascii_alphabetic() || c == b'_' => {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                out.push(Token::Ident(text[start..i].to_owned()));
            }
            _ => {
                let ch = text[i..].chars().next().unwrap_or('?');
                out.push(Token::Punct(ch));
                i += ch.len_utf8();
            }
        }
    }
    out
}

/// One `xkb_<kind> "name" { … };` section of a file.
#[derive(Debug, Clone)]
pub(crate) struct Section {
    /// Its name; empty when it has none.
    pub name: String,
    /// Whether it carries the `default` flag.
    pub default: bool,
    /// The tokens of its body.
    pub body: Vec<Token>,
}

/// The sections of `kind` (`xkb_symbols`, `xkb_keycodes`) in a file.
pub(crate) fn sections(tokens: &[Token], kind: &str) -> Vec<Section> {
    let mut out = Vec::new();
    let mut i = 0;
    let mut flags_start = 0;
    while i < tokens.len() {
        match &tokens[i] {
            Token::Ident(word) if word == kind => {
                let default = tokens[flags_start..i]
                    .iter()
                    .any(|t| matches!(t, Token::Ident(f) if f == "default"));
                i += 1;
                let name = match tokens.get(i) {
                    Some(Token::Str(name)) => {
                        i += 1;
                        name.clone()
                    }
                    _ => String::new(),
                };
                if tokens.get(i) != Some(&Token::Punct('{')) {
                    flags_start = i;
                    continue;
                }
                let start = i + 1;
                let end = matching(tokens, i);
                out.push(Section {
                    name,
                    default,
                    body: tokens[start..end.min(tokens.len())].to_vec(),
                });
                i = end + 1;
                while tokens.get(i) == Some(&Token::Punct(';')) {
                    i += 1;
                }
                flags_start = i;
            }
            Token::Ident(_) => i += 1,
            _ => {
                i += 1;
                flags_start = i;
            }
        }
    }
    out
}

/// The index of the bracket closing the one at `open`, or the length.
pub(crate) fn matching(tokens: &[Token], open: usize) -> usize {
    let mut depth = 0usize;
    for (i, token) in tokens.iter().enumerate().skip(open) {
        match token {
            Token::Punct('{' | '[' | '(') => depth += 1,
            Token::Punct('}' | ']' | ')') => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return i;
                }
            }
            _ => {}
        }
    }
    tokens.len()
}

/// How included or later definitions combine with earlier ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Merge {
    /// No mode given: like `override` for keys.
    Default,
    /// `augment`, `|`: only what is not defined yet.
    Augment,
    /// `override`, `+`: replaces what is defined.
    Override,
    /// `replace`: replaces whole keys.
    Replace,
}

/// A statement of a section body.
#[derive(Debug, Clone)]
pub(crate) enum Statement {
    /// `include`, `augment`, `override` or `replace` with a string.
    Include(Merge, String),
    /// Anything else: its merge prefix and tokens, without the `;`.
    Other(Merge, Vec<Token>),
}

fn merge_word(word: &str) -> Option<Merge> {
    match word {
        "include" => Some(Merge::Default),
        "augment" => Some(Merge::Augment),
        "override" => Some(Merge::Override),
        "replace" => Some(Merge::Replace),
        _ => None,
    }
}

/// Splits a body into statements.
pub(crate) fn statements(body: &[Token]) -> Vec<Statement> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < body.len() {
        if body[i] == Token::Punct(';') {
            i += 1;
            continue;
        }
        let mut merge = Merge::Default;
        if let Token::Ident(word) = &body[i] {
            if let Some(m) = merge_word(word) {
                match body.get(i + 1) {
                    Some(Token::Str(target)) => {
                        out.push(Statement::Include(m, target.clone()));
                        i += 2;
                        continue;
                    }
                    Some(Token::Ident(_)) => {
                        merge = m;
                        i += 1;
                    }
                    _ => {}
                }
            }
        }
        let start = i;
        while i < body.len() && body[i] != Token::Punct(';') {
            if matches!(body[i], Token::Punct('{' | '[' | '(')) {
                i = matching(body, i);
            }
            i += 1;
        }
        out.push(Statement::Other(
            merge,
            body[start..i.min(body.len())].to_vec(),
        ));
        i += 1;
    }
    out
}

/// One file of an include string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Include {
    /// How it combines with what comes before.
    pub merge: Merge,
    /// The file, relative to the component's folder.
    pub file: String,
    /// The section; `None` for the default one.
    pub section: Option<String>,
    /// The group of `:N`, 1-based.
    pub group: Option<usize>,
}

/// Parses an include string such as `pc+us+de(nodeadkeys):2|inet(evdev)`.
/// The first file takes `first`; the others `+` (override) or `|`
/// (augment).
pub(crate) fn include_list(text: &str, first: Merge) -> Option<Vec<Include>> {
    let mut out = Vec::new();
    let mut rest = text;
    let mut merge = first;
    loop {
        let end = rest.find(['+', '|']).unwrap_or(rest.len());
        let item = &rest[..end];
        if !item.is_empty() {
            let (item, group) = match item.rsplit_once(':') {
                Some((item, group)) => (item, Some(group.parse::<usize>().ok()?)),
                None => (item, None),
            };
            let (file, section) = match item.split_once('(') {
                Some((file, section)) => (file, Some(section.strip_suffix(')')?.to_owned())),
                None => (item, None),
            };
            if file.is_empty() {
                return None;
            }
            out.push(Include {
                merge,
                file: file.to_owned(),
                section,
                group,
            });
        }
        if end == rest.len() {
            break;
        }
        merge = if rest.as_bytes()[end] == b'+' {
            Merge::Override
        } else {
            Merge::Augment
        };
        rest = &rest[end + 1..];
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_split_into_sections_and_statements() {
        let text = "// c\ndefault partial alphanumeric_keys\nxkb_symbols \"basic\" {\n include \"latin\"\n name[Group1]=\"X\";\n key <AE01> {[ 1, exclam ]}; # c\n replace key <AE02> { [ 2 ] };\n};\nxkb_symbols \"other\" { key <TLDE> {[ 0x20ac ]}; };\n";
        let tokens = tokens(text);
        let sections = sections(&tokens, "xkb_symbols");
        assert_eq!(sections.len(), 2);
        assert!(sections[0].default && !sections[1].default);
        assert_eq!(sections[0].name, "basic");
        let statements = statements(&sections[0].body);
        assert_eq!(statements.len(), 4);
        assert!(matches!(&statements[0], Statement::Include(Merge::Default, f) if f == "latin"));
        assert!(
            matches!(&statements[3], Statement::Other(Merge::Replace, t) if t[0] == Token::Ident("key".into()))
        );
        assert_eq!(statements_of(&sections[1]), 1);
    }

    fn statements_of(section: &Section) -> usize {
        statements(&section.body).len()
    }

    #[test]
    fn include_strings_parse() {
        let list = include_list("pc+us+de(nodeadkeys):2|inet(evdev)", Merge::Default).unwrap();
        assert_eq!(list.len(), 4);
        assert_eq!(list[2].file, "de");
        assert_eq!(list[2].section.as_deref(), Some("nodeadkeys"));
        assert_eq!(list[2].group, Some(2));
        assert_eq!(list[3].merge, Merge::Augment);
        assert_eq!(list[0].merge, Merge::Default);
        let list = include_list("macintosh_vndr/apple(alukbd)", Merge::Default).unwrap();
        assert_eq!(list[0].file, "macintosh_vndr/apple");
    }

    #[test]
    fn block_comments_strings_numbers_and_other_characters_tokenize() {
        let t = tokens("/* a\n comment */ <AE01> \"a\\nb\\tc\\\"d\\q\" 0x1F 0x 12 é /* open");
        assert_eq!(
            t,
            [
                Token::Key("AE01".into()),
                Token::Str("a\nb\tc\"dq".into()),
                Token::Int(31),
                Token::Int(-1),
                Token::Int(12),
                Token::Punct('é'),
            ]
        );
    }

    #[test]
    fn sections_without_a_name_or_a_body_and_flags_cut_by_punctuation() {
        // A section with no name; a kind word not followed by a body (its
        // flags do not carry over); a flag cut off by a semicolon; an
        // unclosed last section running to the end.
        let t = tokens(
            "xkb_symbols { key <A> {[ a ]}; };\ndefault xkb_symbols \"x\";\ndefault ; xkb_symbols \"y\" { };\nxkb_symbols \"z\" { key <B> {[ b ]",
        );
        let found = sections(&t, "xkb_symbols");
        let names: Vec<(&str, bool)> = found.iter().map(|s| (s.name.as_str(), s.default)).collect();
        assert_eq!(names, [("", false), ("y", false), ("z", false)]);
        assert_eq!(found[2].body.len(), 6);
        assert_eq!(matching(&t, t.len() - 7), t.len());
    }

    #[test]
    fn statements_take_every_merge_word_and_skip_empty_ones() {
        let t = tokens(
            ";; augment \"a\" override \"b\" replace \"c\" override key <A> {[ a ]}; augment key <B> {[ b ]}; include ; key <C> {[ c ]}",
        );
        let found = statements(&t);
        let merges: Vec<Merge> = found
            .iter()
            .map(|s| match s {
                Statement::Include(m, _) | Statement::Other(m, _) => *m,
            })
            .collect();
        assert_eq!(
            merges,
            [
                Merge::Augment,
                Merge::Override,
                Merge::Replace,
                Merge::Override,
                Merge::Augment,
                Merge::Default,
                Merge::Default,
            ]
        );
        // `include` without a string is a statement of its own.
        assert!(
            matches!(&found[5], Statement::Other(_, t) if *t == [Token::Ident("include".into())])
        );
    }

    #[test]
    fn bad_include_strings_are_refused() {
        for text in ["(basic)", "us:x", "us(basic", "pc+:2"] {
            assert_eq!(include_list(text, Merge::Default), None, "{text}");
        }
        assert_eq!(include_list("", Merge::Default), Some(Vec::new()));
    }
}
