//! XKB rules files: an RMLVO request to its KcCGST component names, as
//! libxkbcommon resolves it.
//!
//! - `!` lines either define a group (`! $name = member …`) or start a
//!   mapping whose header names the RMLVO columns (`model`, `layout`,
//!   `variant`, `option`, `layout[N]`, `variant[N]`) and the component
//!   columns. A trailing `\` joins lines; `//` starts a comment.
//! - A mapping with an unindexed `layout` or `variant` column applies only
//!   when one layout is requested; one with an index only when two or more
//!   are, and the index is within them.
//! - In a rule, `*` matches any value and `$group` any member of the group
//!   (an undefined group matches nothing). The first matching rule of a
//!   mapping wins; a mapping with an `option` column applies every matching
//!   rule, in the file's order, an option matching when it is one of the
//!   requested options.
//! - Component values expand `%m`, `%l`, `%v`, with an optional `[N]` index
//!   and an optional `+`, `|`, `_`, `-` prefix or `(…)` wrapping; an empty
//!   expansion is dropped with its prefix and wrapping.
//! - A value starting with `+` or `|` is appended to what the component has;
//!   any other value is ignored when the component already has a value,
//!   unless that value starts with `+` or `|`, in which case it goes in
//!   front.
//! - At most four layouts are used; trailing empty layouts are dropped, and
//!   variants are matched by position.

use std::collections::HashMap;

/// The most layouts a keymap has.
pub const MAX_LAYOUTS: usize = 4;

/// An RMLVO request.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Rmlvo {
    /// The rules file name (`evdev`).
    pub rules: String,
    /// The keyboard model.
    pub model: String,
    /// Comma-separated layouts.
    pub layout: String,
    /// Comma-separated variants, by position.
    pub variant: String,
    /// Comma-separated options.
    pub options: String,
}

impl Rmlvo {
    /// The layouts and their variants, as used: trailing empty layouts
    /// dropped, at most [`MAX_LAYOUTS`].
    pub fn layouts(&self) -> Vec<(String, String)> {
        let mut layouts: Vec<&str> = self.layout.split(',').collect();
        while layouts.len() > 1 && layouts.last() == Some(&"") {
            layouts.pop();
        }
        layouts.truncate(MAX_LAYOUTS);
        let variants: Vec<&str> = self.variant.split(',').collect();
        layouts
            .iter()
            .enumerate()
            .map(|(i, l)| {
                (
                    (*l).to_owned(),
                    variants.get(i).copied().unwrap_or("").to_owned(),
                )
            })
            .collect()
    }

    /// The requested options, empty ones dropped.
    pub fn option_list(&self) -> Vec<String> {
        self.options
            .split(',')
            .filter(|o| !o.is_empty())
            .map(str::to_owned)
            .collect()
    }
}

/// The KcCGST component names.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Kccgst {
    /// Keycodes.
    pub keycodes: String,
    /// Types.
    pub types: String,
    /// Compat.
    pub compat: String,
    /// Symbols.
    pub symbols: String,
    /// Geometry.
    pub geometry: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mlvo {
    Model,
    Layout,
    Variant,
    Option,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Component {
    Keycodes,
    Types,
    Compat,
    Symbols,
    Geometry,
}

#[derive(Debug, Clone)]
struct Mapping {
    /// The RMLVO columns, with a 0-based layout index for `layout[N]` and
    /// `variant[N]`.
    columns: Vec<(Mlvo, Option<usize>)>,
    components: Vec<Component>,
    rules: Vec<(Vec<String>, Vec<String>)>,
    /// A header the parser did not understand: the mapping is skipped.
    broken: bool,
}

/// A parsed rules file.
#[derive(Debug, Clone, Default)]
pub struct Rules {
    groups: HashMap<String, Vec<String>>,
    mappings: Vec<Mapping>,
}

impl Rules {
    /// Parses the text of a rules file.
    pub fn parse(text: &str) -> Rules {
        let mut rules = Rules::default();
        let mut joined = String::new();
        let mut lines = Vec::new();
        for raw in text.split('\n') {
            let line = match raw.find("//") {
                Some(at) => &raw[..at],
                None => raw,
            };
            let line = line.trim_end_matches([' ', '\t', '\r']);
            if let Some(start) = line.strip_suffix('\\') {
                joined.push_str(start);
                joined.push(' ');
                continue;
            }
            joined.push_str(line);
            lines.push(std::mem::take(&mut joined));
        }
        for line in lines {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if let Some(header) = line.strip_prefix('!') {
                let Some((left, right)) = header.split_once('=') else {
                    continue;
                };
                let left: Vec<&str> = left.split_whitespace().collect();
                let right: Vec<&str> = right.split_whitespace().collect();
                if let [name] = left.as_slice() {
                    if let Some(group) = name.strip_prefix('$') {
                        rules.groups.insert(
                            group.to_owned(),
                            right.iter().map(|s| (*s).to_owned()).collect(),
                        );
                        continue;
                    }
                }
                rules.mappings.push(mapping_header(&left, &right));
                continue;
            }
            let Some(mapping) = rules.mappings.last_mut() else {
                continue;
            };
            let Some((left, right)) = line.split_once('=') else {
                continue;
            };
            let left: Vec<String> = left.split_whitespace().map(str::to_owned).collect();
            let right: Vec<String> = right.split_whitespace().map(str::to_owned).collect();
            if left.len() == mapping.columns.len() && right.len() == mapping.components.len() {
                mapping.rules.push((left, right));
            }
        }
        rules
    }

    fn matches(&self, value: &str, pattern: &str) -> bool {
        if pattern == "*" {
            return true;
        }
        if let Some(group) = pattern.strip_prefix('$') {
            return self
                .groups
                .get(group)
                .is_some_and(|members| members.iter().any(|m| m == value));
        }
        value == pattern
    }

    /// Resolves a request to its components.
    pub fn resolve(&self, rmlvo: &Rmlvo) -> Kccgst {
        let layouts = rmlvo.layouts();
        let options = rmlvo.option_list();
        let model = if rmlvo.model.is_empty() {
            "pc105"
        } else {
            rmlvo.model.as_str()
        };
        let mut out: [String; 5] = Default::default();
        for mapping in &self.mappings {
            if mapping.broken || !applies(mapping, layouts.len()) {
                continue;
            }
            let has_option = mapping.columns.iter().any(|(m, _)| *m == Mlvo::Option);
            for (patterns, values) in &mapping.rules {
                let matched =
                    mapping
                        .columns
                        .iter()
                        .zip(patterns)
                        .all(|((mlvo, index), pattern)| {
                            let at = index.unwrap_or(0);
                            match mlvo {
                                Mlvo::Model => self.matches(model, pattern),
                                Mlvo::Layout => layouts
                                    .get(at)
                                    .is_some_and(|(l, _)| self.matches(l, pattern)),
                                Mlvo::Variant => layouts
                                    .get(at)
                                    .is_some_and(|(_, v)| self.matches(v, pattern)),
                                Mlvo::Option => options.iter().any(|o| self.matches(o, pattern)),
                            }
                        });
                if !matched {
                    continue;
                }
                for (component, value) in mapping.components.iter().zip(values) {
                    let expanded = expand(value, model, &layouts);
                    append(&mut out[*component as usize], &expanded);
                }
                if !has_option {
                    break;
                }
            }
        }
        let [keycodes, types, compat, symbols, geometry] = out;
        Kccgst {
            keycodes,
            types,
            compat,
            symbols,
            geometry,
        }
    }
}

fn mapping_header(left: &[&str], right: &[&str]) -> Mapping {
    let mut broken = false;
    let columns = left
        .iter()
        .map(|word| {
            let (name, index) = match word.split_once('[') {
                Some((name, rest)) => {
                    let index = rest
                        .strip_suffix(']')
                        .and_then(|n| n.parse::<usize>().ok())
                        .filter(|n| (1..=MAX_LAYOUTS).contains(n));
                    if index.is_none() {
                        broken = true;
                    }
                    (name, index.map(|n| n - 1))
                }
                None => (*word, None),
            };
            let mlvo = match name {
                "model" => Mlvo::Model,
                "layout" => Mlvo::Layout,
                "variant" => Mlvo::Variant,
                "option" => Mlvo::Option,
                _ => {
                    broken = true;
                    Mlvo::Model
                }
            };
            if index.is_some() && !matches!(mlvo, Mlvo::Layout | Mlvo::Variant) {
                broken = true;
            }
            (mlvo, index)
        })
        .collect();
    let components = right
        .iter()
        .map(|word| match *word {
            "keycodes" => Component::Keycodes,
            "types" => Component::Types,
            "compat" => Component::Compat,
            "symbols" => Component::Symbols,
            "geometry" => Component::Geometry,
            _ => {
                broken = true;
                Component::Keycodes
            }
        })
        .collect();
    Mapping {
        columns,
        components,
        rules: Vec::new(),
        broken,
    }
}

/// Whether a mapping applies to a request with `count` layouts.
fn applies(mapping: &Mapping, count: usize) -> bool {
    mapping
        .columns
        .iter()
        .filter(|(m, _)| matches!(m, Mlvo::Layout | Mlvo::Variant))
        .all(|(_, index)| match index {
            None => count == 1,
            Some(i) => count > 1 && *i < count,
        })
}

/// Expands `%m`, `%l`, `%v` (with `[N]`, prefixes and `(…)`) in a value.
fn expand(value: &str, model: &str, layouts: &[(String, String)]) -> String {
    let mut out = String::new();
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let mut prefix = None;
        if let Some(&p) = chars.peek() {
            if "(+|_-".contains(p) {
                prefix = Some(p);
                chars.next();
            }
        }
        let Some(kind) = chars.next() else {
            break;
        };
        let mut index = None;
        if chars.peek() == Some(&'[') {
            chars.next();
            let digits: String = chars.by_ref().take_while(|&c| c != ']').collect();
            index = digits.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
        }
        if prefix == Some('(') && chars.peek() == Some(&')') {
            chars.next();
        }
        let expansion = match kind {
            'm' => model.to_owned(),
            'l' | 'v' => {
                let at = match index {
                    Some(i) => Some(i),
                    None if layouts.len() == 1 => Some(0),
                    None => None,
                };
                at.and_then(|i| layouts.get(i))
                    .map(|(l, v)| if kind == 'l' { l.clone() } else { v.clone() })
                    .unwrap_or_default()
            }
            _ => String::new(),
        };
        if expansion.is_empty() {
            continue;
        }
        match prefix {
            Some('(') => {
                out.push('(');
                out.push_str(&expansion);
                out.push(')');
            }
            Some(p) => {
                out.push(p);
                out.push_str(&expansion);
            }
            None => out.push_str(&expansion),
        }
    }
    out
}

/// Adds a rule's value to a component.
fn append(to: &mut String, value: &str) {
    if value.is_empty() {
        return;
    }
    let plus = |s: &str| s.starts_with('+') || s.starts_with('|');
    if to.is_empty() || plus(value) {
        to.push_str(value);
    } else if plus(to) {
        *to = format!("{value}{to}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULES: &str = "\
! $azerty = be fr
! $nonlatin = \\
  am ru
! model = keycodes
  * = evdev
! layout[1] = keycodes
  $azerty = +aliases(azerty)
  * = +aliases(qwerty)
! layout = keycodes
  $azerty = +aliases(azerty)
  * = +aliases(qwerty)
! model layout variant = symbols
  * ben basic = pc+in(ben)
! model layout = symbols
  * $nonlatin = pc+us+%l%(v):2
  * * = pc+%l%(v)
! model layout[1] = symbols
  * * = pc+%l[1]%(v[1])
! model layout[2] = symbols
  * * = +%l[2]%(v[2]):2
! model = symbols
  * = +inet(evdev)
! model layout = compat
  * * = complete
! model = types
  * = complete
! option = symbols
  ctrl:nocaps = +ctrl(nocaps)
  altwin:swap_alt_win = +altwin(swap_alt_win)
";

    fn kc(layout: &str, variant: &str, options: &str) -> Kccgst {
        Rules::parse(RULES).resolve(&Rmlvo {
            rules: "evdev".into(),
            model: "pc105".into(),
            layout: layout.into(),
            variant: variant.into(),
            options: options.into(),
        })
    }

    #[test]
    fn layouts_resolve_per_index() {
        let k = kc("fr", "azerty", "");
        assert_eq!(k.keycodes, "evdev+aliases(azerty)");
        assert_eq!(k.symbols, "pc+fr(azerty)+inet(evdev)");
        assert_eq!(k.types, "complete");
        assert_eq!(k.compat, "complete");
        assert_eq!(kc("us,de", "", "").symbols, "pc+us+de:2+inet(evdev)");
        assert_eq!(
            kc("us,de", ",nodeadkeys", "").symbols,
            "pc+us+de(nodeadkeys):2+inet(evdev)"
        );
        assert_eq!(kc("ben", "basic", "").symbols, "pc+in(ben)+inet(evdev)");
        assert_eq!(kc("ru", "", "").symbols, "pc+us+ru:2+inet(evdev)");
        assert_eq!(kc("us,", "", "").symbols, "pc+us+inet(evdev)");
        // Unindexed mappings stay out of two-layout requests.
        assert_eq!(kc("us,fr", "", "").keycodes, "evdev+aliases(qwerty)");
        assert_eq!(kc("us,fr", "", "").compat, "");
    }

    #[test]
    fn options_apply_in_the_order_of_the_file() {
        let k = kc("us", "", "altwin:swap_alt_win,ctrl:nocaps");
        assert_eq!(
            k.symbols,
            "pc+us+inet(evdev)+ctrl(nocaps)+altwin(swap_alt_win)"
        );
        assert_eq!(
            kc("us", "", "ctrl:nocaps,,ctrl:nocaps").symbols,
            "pc+us+inet(evdev)+ctrl(nocaps)"
        );
    }

    #[test]
    fn values_expand_and_append() {
        let layouts = vec![
            ("us".to_owned(), String::new()),
            ("de".to_owned(), "neo".to_owned()),
        ];
        assert_eq!(expand("+%l[2]%(v[2]):2", "pc105", &layouts), "+de(neo):2");
        assert_eq!(expand("+%l[1]%(v[1])", "pc105", &layouts), "+us");
        assert_eq!(expand("%l%(v)", "pc105", &layouts), "");
        assert_eq!(
            expand("olpc+%l%(m)", "olpc", &layouts[..1]),
            "olpc+us(olpc)"
        );
        let mut s = String::new();
        append(&mut s, "pc");
        append(&mut s, "foo");
        append(&mut s, "+bar");
        assert_eq!(s, "pc+bar");
        let mut s = "+aliases(qwerty)".to_owned();
        append(&mut s, "evdev");
        assert_eq!(s, "evdev+aliases(qwerty)");
    }

    #[test]
    fn odd_lines_and_headers_are_skipped() {
        // A rule before any header, a header without `=`, comments, a rule
        // with too many columns or none, and headers naming an index that
        // is no layout number, an unknown column, an index on the model or
        // an unknown component: each is left out.
        let rules = Rules::parse(
            "  * = before\n\
             ! no equals here\n\
             ! model = keycodes geometry // two components\n\
               * = evdev pc(pc105) // the default\n\
               * extra = dropped dropped\n\
               no equals\n\
             ! layout[x] = symbols\n\
               * = broken\n\
             ! colour = symbols\n\
               * = broken\n\
             ! model[1] = symbols\n\
               * = broken\n\
             ! model = flavour\n\
               * = broken\n\
             ! model = symbols\n\
               * = pc+%+m%_l%x%\n",
        );
        let k = rules.resolve(&Rmlvo {
            layout: "us".into(),
            ..Rmlvo::default()
        });
        assert_eq!(k.keycodes, "evdev");
        assert_eq!(k.geometry, "pc(pc105)");
        // An empty model is pc105; `%+m` and `%_l` keep their prefix, an
        // unknown `%x` and a final `%` give nothing.
        assert_eq!(k.symbols, "pc++pc105_us");
        let mut s = "pc".to_owned();
        append(&mut s, "");
        assert_eq!(s, "pc");
    }
}
