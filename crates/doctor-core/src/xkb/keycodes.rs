//! Keycodes files: key names to keycodes, with aliases.

use std::collections::BTreeMap;

use super::parse::{Merge, Statement, Token, include_list, statements};
use super::{Data, XkbError};

/// Key names and aliases of a keycodes component.
#[derive(Debug, Clone, Default)]
pub(crate) struct Keycodes {
    codes: BTreeMap<String, u32>,
    aliases: BTreeMap<String, String>,
}

impl Keycodes {
    /// The keycode of a key name or alias.
    pub fn code(&self, name: &str) -> Option<u32> {
        self.codes.get(name).copied().or_else(|| {
            self.aliases
                .get(name)
                .and_then(|real| self.codes.get(real).copied())
        })
    }

    /// The real key name behind a name: an alias of a real key gives that
    /// key's name; any other name is returned as it is.
    pub fn real_name<'n>(&'n self, name: &'n str) -> &'n str {
        if self.codes.contains_key(name) {
            return name;
        }
        match self.aliases.get(name) {
            Some(real) if self.codes.contains_key(real) => real,
            _ => name,
        }
    }

    fn set_code(&mut self, name: &str, code: u32, merge: Merge) {
        let clobber = merge != Merge::Augment;
        let taken = self
            .codes
            .iter()
            .find(|(_, c)| **c == code)
            .map(|(n, _)| n.clone());
        if self.codes.contains_key(name) || taken.is_some() {
            if !clobber {
                return;
            }
            if let Some(other) = taken {
                self.codes.remove(&other);
            }
        }
        self.codes.insert(name.to_owned(), code);
    }

    fn set_alias(&mut self, alias: &str, real: &str, merge: Merge) {
        if merge == Merge::Augment && self.aliases.contains_key(alias) {
            return;
        }
        self.aliases.insert(alias.to_owned(), real.to_owned());
    }

    fn merge(&mut self, from: Keycodes, merge: Merge) {
        for (name, code) in from.codes {
            self.set_code(&name, code, merge);
        }
        for (alias, real) in from.aliases {
            self.set_alias(&alias, &real, merge);
        }
    }
}

/// Loads a keycodes component such as `evdev+aliases(qwerty)`.
pub(crate) fn load(data: &mut Data<'_>, component: &str) -> Result<Keycodes, XkbError> {
    let mut keycodes = Keycodes::default();
    include(data, component, Merge::Default, &mut keycodes, 0)?;
    // An alias that names a real key is dropped.
    let codes = keycodes.codes.clone();
    keycodes
        .aliases
        .retain(|alias, _| !codes.contains_key(alias));
    Ok(keycodes)
}

fn include(
    data: &mut Data<'_>,
    text: &str,
    first: Merge,
    into: &mut Keycodes,
    depth: usize,
) -> Result<(), XkbError> {
    if depth > super::MAX_INCLUDE_DEPTH {
        return Err(XkbError::Include(format!(
            "keycodes include {text} nests too deep"
        )));
    }
    let list = include_list(text, first)
        .ok_or_else(|| XkbError::Include(format!("bad keycodes include {text}")))?;
    let mut included = Keycodes::default();
    for item in list {
        let section = data
            .section(
                "keycodes",
                "xkb_keycodes",
                &item.file,
                item.section.as_deref(),
            )?
            .ok_or_else(|| XkbError::Include(format!("no keycodes {}", item.describe())))?;
        let mut next = Keycodes::default();
        for statement in statements(&section.body) {
            match statement {
                Statement::Include(merge, target) => {
                    include(data, &target, merge, &mut next, depth + 1)?;
                }
                Statement::Other(merge, tokens) => match tokens.as_slice() {
                    [Token::Key(name), Token::Punct('='), Token::Int(code)] => {
                        if let Ok(code) = u32::try_from(*code) {
                            next.set_code(name, code, merge);
                        }
                    }
                    [
                        Token::Ident(word),
                        Token::Key(alias),
                        Token::Punct('='),
                        Token::Key(real),
                    ] if word.eq_ignore_ascii_case("alias") => {
                        next.set_alias(alias, real, merge);
                    }
                    _ => {}
                },
            }
        }
        included.merge(next, item.merge);
    }
    into.merge(included, first);
    Ok(())
}
