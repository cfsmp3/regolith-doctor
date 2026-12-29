//! The extended regular-expression syntax of apt's slash-delimited pins.

use std::collections::BTreeSet;
use std::iter::Peekable;
use std::str::Chars;

use crate::dpkg::filter::fnmatch;

#[derive(Debug)]
pub(crate) enum Regex {
    Literal(char),
    Any,
    Class(String),
    Start,
    End,
    Sequence(Vec<Self>),
    Choice(Vec<Self>),
    Repeat(Box<Self>, usize, Option<usize>),
}

impl Regex {
    pub(crate) fn parse(pattern: &str) -> Option<Self> {
        let mut chars = pattern.chars().peekable();
        let expression = expression(&mut chars, 0)?;
        chars.next().is_none().then_some(expression)
    }

    pub(crate) fn matches(&self, text: &str) -> bool {
        let text: Vec<_> = text.chars().collect();
        (0..=text.len()).any(|start| !self.ends(&text, start).is_empty())
    }

    fn ends(&self, text: &[char], start: usize) -> BTreeSet<usize> {
        let next = |matches| {
            if matches {
                BTreeSet::from([start + 1])
            } else {
                BTreeSet::new()
            }
        };
        match self {
            Self::Literal(ch) => next(
                text.get(start)
                    .is_some_and(|input| input.to_lowercase().eq(ch.to_lowercase())),
            ),
            Self::Any => next(start < text.len()),
            Self::Class(class) => next(text.get(start).is_some_and(|c| {
                let lowercase = fnmatch(class, &c.to_lowercase().to_string());
                let uppercase = fnmatch(class, &c.to_uppercase().to_string());
                if class.starts_with("[^") {
                    lowercase && uppercase
                } else {
                    lowercase || uppercase
                }
            })),
            Self::Start if start == 0 => BTreeSet::from([start]),
            Self::End if start == text.len() => BTreeSet::from([start]),
            Self::Start | Self::End => BTreeSet::new(),
            Self::Choice(branches) => branches
                .iter()
                .flat_map(|node| node.ends(text, start))
                .collect(),
            Self::Sequence(nodes) => nodes.iter().fold(BTreeSet::from([start]), |current, node| {
                current
                    .into_iter()
                    .flat_map(|pos| node.ends(text, pos))
                    .collect()
            }),
            Self::Repeat(node, min, max) => {
                let mut result = BTreeSet::new();
                let mut positions = BTreeSet::from([start]);
                let mut count = 0;
                while !positions.is_empty() {
                    if count >= *min {
                        result.extend(&positions);
                    }
                    if *max == Some(count) {
                        break;
                    }
                    let next = positions
                        .iter()
                        .flat_map(|pos| node.ends(text, *pos))
                        .collect();
                    if positions == next {
                        result.extend(positions);
                        break;
                    }
                    positions = next;
                    count += 1;
                }
                result
            }
        }
    }
}

fn expression(chars: &mut Peekable<Chars<'_>>, depth: usize) -> Option<Regex> {
    if depth >= 64 {
        return None;
    }
    let mut branches = Vec::new();
    loop {
        let mut nodes = Vec::new();
        while chars.peek().is_some_and(|ch| !matches!(ch, ')' | '|')) {
            let node = match chars.next()? {
                '(' => {
                    let node = expression(chars, depth + 1)?;
                    (chars.next()? == ')').then_some(node)?
                }
                '[' => Regex::Class(character_class(chars)?),
                '.' => Regex::Any,
                '^' if nodes.is_empty() => Regex::Start,
                '$' if chars.peek().is_none_or(|ch| matches!(ch, ')' | '|')) => Regex::End,
                '\\' => Regex::Literal(chars.next()?),
                '*' | '+' | '?' => return None,
                literal => Regex::Literal(literal),
            };
            let bounds = match chars.peek() {
                Some('*') => Some((0, None)),
                Some('+') => Some((1, None)),
                Some('?') => Some((0, Some(1))),
                Some('{') => {
                    let mut rest = chars.clone();
                    if let Some(bounds) = interval(&mut rest) {
                        *chars = rest;
                        nodes.push(Regex::Repeat(Box::new(node), bounds.0, bounds.1));
                        continue;
                    }
                    None
                }
                _ => None,
            };
            if let Some((min, max)) = bounds {
                chars.next();
                nodes.push(Regex::Repeat(Box::new(node), min, max));
            } else {
                nodes.push(node);
            }
        }
        branches.push(Regex::Sequence(nodes));
        if chars.peek() != Some(&'|') {
            break;
        }
        chars.next();
    }
    Some(Regex::Choice(branches))
}

fn interval(chars: &mut Peekable<Chars<'_>>) -> Option<(usize, Option<usize>)> {
    chars.next();
    let number = |chars: &mut Peekable<Chars<'_>>| {
        chars.by_ref().next_if(|c| c.is_ascii_digit()).map(|first| {
            let mut value = first.to_digit(10).unwrap() as usize;
            while let Some(ch) = chars.next_if(|c| c.is_ascii_digit()) {
                value = value
                    .saturating_mul(10)
                    .saturating_add(ch.to_digit(10).unwrap() as usize);
            }
            value
        })
    };
    let min = number(chars)?;
    let max = if chars.next_if_eq(&',').is_some() {
        number(chars)
    } else {
        Some(min)
    };
    (chars.next() == Some('}') && max.is_none_or(|bound| bound >= min)).then_some((min, max))
}

/// The character classes regcomp knows by name.
const CLASSES: &[&str] = &[
    "alnum", "alpha", "blank", "cntrl", "digit", "graph", "lower", "print", "punct", "space",
    "upper", "xdigit",
];

/// Reads a POSIX bracket expression after its `[` and rewrites it for
/// `fnmatch`. Only `^` negates, `]` is a member only in first place, a bang
/// and a backslash are ordinary members, and `[.x.]` and `[=x=]` stand for
/// the one character `x`. `fnmatch` reads a first `!` as negation and `\` as
/// a quote, so those are escaped. Unknown class names and longer collating
/// names make the expression invalid, as regcomp rejects them.
fn character_class(chars: &mut Peekable<Chars<'_>>) -> Option<String> {
    let mut class = String::from("[");
    if chars.next_if_eq(&'^').is_some() {
        class.push('^');
    }
    if chars.next_if_eq(&']').is_some() {
        class.push(']');
    }
    while let Some(ch) = chars.next() {
        match ch {
            ']' => {
                class.push(']');
                return Some(class);
            }
            '[' if chars.next_if_eq(&':').is_some() => {
                let name = bracket_term(chars, ':')?;
                if !CLASSES.contains(&name.as_str()) {
                    return None;
                }
                class.push_str("[:");
                class.push_str(&name);
                class.push_str(":]");
            }
            '[' if matches!(chars.peek(), Some('.' | '=')) => {
                let mark = chars.next()?;
                let name = bracket_term(chars, mark)?;
                let mut letters = name.chars();
                let (Some(only), None) = (letters.next(), letters.next()) else {
                    return None;
                };
                class.push('\\');
                class.push(only);
            }
            '!' if class == "[" => class.push_str("\\!"),
            '\\' => class.push_str("\\\\"),
            _ => class.push(ch),
        }
    }
    None
}

/// The name inside `[:name:]`, `[.x.]` or `[=x=]`, read after the opening
/// `[` and `mark` up to `mark` and `]`.
fn bracket_term(chars: &mut Peekable<Chars<'_>>, mark: char) -> Option<String> {
    let mut name = String::new();
    loop {
        let ch = chars.next()?;
        if ch == mark && chars.next_if_eq(&']').is_some() {
            return Some(name);
        }
        name.push(ch);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branches_grouping_anchors_and_repetition() {
        let regex = Regex::parse("^(foo|bar)[[:digit:]]{2,3}x?\u{24}").unwrap();
        assert!(regex.matches("BAR123X"));
        assert!(regex.matches("foo10"));
        assert!(!regex.matches("yBAR123X"));
        assert!(!regex.matches("foo1234"));
        assert!(Regex::parse("e.g").unwrap().matches("begin E-G end"));
    }

    #[test]
    fn escaped_literals_bracket_members_and_repeat_bounds() {
        for (pattern, matching, rejected) in [
            (r"^x\+a{12}$", "X+AAAAAAAAAAAA", "x+aaa"),
            (r"^a+b*c{2,}$", "AAcc", "accb"),
            (r"^[!][]][^x]$", "!]a", "!]X"),
            (r"^()*$", "", "a"),
        ] {
            let regex = Regex::parse(pattern).unwrap();
            assert!(regex.matches(matching), "{pattern}: {matching}");
            assert!(!regex.matches(rejected), "{pattern}: {rejected}");
        }
    }

    #[test]
    fn posix_bracket_members_and_ranges() {
        for (pattern, matching, rejected) in [
            (r"[!]", "!", "]"),
            (r"[!]]", "!]", "!"),
            (r"[]!]", "]", "a"),
            (r"[^]]", "a", "]"),
            (r"[^!]", "A", "!"),
            (r"[!a]", "A", "b"),
            (r"[![:digit:]]", "7", "a"),
            (r"[^[:lower:]]", "7", "A"),
            (r"[\d]", r"\", "x"),
            (r"[a\]", r"\", "]"),
            (r"[![.x.]]", "X", "."),
            (r"[^[.x.]]", "y", "X"),
            (r"[![=x=]]", "x", "="),
            (r"[^[=x=]]", "y", "X"),
            (r"[[.].]]", "]", "."),
            (r"[[.-.]a]", "-", "."),
            (r"[[.x.]-z]", "Y", "w"),
        ] {
            let regex = Regex::parse(&format!("^({pattern})$")).unwrap();
            assert!(regex.matches(matching), "{pattern}: {matching}");
            assert!(!regex.matches(rejected), "{pattern}: {rejected}");
        }
    }

    #[test]
    fn invalid_bracket_terms_reject_the_whole_expression() {
        for pattern in ["[[:nope:]]|a", "a[[.space.]]b", "[[=ab=]]", "[[:a]"] {
            assert!(Regex::parse(pattern).is_none(), "{pattern}");
        }
    }

    #[test]
    fn incomplete_expressions_and_excessive_nesting_are_rejected() {
        for pattern in ["+dog", "dog)", "(dog", "[dog", "[[:digit:", "dog\\", "a**"] {
            assert!(Regex::parse(pattern).is_none(), "{pattern}");
        }
        let nested = format!("{}dog{}", "(".repeat(64), ")".repeat(64));
        assert!(Regex::parse(&nested).is_none());
    }
}
