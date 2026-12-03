//! Symbols files: the keysyms of each key, group by group, merged as
//! libxkbcommon merges them.
//!
//! - A section is chosen by name, or the one flagged `default` (else the
//!   first) when the name is omitted.
//! - `include`, `augment`, `override` and `replace` statements and the `+`
//!   (override) and `|` (augment) items of an include string merge whole
//!   files; `:N` puts the group 1 of every key of the file in group N.
//! - `key <NAME> { … }` takes bare `[ … ]` lists (each filling the next
//!   group without symbols), `symbols[GroupN]=[…]`, `type[GroupN]="…"` and
//!   `type="…"`; `key.type…` statements set the type of the keys after them.
//!   Actions, virtual modifiers, `modifier_map` and the like are parsed but
//!   discarded.
//! - Keys are merged by their real names: a key named by an alias of the
//!   keycodes component is the real key (libxkbcommon and xkbcomp resolve
//!   aliases before merging), so `<HZTG>` and `<TLDE>` are one key.
//! - Merging a key: `replace` takes the new key whole; otherwise each level
//!   of each group takes the new keysym when the old level is empty, or
//!   when the mode is not `augment`; an empty new level keeps the old one.
//!   Extra groups and levels are added.
//! - A level holding several keysyms keeps the first; `NoSymbol` is an empty
//!   level; a group whose type is `ONE_LEVEL` keeps one level.

use super::keycodes::Keycodes;
use super::parse::{Merge, Statement, Token, include_list, matching, statements};
use super::{Data, XkbError, keysym};

/// The most groups a key can have.
const MAX_GROUPS: usize = 4;

/// One group of a key.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Group {
    /// The keysym of each level; `None` for an empty level.
    pub levels: Vec<Option<u32>>,
    /// The explicit type, if any.
    pub kind: Option<String>,
}

impl Group {
    /// Whether the group has symbols or a type.
    pub fn defined(&self) -> bool {
        !self.levels.is_empty() || self.kind.is_some()
    }
}

/// A key of a symbols section.
#[derive(Debug, Clone)]
pub(crate) struct Key {
    /// The real key name (an alias of a real key resolved).
    pub name: String,
    merge: Merge,
    /// Its groups.
    pub groups: Vec<Group>,
    default_kind: Option<String>,
}

impl Key {
    /// The type of a group: its own, else the key's.
    pub fn kind(&self, group: usize) -> Option<&str> {
        self.groups
            .get(group)
            .and_then(|g| g.kind.as_deref())
            .or(self.default_kind.as_deref())
    }

    /// The number of groups: the last defined group, plus one.
    pub fn group_count(&self) -> usize {
        self.groups
            .iter()
            .rposition(Group::defined)
            .map_or(0, |i| i + 1)
    }
}

/// Keys being gathered.
#[derive(Debug, Clone, Default)]
pub(crate) struct Symbols {
    /// The keys, in the order they were first defined.
    pub keys: Vec<Key>,
}

impl Symbols {
    fn add(&mut self, key: Key) {
        match self.keys.iter_mut().find(|k| k.name == key.name) {
            Some(into) => merge_keys(into, key),
            None => self.keys.push(key),
        }
    }

    fn merge(&mut self, from: Symbols, merge: Merge) {
        for mut key in from.keys {
            if merge != Merge::Default {
                key.merge = merge;
            }
            self.add(key);
        }
    }
}

fn merge_keys(into: &mut Key, from: Key) {
    if from.merge == Merge::Replace {
        *into = from;
        return;
    }
    let clobber = from.merge != Merge::Augment;
    for (index, group) in from.groups.into_iter().enumerate() {
        match into.groups.get_mut(index) {
            Some(target) => merge_groups(target, group, clobber),
            None => into.groups.push(group),
        }
    }
    if from.default_kind.is_some() && (clobber || into.default_kind.is_none()) {
        into.default_kind = from.default_kind;
    }
}

fn merge_groups(into: &mut Group, from: Group, clobber: bool) {
    if from.kind.is_some() && (clobber || into.kind.is_none()) {
        into.kind = from.kind;
    }
    if from.levels.is_empty() {
        return;
    }
    if into.levels.is_empty() {
        into.levels = from.levels;
        return;
    }
    for (index, level) in from.levels.into_iter().enumerate() {
        match into.levels.get_mut(index) {
            Some(target) => {
                if level.is_some() && (target.is_none() || clobber) {
                    *target = level;
                }
            }
            None => into.levels.push(level),
        }
    }
}

/// The result of compiling a symbols component.
#[derive(Debug, Clone, Default)]
pub(crate) struct Compiled {
    /// The keys.
    pub keys: Vec<Key>,
    /// The files of the component that could not be read, with the group
    /// (0-based layout index) each stood for and why.
    pub failed: Vec<(usize, String)>,
}

/// Compiles a symbols component such as `pc+us+de:2+inet(evdev)`. A file
/// or section that cannot be found is left out and recorded in
/// [`Compiled::failed`] against its group.
pub(crate) fn compile(
    data: &mut Data<'_>,
    component: &str,
    keycodes: &Keycodes,
) -> Result<Compiled, XkbError> {
    let list = include_list(&without_bare_groups(component), Merge::Default)
        .ok_or_else(|| XkbError::Include(format!("bad symbols component {component}")))?;
    let mut included = Symbols::default();
    let mut failed = Vec::new();
    for item in list {
        let group = item.group.map(|g| g - 1);
        if group.is_some_and(|g| g >= MAX_GROUPS) {
            failed.push((
                0,
                format!("{} names a group past {MAX_GROUPS}", item.describe()),
            ));
            continue;
        }
        match file(
            data,
            keycodes,
            &item.file,
            item.section.as_deref(),
            group,
            0,
        ) {
            Ok(next) => included.merge(next, item.merge),
            Err(XkbError::Include(message)) => failed.push((group.unwrap_or(0), message)),
            Err(e) => return Err(e),
        }
    }
    Ok(Compiled {
        keys: included.keys,
        failed,
    })
}

/// The component without the bare `:N` items an empty layout name inside
/// the list leaves behind (`us,,fr` gives `pc+us+:2+fr:3`): they name no
/// file, and the empty layout gets an error of its own.
fn without_bare_groups(component: &str) -> String {
    let mut out = String::new();
    let mut rest = component;
    let mut separator = None;
    loop {
        let end = rest.find(['+', '|']).unwrap_or(rest.len());
        let item = &rest[..end];
        let bare = item
            .strip_prefix(':')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        if !bare {
            out.extend(separator);
            out.push_str(item);
        }
        if end == rest.len() {
            break;
        }
        separator = Some(char::from(rest.as_bytes()[end]));
        rest = &rest[end + 1..];
    }
    out
}

/// The keys of one section, as `include "file(section)"` brings them in.
fn file(
    data: &mut Data<'_>,
    keycodes: &Keycodes,
    file: &str,
    section: Option<&str>,
    explicit_group: Option<usize>,
    depth: usize,
) -> Result<Symbols, XkbError> {
    if depth > super::MAX_INCLUDE_DEPTH {
        return Err(XkbError::Include(format!(
            "symbols include {file} nests too deep"
        )));
    }
    let describe = match section {
        Some(s) => format!("{file}({s})"),
        None => file.to_owned(),
    };
    let section = data
        .section("symbols", "xkb_symbols", file, section)?
        .ok_or_else(|| XkbError::Include(format!("no symbols {describe}")))?;
    let mut info = Symbols::default();
    let mut defaults: Vec<(Option<usize>, String)> = Vec::new();
    for statement in statements(&section.body) {
        match statement {
            Statement::Include(merge, target) => {
                let list = include_list(&target, merge)
                    .ok_or_else(|| XkbError::Include(format!("bad symbols include {target}")))?;
                let mut included = Symbols::default();
                for item in list {
                    let group = match item.group {
                        Some(g) if (1..=MAX_GROUPS).contains(&g) => Some(g - 1),
                        _ => explicit_group,
                    };
                    let next = self::file(
                        data,
                        keycodes,
                        &item.file,
                        item.section.as_deref(),
                        group,
                        depth + 1,
                    )?;
                    included.merge(next, item.merge);
                }
                info.merge(included, merge);
            }
            Statement::Other(merge, tokens) => match tokens.first() {
                Some(Token::Ident(word)) if word.eq_ignore_ascii_case("key") => {
                    if let Some(Token::Key(name)) = tokens.get(1) {
                        let mut key = parse_key(keycodes.real_name(name), &tokens[2..], &defaults);
                        key.merge = merge;
                        set_explicit_group(&mut key, explicit_group);
                        info.add(key);
                    } else if tokens.get(1) == Some(&Token::Punct('.')) {
                        key_default(&tokens[2..], &mut defaults);
                    }
                }
                _ => {}
            },
        }
    }
    Ok(info)
}

/// `key.type[GroupN] = "X"` and `key.type = "X"`.
fn key_default(tokens: &[Token], defaults: &mut Vec<(Option<usize>, String)>) {
    let Some(Token::Ident(field)) = tokens.first() else {
        return;
    };
    if !field.eq_ignore_ascii_case("type") {
        return;
    }
    let (group, rest) = group_index(&tokens[1..]);
    if let [Token::Punct('='), Token::Str(kind), ..] = rest {
        defaults.retain(|(g, _)| *g != group);
        defaults.push((group, kind.clone()));
    }
}

/// `[GroupN]` or `[N]` at the start of `tokens`: the 0-based group and the
/// tokens after it.
fn group_index(tokens: &[Token]) -> (Option<usize>, &[Token]) {
    if tokens.first() != Some(&Token::Punct('[')) {
        return (None, tokens);
    }
    let close = matching(tokens, 0);
    let group = match tokens.get(1) {
        Some(Token::Ident(g)) => g
            .to_ascii_lowercase()
            .strip_prefix("group")
            .and_then(|n| n.parse::<usize>().ok()),
        Some(Token::Int(n)) => usize::try_from(*n).ok(),
        _ => None,
    };
    (
        group
            .filter(|g| (1..=MAX_GROUPS).contains(g))
            .map(|g| g - 1),
        tokens.get(close + 1..).unwrap_or_default(),
    )
}

/// The body of `key <NAME> { … }`.
fn parse_key(name: &str, tokens: &[Token], defaults: &[(Option<usize>, String)]) -> Key {
    let mut key = Key {
        name: name.to_owned(),
        merge: Merge::Default,
        groups: Vec::new(),
        default_kind: defaults
            .iter()
            .find(|(g, _)| g.is_none())
            .map(|(_, k)| k.clone()),
    };
    for (group, kind) in defaults {
        if let Some(g) = group {
            group_mut(&mut key, *g).kind = Some(kind.clone());
        }
    }
    let Some(open) = tokens.iter().position(|t| *t == Token::Punct('{')) else {
        return key;
    };
    let close = matching(tokens, open);
    let body = &tokens[open + 1..close.min(tokens.len())];
    for item in split_commas(body) {
        match item.first() {
            Some(Token::Punct('[')) => {
                let next = key
                    .groups
                    .iter()
                    .position(|g| g.levels.is_empty())
                    .unwrap_or(key.groups.len());
                if next < MAX_GROUPS {
                    group_mut(&mut key, next).levels = keysyms(item);
                }
            }
            Some(Token::Ident(field)) => {
                let field = field.to_ascii_lowercase();
                let (group, rest) = group_index(&item[1..]);
                let Some(value) = rest.strip_prefix(&[Token::Punct('=')]) else {
                    continue;
                };
                match (field.as_str(), group, value.first()) {
                    ("type", Some(g), Some(Token::Str(kind))) => {
                        group_mut(&mut key, g).kind = Some(kind.clone());
                    }
                    ("type", None, Some(Token::Str(kind))) => {
                        key.default_kind = Some(kind.clone());
                    }
                    ("symbols", Some(g), Some(Token::Punct('['))) => {
                        group_mut(&mut key, g).levels = keysyms(value);
                    }
                    ("symbols", None, Some(Token::Punct('['))) => {
                        let next = key
                            .groups
                            .iter()
                            .position(|g| g.levels.is_empty())
                            .unwrap_or(key.groups.len());
                        if next < MAX_GROUPS {
                            group_mut(&mut key, next).levels = keysyms(value);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    key
}

fn group_mut(key: &mut Key, index: usize) -> &mut Group {
    if key.groups.len() <= index {
        key.groups.resize(index + 1, Group::default());
    }
    &mut key.groups[index]
}

/// Splits tokens at commas outside brackets.
fn split_commas(tokens: &[Token]) -> Vec<&[Token]> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < tokens.len() {
        match tokens[i] {
            Token::Punct('{' | '[' | '(') => i = matching(tokens, i),
            Token::Punct(',') => {
                out.push(&tokens[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if start < tokens.len() {
        out.push(&tokens[start..]);
    }
    out
}

/// The levels of a `[ … ]` keysym list.
fn keysyms(tokens: &[Token]) -> Vec<Option<u32>> {
    let close = matching(tokens, 0);
    let inner = &tokens[1..close.min(tokens.len())];
    let mut levels: Vec<Option<u32>> = split_commas(inner)
        .into_iter()
        .map(|level| match level.first() {
            // Several keysyms on one level: the first.
            Some(Token::Punct('{')) => level.get(1).and_then(one_keysym),
            Some(token) => one_keysym(token),
            None => None,
        })
        .collect();
    if inner.is_empty() {
        levels.clear();
    }
    levels
}

/// One keysym of a list: a name, a digit (`0`–`9`) or a value.
fn one_keysym(token: &Token) -> Option<u32> {
    let value = match token {
        Token::Ident(name) => match name.as_str() {
            "NoSymbol" | "any" => return None,
            "none" => keysym::VOID_SYMBOL,
            _ => keysym::from_name(name)?,
        },
        Token::Int(n @ 0..=9) => 0x30 + *n as u32,
        Token::Int(n) => u32::try_from(*n).ok()?,
        _ => return None,
    };
    (value != keysym::NO_SYMBOL).then_some(value)
}

/// Moves the group 1 of a key to `group`, dropping its other groups, for a
/// file included with `:N`.
fn set_explicit_group(key: &mut Key, group: Option<usize>) {
    let Some(group) = group else {
        return;
    };
    key.groups.truncate(1);
    key.groups.resize(group + 1, Group::default());
    if group > 0 {
        key.groups.swap(0, group);
    }
}

#[cfg(test)]
mod tests {
    use super::super::parse::tokens;
    use super::*;

    fn key(text: &str) -> Key {
        let t = tokens(text);
        parse_key("X", &t, &[])
    }

    #[test]
    fn key_bodies_parse() {
        let k = key("{ [ a, A ], [ b, B ] }");
        assert_eq!(k.groups.len(), 2);
        assert_eq!(k.groups[1].levels, [Some(0x62), Some(0x42)]);
        let k = key("{ type[Group1]=\"ONE_LEVEL\", symbols[Group2]=[ 1, exclam ], [ x ] }");
        assert_eq!(k.groups[0].levels, [Some(0x78)]);
        assert_eq!(k.groups[1].levels, [Some(0x31), Some(0x21)]);
        assert_eq!(k.kind(0), Some("ONE_LEVEL"));
        let k =
            key("{ [ NoSymbol, {a, b}, 0x20ac ], actions[Group1]=[ SetMods(modifiers=Shift) ] }");
        assert_eq!(k.groups[0].levels, [None, Some(0x61), Some(0x20ac)]);
    }

    #[test]
    fn bare_group_items_are_dropped() {
        assert_eq!(
            without_bare_groups("pc+us+:2+fr:3+inet(evdev)"),
            "pc+us+fr:3+inet(evdev)"
        );
        assert_eq!(without_bare_groups(":2|us"), "|us");
        assert_eq!(
            without_bare_groups("pc+us+de(nodeadkeys):2"),
            "pc+us+de(nodeadkeys):2"
        );
    }

    #[test]
    fn keys_merge_level_by_level() {
        let mut into = key("{ [ less, greater, bar, brokenbar ] }");
        let mut from = key("{ [ NoSymbol, x ] }");
        from.merge = Merge::Override;
        merge_keys(&mut into, from);
        assert_eq!(
            into.groups[0].levels,
            [Some(0x3c), Some(0x78), Some(0x7c), Some(0xa6)]
        );
        let mut from = key("{ [ y ] }");
        from.merge = Merge::Augment;
        merge_keys(&mut into, from);
        assert_eq!(into.groups[0].levels[0], Some(0x3c));
        let mut from = key("{ [ y ] }");
        from.merge = Merge::Replace;
        merge_keys(&mut into, from);
        assert_eq!(into.groups[0].levels, [Some(0x79)]);
        let mut k = key("{ [ a, A ], [ b ] }");
        set_explicit_group(&mut k, Some(1));
        assert_eq!(k.groups.len(), 2);
        assert!(k.groups[0].levels.is_empty());
        assert_eq!(k.groups[1].levels, [Some(0x61), Some(0x41)]);
        assert_eq!(k.group_count(), 2);
    }
}
