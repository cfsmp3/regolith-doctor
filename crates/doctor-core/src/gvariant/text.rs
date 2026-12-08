//! The GVariant text format, parsed as `g_variant_parse` does.
//!
//! Parsing happens in two steps, as in GLib: the text becomes a tree of
//! literals, and the tree becomes a value of the type asked for. Where no
//! type is known (inside `<...>`), the type is inferred from the literals
//! the way GLib does it: numbers default to `int32` (or `double` when
//! they have a fraction or an exponent), strings to `string`, and a
//! literal of type `T` may stand for a value of type `mT`.

use super::ty::{MAX_DEPTH, Type, scan};
use super::value::Value;

/// Why a text is not a value of the type asked for.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ParseError(pub String);

fn err<T>(message: impl Into<String>) -> Result<T, ParseError> {
    Err(ParseError(message.into()))
}

/// Parses `text` as a value of type `ty` (a definite type).
pub fn parse(text: &str, ty: &Type) -> Result<Value, ParseError> {
    let mut tokens = Tokens::new(text);
    let ast = parse_ast(&mut tokens, 0)?;
    if tokens.peek().is_some() {
        return err("expected end of input");
    }
    ast.value(ty)
}

/// Parses `text` with no type given, inferring one.
pub fn parse_untyped(text: &str) -> Result<Value, ParseError> {
    let mut tokens = Tokens::new(text);
    let ast = parse_ast(&mut tokens, 0)?;
    if tokens.peek().is_some() {
        return err("expected end of input");
    }
    ast.resolve()
}

struct Tokens<'a> {
    text: &'a [u8],
    pos: usize,
}

impl<'a> Tokens<'a> {
    fn new(text: &'a str) -> Self {
        Tokens {
            text: text.as_bytes(),
            pos: 0,
        }
    }

    /// The next token without consuming it.
    fn peek(&mut self) -> Option<&'a [u8]> {
        while self.pos < self.text.len() && self.text[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
        if self.pos >= self.text.len() {
            return None;
        }
        let s = &self.text[self.pos..];
        let quote_end = |start: usize, quote: u8| {
            let mut end = start;
            while end < s.len() {
                if s[end] == quote || s[end] == 0 {
                    break;
                }
                if s[end] == b'\\' {
                    end += 1;
                    if end == s.len() || s[end] == 0 {
                        break;
                    }
                }
                end += 1;
            }
            if end < s.len() && s[end] != 0 {
                end += 1;
            }
            end
        };
        let len = match s[0] {
            b'b' if s.len() > 1 && (s[1] == b'\'' || s[1] == b'"') => quote_end(2, s[1]),
            c if c.is_ascii_alphabetic() => s
                .iter()
                .position(|b| !b.is_ascii_alphanumeric())
                .unwrap_or(s.len()),
            b'0'..=b'9' | b'-' | b'+' | b'.' => s
                .iter()
                .position(|&b| !b.is_ascii_alphanumeric() && !matches!(b, b'-' | b'+' | b'.'))
                .unwrap_or(s.len()),
            b'@' | b'%' => {
                let mut brackets = 0i32;
                let mut end = 1;
                while end < s.len() {
                    let b = s[end];
                    if b == 0 || b == b',' || b == b':' || b == b'>' || b == b']' {
                        break;
                    }
                    if b.is_ascii_whitespace() {
                        break;
                    }
                    if b == b'(' || b == b'{' {
                        brackets += 1;
                    } else if b == b')' || b == b'}' {
                        if brackets == 0 {
                            break;
                        }
                        brackets -= 1;
                    }
                    end += 1;
                }
                end
            }
            b'\'' | b'"' => quote_end(1, s[0]),
            _ => 1,
        };
        Some(&s[..len])
    }

    fn next(&mut self) -> Option<&'a [u8]> {
        let token = self.peek()?;
        self.pos += token.len();
        Some(token)
    }

    fn is(&mut self, want: &str) -> bool {
        self.peek() == Some(want.as_bytes())
    }

    fn consume(&mut self, want: &str) -> bool {
        let found = self.is(want);
        if found {
            self.next();
        }
        found
    }

    fn require(&mut self, want: &str, context: &str) -> Result<(), ParseError> {
        if self.consume(want) {
            Ok(())
        } else {
            err(format!("expected '{want}'{context}"))
        }
    }
}

/// A literal of the text form.
#[derive(Debug, Clone)]
enum Ast {
    Bool(bool),
    Number(String),
    String(String),
    Bytes(Vec<u8>),
    Array(Vec<Ast>),
    Tuple(Vec<Ast>),
    /// `{k: v, ...}`
    Dict(Vec<(Ast, Ast)>),
    /// `{k, v}`
    Entry(Box<Ast>, Box<Ast>),
    Variant(Box<Ast>),
    Nothing,
    Just(Box<Ast>),
    Typed(Type, Box<Ast>),
}

fn parse_ast(t: &mut Tokens<'_>, depth: usize) -> Result<Ast, ParseError> {
    if depth >= MAX_DEPTH {
        return err("variant too deeply nested");
    }
    let Some(token) = t.peek() else {
        return err("expected value");
    };
    let first = token[0];
    // As in GLib, a token that starts with a minus sign is a number:
    // `-inf` and `-nan` included.
    let numeric = first.is_ascii_digit() || first == b'-';
    match first {
        b'[' => {
            t.next();
            let mut items = Vec::new();
            while !t.consume("]") {
                if !items.is_empty() {
                    t.require(",", " or ']' to follow array element")?;
                }
                items.push(parse_ast(t, depth + 1)?);
            }
            Ok(Ast::Array(items))
        }
        b'(' => {
            t.next();
            let mut items = Vec::new();
            while !t.consume(")") {
                if items.len() > 1 {
                    t.require(",", " or ')' to follow tuple element")?;
                }
                items.push(parse_ast(t, depth + 1)?);
                if items.len() == 1 {
                    t.require(",", " after first tuple element")?;
                }
            }
            Ok(Ast::Tuple(items))
        }
        b'<' => {
            t.next();
            let child = parse_ast(t, depth + 1)?;
            t.require(">", " to follow variant value")?;
            Ok(Ast::Variant(Box::new(child)))
        }
        b'{' => {
            t.next();
            if t.consume("}") {
                return Ok(Ast::Dict(Vec::new()));
            }
            let key = parse_ast(t, depth + 1)?;
            let only_one = t.consume(",");
            if !only_one {
                t.require(":", " or ',' to follow dictionary entry key")?;
            }
            let value = parse_ast(t, depth + 1)?;
            if only_one {
                t.require("}", " to follow dictionary entry")?;
                return Ok(Ast::Entry(Box::new(key), Box::new(value)));
            }
            let mut entries = vec![(key, value)];
            while !t.consume("}") {
                t.require(",", " or '}' to follow dictionary entry")?;
                let key = parse_ast(t, depth + 1)?;
                t.require(":", " to follow dictionary entry key")?;
                let value = parse_ast(t, depth + 1)?;
                entries.push((key, value));
            }
            Ok(Ast::Dict(entries))
        }
        _ if t.consume("true") => Ok(Ast::Bool(true)),
        _ if t.consume("false") => Ok(Ast::Bool(false)),
        _ if numeric || token == b"inf" || token == b"nan" => {
            t.next();
            Ok(Ast::Number(String::from_utf8_lossy(token).into_owned()))
        }
        b'n' | b'j' => {
            if t.consume("just") {
                Ok(Ast::Just(Box::new(parse_ast(t, depth + 1)?)))
            } else if t.consume("nothing") {
                Ok(Ast::Nothing)
            } else {
                err("unknown keyword")
            }
        }
        _ if first == b'@'
            || (token.len() > 1
                && first.is_ascii_alphabetic()
                && token[1].is_ascii_alphabetic()) =>
        {
            t.next();
            let ty = if first == b'@' {
                let text = std::str::from_utf8(&token[1..]).unwrap_or("");
                let ty = Type::parse(text)
                    .ok_or_else(|| ParseError("invalid type declaration".into()))?;
                // The declared type's own levels count toward the limit.
                if ty.depth() > MAX_DEPTH - depth {
                    return err("type declaration recurses too deeply");
                }
                if !ty.is_definite() {
                    return err("type declarations must be definite");
                }
                ty
            } else {
                let name = match token {
                    b"boolean" => "b",
                    b"byte" => "y",
                    b"int16" => "n",
                    b"uint16" => "q",
                    b"int32" => "i",
                    b"handle" => "h",
                    b"uint32" => "u",
                    b"int64" => "x",
                    b"uint64" => "t",
                    b"double" => "d",
                    b"string" => "s",
                    b"objectpath" => "o",
                    b"signature" => "g",
                    _ => return err("unknown keyword"),
                };
                Type::of(name)
            };
            let child = parse_ast(t, depth + 1)?;
            Ok(Ast::Typed(ty, Box::new(child)))
        }
        b'\'' | b'"' => {
            t.next();
            Ok(Ast::String(unescape_string(token)?))
        }
        b'b' if token.len() > 1 && (token[1] == b'\'' || token[1] == b'"') => {
            t.next();
            Ok(Ast::Bytes(unescape_bytes(token)?))
        }
        _ => err("expected value"),
    }
}

/// The text of a quoted string token, its escapes resolved.
fn unescape_string(token: &[u8]) -> Result<String, ParseError> {
    let quote = token[0];
    if token.len() < 2 || token[token.len() - 1] != quote {
        return err("unterminated string constant");
    }
    let body = &token[1..token.len() - 1];
    let mut out = Vec::with_capacity(body.len());
    let mut i = 0;
    while i < body.len() {
        if body[i] != b'\\' {
            out.push(body[i]);
            i += 1;
            continue;
        }
        i += 1;
        let Some(&c) = body.get(i) else {
            return err("unterminated string constant");
        };
        i += 1;
        let simple = match c {
            b'a' => Some(0x07),
            b'b' => Some(0x08),
            b'f' => Some(0x0c),
            b'n' => Some(b'\n'),
            b'r' => Some(b'\r'),
            b't' => Some(b'\t'),
            b'v' => Some(0x0b),
            b'u' | b'U' => None,
            other => Some(other),
        };
        if let Some(b) = simple {
            out.push(b);
            continue;
        }
        let width = if c == b'u' { 4 } else { 8 };
        let digits = body
            .get(i..i + width)
            .filter(|d| d.iter().all(u8::is_ascii_hexdigit))
            .ok_or_else(|| ParseError(format!("invalid {width}-character unicode escape")))?;
        let code = u32::from_str_radix(std::str::from_utf8(digits).unwrap_or(""), 16)
            .ok()
            .filter(|&code| code != 0)
            .and_then(char::from_u32)
            .ok_or_else(|| ParseError(format!("invalid {width}-character unicode escape")))?;
        let mut buf = [0; 4];
        out.extend_from_slice(code.encode_utf8(&mut buf).as_bytes());
        i += width;
    }
    String::from_utf8(out).map_err(|_| ParseError("invalid UTF-8 in string".into()))
}

/// The bytes of a `b'...'` token, with the terminating nul a bytestring
/// keeps.
fn unescape_bytes(token: &[u8]) -> Result<Vec<u8>, ParseError> {
    let quote = token[1];
    if token.len() < 3 || token[token.len() - 1] != quote {
        return err("unterminated string constant");
    }
    let body = &token[2..token.len() - 1];
    let mut out = Vec::with_capacity(body.len() + 1);
    let mut i = 0;
    while i < body.len() {
        if body[i] != b'\\' {
            out.push(body[i]);
            i += 1;
            continue;
        }
        i += 1;
        let Some(&c) = body.get(i) else {
            return err("unterminated string constant");
        };
        match c {
            b'0'..=b'7' => {
                let mut value: u32 = 0;
                let mut k = 0;
                while k < 3 && i < body.len() && (b'0'..=b'7').contains(&body[i]) {
                    value = (value << 3) | u32::from(body[i] - b'0');
                    i += 1;
                    k += 1;
                }
                out.push(value as u8);
                continue;
            }
            b'a' => out.push(0x07),
            b'b' => out.push(0x08),
            b'f' => out.push(0x0c),
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'v' => out.push(0x0b),
            other => out.push(other),
        }
        i += 1;
    }
    out.push(0);
    Ok(out)
}

impl Ast {
    /// The value of this literal as type `ty`.
    fn value(&self, ty: &Type) -> Result<Value, ParseError> {
        match self {
            Ast::Nothing | Ast::Just(_) => {
                if !ty.is_maybe() {
                    return type_error(ty);
                }
                let inner = match self {
                    Ast::Just(child) => Some(Box::new(child.value(&ty.element())?)),
                    _ => None,
                };
                Ok(Value::Maybe(ty.clone(), inner))
            }
            // As in GLib, a declared type only guides inference: when the
            // type is known, the literal is read as that type (`uint32 5`
            // for an `i` is 5).
            Ast::Typed(_, child) => child.value(ty),
            _ => {
                // Every other literal of type T may stand for a value of
                // type mT (or mmT, ...).
                let mut wrappers = Vec::new();
                let mut base = ty.clone();
                while base.is_maybe() {
                    wrappers.push(base.clone());
                    base = base.element();
                }
                let mut value = self.base_value(&base)?;
                for wrapper in wrappers.into_iter().rev() {
                    value = Value::Maybe(wrapper, Some(Box::new(value)));
                }
                Ok(value)
            }
        }
    }

    fn base_value(&self, ty: &Type) -> Result<Value, ParseError> {
        match self {
            Ast::Bool(b) => match ty.as_str() {
                "b" => Ok(Value::Bool(*b)),
                _ => type_error(ty),
            },
            Ast::Number(token) => number(token, ty),
            Ast::String(s) => match ty.as_str() {
                "s" => Ok(Value::String(s.clone())),
                "o" if is_object_path(s) => Ok(Value::ObjectPath(s.clone())),
                "o" => err("not a valid object path"),
                "g" if is_signature(s) => Ok(Value::Signature(s.clone())),
                "g" => err("not a valid signature"),
                _ => type_error(ty),
            },
            Ast::Bytes(bytes) => match ty.as_str() {
                "ay" => Ok(Value::Array(
                    ty.clone(),
                    bytes.iter().map(|&b| Value::Byte(b)).collect(),
                )),
                _ => type_error(ty),
            },
            Ast::Array(items) => {
                if !ty.is_array() {
                    return type_error(ty);
                }
                let element = ty.element();
                let values = items
                    .iter()
                    .map(|item| item.value(&element))
                    .collect::<Result<_, _>>()?;
                Ok(Value::Array(ty.clone(), values))
            }
            Ast::Tuple(items) => {
                if !ty.is_tuple() {
                    return type_error(ty);
                }
                let types = ty.items();
                if types.len() != items.len() {
                    return type_error(ty);
                }
                let values = items
                    .iter()
                    .zip(&types)
                    .map(|(item, ty)| item.value(ty))
                    .collect::<Result<_, _>>()?;
                Ok(Value::Tuple(values))
            }
            Ast::Entry(key, value) => {
                if !ty.is_dict_entry() {
                    return type_error(ty);
                }
                let types = ty.items();
                Ok(Value::DictEntry(
                    Box::new(key.value(&types[0])?),
                    Box::new(value.value(&types[1])?),
                ))
            }
            Ast::Dict(entries) => {
                if !ty.is_array() || !ty.element().is_dict_entry() {
                    return type_error(ty);
                }
                let types = ty.element().items();
                let values = entries
                    .iter()
                    .map(|(k, v)| {
                        Ok(Value::DictEntry(
                            Box::new(k.value(&types[0])?),
                            Box::new(v.value(&types[1])?),
                        ))
                    })
                    .collect::<Result<_, ParseError>>()?;
                Ok(Value::Array(ty.clone(), values))
            }
            Ast::Variant(child) if ty.as_str() == "v" => {
                Ok(Value::Variant(Box::new(child.resolve()?)))
            }
            // A variant of another type; `nothing`, `just` and declared
            // types never get here, [`Ast::value`] reads them.
            _ => type_error(ty),
        }
    }

    /// The value with its type inferred from the literal.
    fn resolve(&self) -> Result<Value, ParseError> {
        let pattern = self.pattern()?;
        let mut text = String::new();
        for c in pattern.chars() {
            match c {
                '*' => return err("unable to infer type"),
                'M' => {}
                'S' => text.push('s'),
                'N' => text.push('i'),
                c => text.push(c),
            }
        }
        let ty = Type::parse(&text).ok_or_else(|| ParseError("unable to infer type".into()))?;
        self.value(&ty)
    }

    /// GLib's type pattern of the literal: a type string that may hold
    /// `*` (any type), `N` (any number), `S` (any string type) and `M`
    /// (a maybe may be added here).
    fn pattern(&self) -> Result<String, ParseError> {
        Ok(match self {
            Ast::Bool(_) => "Mb".into(),
            Ast::Number(token) => {
                // GLib's rule, to the letter: an `e` makes a double unless
                // the token starts with `0x` exactly.
                let floating = token.contains('.')
                    || (!token.starts_with("0x") && token.contains('e'))
                    || token.contains("inf")
                    || token.contains("nan");
                if floating { "Md" } else { "MN" }.into()
            }
            Ast::String(_) => "MS".into(),
            Ast::Bytes(_) => "May".into(),
            Ast::Array(items) => {
                if items.is_empty() {
                    "Ma*".into()
                } else {
                    format!("Ma{}", coalesce_all(items)?)
                }
            }
            Ast::Tuple(items) => {
                let mut out = String::from("M(");
                for item in items {
                    out.push_str(&item.pattern()?);
                }
                out.push(')');
                out
            }
            Ast::Dict(entries) => {
                if entries.is_empty() {
                    return Ok("Ma{**}".into());
                }
                let keys: Vec<Ast> = entries.iter().map(|(k, _)| k.clone()).collect();
                let key = dict_key_char(&coalesce_all(&keys)?)?;
                format!("Ma{{{key}{}}}", entries[0].1.pattern()?)
            }
            Ast::Entry(key, value) => {
                let key = dict_key_char(&key.pattern()?)?;
                format!("M{{{key}{}}}", value.pattern()?)
            }
            Ast::Variant(_) => "Mv".into(),
            Ast::Nothing => "m*".into(),
            Ast::Just(child) => format!("m{}", child.pattern()?),
            Ast::Typed(ty, _) => ty.as_str().into(),
        })
    }
}

fn type_error<T>(ty: &Type) -> Result<T, ParseError> {
    err(format!("can not parse as value of type '{ty}'"))
}

fn dict_key_char(pattern: &str) -> Result<char, ParseError> {
    let key = pattern.strip_prefix('M').unwrap_or(pattern);
    match key.chars().next() {
        Some(c) if "bynqiuxthdsogNS".contains(c) && key.len() == 1 => Ok(c),
        _ => err("dictionary keys must have basic types"),
    }
}

fn coalesce_all(items: &[Ast]) -> Result<String, ParseError> {
    let mut pattern = items[0].pattern()?;
    for item in &items[1..] {
        pattern = coalesce(&pattern, &item.pattern()?)
            .ok_or_else(|| ParseError("unable to find a common type".into()))?;
    }
    Ok(pattern)
}

/// The length of the complete pattern subtype starting at `pos`.
fn pattern_len(p: &[u8], pos: usize) -> usize {
    match p.get(pos) {
        Some(b'M' | b'm' | b'a') => 1 + pattern_len(p, pos + 1),
        Some(b'(' | b'{') => {
            let close = if p[pos] == b'(' { b')' } else { b'}' };
            let mut end = pos + 1;
            while end < p.len() && p[end] != close {
                end += pattern_len(p, end);
            }
            end + 1 - pos
        }
        // A pattern always ends in a complete type: this is one character.
        _ => 1,
    }
}

/// GLib's `pattern_coalesce`: the most specific pattern both fit, if any.
fn coalesce(left: &str, right: &str) -> Option<String> {
    let (l, r) = (left.as_bytes(), right.as_bytes());
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::new();
    while i < l.len() && j < r.len() {
        if l[i] == r[j] {
            out.push(l[i]);
            i += 1;
            j += 1;
            continue;
        }
        // Try with `left` as "one", then with the roles swapped.
        let mut done = false;
        for swapped in [false, true] {
            let (one, oi, other, oj) = if swapped {
                (r, &mut j, l, &mut i)
            } else {
                (l, &mut i, r, &mut j)
            };
            let a = one[*oi];
            let b = other[*oj];
            if a == b'*' && b != b')' {
                let len = pattern_len(other, *oj);
                out.extend_from_slice(&other[*oj..*oj + len]);
                *oj += len;
                *oi += 1;
            } else if a == b'M' && b == b'm' {
                out.push(b);
                *oj += 1;
            } else if a == b'M' {
                *oi += 1;
            } else if (a == b'N' && b"ynqiuxthd".contains(&b)) || (a == b'S' && b"sog".contains(&b))
            {
                out.push(b);
                *oj += 1;
                *oi += 1;
            } else {
                continue;
            }
            done = true;
            break;
        }
        if !done {
            return None;
        }
    }
    (i == l.len() && j == r.len()).then(|| String::from_utf8(out).expect("ASCII pattern"))
}

/// A number literal as type `ty`.
fn number(token: &str, ty: &Type) -> Result<Value, ParseError> {
    if ty.as_str() == "d" {
        let lower = token.to_ascii_lowercase();
        let unsigned = lower.trim_start_matches(['-', '+']);
        let value: f64 = if matches!(unsigned, "inf" | "infinity" | "nan") {
            lower
                .replace("infinity", "inf")
                .parse()
                .map_err(|_| ParseError("invalid character in number".into()))?
        } else {
            let value = hex_double(token)
                .or_else(|| token.parse().ok())
                .ok_or_else(|| ParseError("invalid character in number".into()))?;
            if value.is_infinite() {
                return err("number too big for any type");
            }
            value
        };
        return Ok(Value::Double(value));
    }
    let (negative, digits) = match token.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, token),
    };
    let digits = digits.strip_prefix('+').unwrap_or(digits);
    let (radix, body) = if let Some(hex) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        (16, hex)
    } else if digits.len() > 1 && digits.starts_with('0') {
        (8, &digits[1..])
    } else {
        (10, digits)
    };
    if body.is_empty() || !body.chars().all(|c| c.is_digit(radix)) {
        return err("invalid character in number");
    }
    let abs = u64::from_str_radix(body, radix)
        .map_err(|_| ParseError("integer out of range of any type".into()))?;
    let negative = negative && abs != 0;
    let out_of_range = || err(format!("number out of range for type '{ty}'"));
    let signed = |max: u64| -> Option<i64> {
        if abs - u64::from(negative) > max {
            None
        } else if negative {
            Some((abs as i128).wrapping_neg() as i64)
        } else {
            Some(abs as i64)
        }
    };
    Ok(match ty.as_str() {
        "y" if !negative && abs <= u8::MAX.into() => Value::Byte(abs as u8),
        "n" => match signed(i16::MAX as u64) {
            Some(v) => Value::Int16(v as i16),
            None => return out_of_range(),
        },
        "q" if !negative && abs <= u16::MAX.into() => Value::Uint16(abs as u16),
        "i" => match signed(i32::MAX as u64) {
            Some(v) => Value::Int32(v as i32),
            None => return out_of_range(),
        },
        "h" => match signed(i32::MAX as u64) {
            Some(v) => Value::Handle(v as i32),
            None => return out_of_range(),
        },
        "u" if !negative && abs <= u32::MAX.into() => Value::Uint32(abs as u32),
        "x" => match signed(i64::MAX as u64) {
            Some(v) => Value::Int64(v),
            None => return out_of_range(),
        },
        "t" if !negative => Value::Uint64(abs),
        "y" | "q" | "u" | "t" => return out_of_range(),
        _ => return type_error(ty),
    })
}

/// A hexadecimal floating-point number as `g_ascii_strtod` reads it: a
/// sign, `0x`, hexadecimal digits with an optional fraction, and an
/// optional binary exponent (`p`). `None` for any other text.
fn hex_double(token: &str) -> Option<f64> {
    let (negative, rest) = match token.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, token.strip_prefix('+').unwrap_or(token)),
    };
    let rest = rest
        .strip_prefix("0x")
        .or_else(|| rest.strip_prefix("0X"))?;
    let (mantissa, exponent) = match rest.split_once(['p', 'P']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (rest, None),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if whole.is_empty() && fraction.is_empty() {
        return None;
    }
    let mut value = 0f64;
    for c in whole.chars() {
        value = value * 16.0 + f64::from(c.to_digit(16)?);
    }
    let mut scale = 1f64;
    for c in fraction.chars() {
        scale /= 16.0;
        value += f64::from(c.to_digit(16)?) * scale;
    }
    if let Some(exponent) = exponent {
        let exponent: i32 = exponent.parse().ok()?;
        value *= 2f64.powi(exponent);
    }
    Some(if negative { -value } else { value })
}

/// Whether `s` is a D-Bus object path.
pub fn is_object_path(s: &str) -> bool {
    if s == "/" {
        return true;
    }
    let Some(rest) = s.strip_prefix('/') else {
        return false;
    };
    !rest.ends_with('/')
        && rest.split('/').all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
}

/// Whether `s` is a type signature: zero or more complete definite types
/// without maybes.
pub fn is_signature(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut pos = 0;
    while pos < bytes.len() {
        match scan(bytes, pos) {
            Some(len) => pos += len,
            None => return false,
        }
    }
    !s.contains(['m', '*', '?', 'r'])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(text: &str, ty: &str) -> Result<String, ParseError> {
        parse(text, &Type::parse(ty).unwrap()).map(|v| v.print())
    }

    #[test]
    fn typed_parsing_matches_glib() {
        assert_eq!(p("1", "d").unwrap(), "1.0");
        assert_eq!(p("uint32 600", "u").unwrap(), "uint32 600");
        assert_eq!(p("600", "u").unwrap(), "uint32 600");
        assert_eq!(p("0x10", "i").unwrap(), "16");
        assert_eq!(p("010", "i").unwrap(), "8");
        assert_eq!(p("-5", "x").unwrap(), "int64 -5");
        assert_eq!(p("int16 -3", "n").unwrap(), "int16 -3");
        assert_eq!(p("[]", "as").unwrap(), "@as []");
        assert_eq!(p("['a', \"it's\"]", "as").unwrap(), "['a', \"it's\"]");
        assert_eq!(
            p("<(1, 'x', [2.5, 3])>", "v").unwrap(),
            "<(1, 'x', [2.5, 3.0])>"
        );
        assert_eq!(p("just nothing", "mmi").unwrap(), "@mmi just nothing");
        assert_eq!(p("5", "mmi").unwrap(), "@mmi 5");
        assert_eq!(p("b'ab\\'c'", "ay").unwrap(), "b\"ab'c\"");
        assert_eq!(p("[byte 1, 2]", "ay").unwrap(), "[byte 0x01, 0x02]");
        assert_eq!(
            p("('k', {'a': <uint32 4>, 'b': <@as []>})", "(sa{sv})").unwrap(),
            "('k', {'a': <uint32 4>, 'b': <@as []>})"
        );
        assert_eq!(p("{'z', 2}", "{sd}").unwrap(), "{'z', 2.0}");
        assert_eq!(p("'/a/b'", "o").unwrap(), "objectpath '/a/b'");
        assert_eq!(p("'a\\sb'", "s").unwrap(), "'asb'");
        assert_eq!(p("'uni\\u00e9'", "s").unwrap(), "'uni\u{e9}'");
        assert_eq!(p("  'one'   ", "s").unwrap(), "'one'");
        assert_eq!(p("(1,)", "(i)").unwrap(), "(1,)");
        assert_eq!(p("()", "()").unwrap(), "()");
        // The declared type gives way to the known one, as in GLib.
        assert_eq!(p("uint32 5", "i").unwrap(), "5");
        assert_eq!(p("int32 4", "mi").unwrap(), "@mi 4");
        assert_eq!(p("int32 2", "d").unwrap(), "2.0");
    }

    #[test]
    fn invalid_texts_are_refused() {
        for (text, ty) in [
            ("5", "s"),
            ("'v'", "i"),
            ("", "s"),
            ("1.5", "i"),
            ("256", "y"),
            ("-1", "u"),
            ("uint32 5", "s"),
            ("'a' 'b'", "s"),
            ("[1,]", "ai"),
            ("(1)", "(i)"),
            ("+5", "i"),
            ("'unterminated", "s"),
            ("<[]>", "v"),
            ("<nothing>", "v"),
            ("2147483648", "i"),
            ("foo", "s"),
            ("'a/'", "o"),
        ] {
            assert!(p(text, ty).is_err(), "{text:?} as {ty}");
        }
    }

    #[test]
    fn numbers_are_read_as_glib_reads_them() {
        // The expected answers are GLib 2.88's: g_variant_parse, then
        // g_variant_print.
        let v = |text: &str| parse_untyped(text).map(|v| v.print());
        assert_eq!(v("-inf").unwrap(), "-inf");
        assert_eq!(v("-infinity").unwrap(), "-inf");
        assert_eq!(v("[-inf, 1.0]").unwrap(), "[-inf, 1.0]");
        assert_eq!(v("[-0x1e3, 1]").unwrap(), "[-483.0, 1.0]");
        assert_eq!(v("-0x1e3").unwrap(), "-483.0");
        assert_eq!(v("0X1e3").unwrap(), "483.0");
        assert_eq!(v("-0x1.8p3").unwrap(), "-12.0");
        // A hexadecimal integer written with 0x is an integer, e or not.
        assert_eq!(v("0x1e3").unwrap(), "483");
        assert_eq!(v("-0x10").unwrap(), "-16");
        assert_eq!(v("-1e3").unwrap(), "-1000.0");
        for text in [
            "-Infinity",
            "1E2",
            "-x",
            "0x",
            "-0x",
            "-5e",
            "0x.",
            "0X.p2",
            "-0X.",
            "--inf",
            "-+infinity",
            "--nan",
        ] {
            assert_eq!(
                v(text).unwrap_err().0,
                "invalid character in number",
                "{text}"
            );
        }
        assert_eq!(p("-inf", "d").unwrap(), "-inf");
        assert_eq!(p("-Infinity", "d").unwrap(), "-inf");
        assert_eq!(p("[-0x1e3]", "ad").unwrap(), "[-483.0]");
        assert_eq!(p("0x10", "d").unwrap(), "16.0");
        assert_eq!(p("-0x1e3", "i").unwrap(), "-483");
    }

    #[test]
    fn a_declared_type_counts_toward_the_nesting_limit() {
        // GLib allows 128 levels in all, the levels of a declared type
        // included.
        let nested = |n: usize, ty: &str| {
            parse_untyped(&format!("{}@{ty} []{}", "[".repeat(n), "]".repeat(n)))
        };
        assert!(nested(125, "aai").is_ok());
        assert!(nested(126, "ai").is_ok());
        for (n, ty) in [
            (125, "aaai"),
            (127, "ai"),
            (124, "aaaai"),
            (124, "a(ia{sv})"),
        ] {
            assert_eq!(
                nested(n, ty).unwrap_err().0,
                "type declaration recurses too deeply",
                "{n} {ty}"
            );
        }
        assert!(nested(123, "a(ia{sv})").is_ok());
    }

    #[test]
    fn inference_follows_glib_defaults() {
        let v = |text: &str| parse_untyped(text).map(|v| v.print());
        assert_eq!(v("[1, 2.5]").unwrap(), "[1.0, 2.5]");
        assert_eq!(v("(1, 'x')").unwrap(), "(1, 'x')");
        assert_eq!(v("@as []").unwrap(), "@as []");
        assert_eq!(v("[just 1, nothing]").unwrap(), "[@mi 1, nothing]");
        assert_eq!(v("{'a': 1}").unwrap(), "{'a': 1}");
        assert!(v("[]").is_err());
        assert!(v("[1, 'a']").is_err());
    }

    /// What `g_variant_parse` gives for `text` (as type `ty` with `P`,
    /// inferring one with `U`): the value as `g_variant_print` writes it,
    /// or `ERR` and the error's message without its position.
    fn answer(op: &str, ty: &str, text: &str) -> String {
        let parsed = match op {
            "P" => parse(text, &Type::of(ty)),
            _ => parse_untyped(text),
        };
        match parsed {
            Ok(value) => {
                // A value parsed as a type has that type.
                assert!(op == "U" || value.type_string() == ty, "{value:?} as {ty}");
                value.print()
            }
            Err(e) => format!("ERR {e}"),
        }
    }

    #[test]
    fn texts_parse_as_glib_parses_them() {
        // Each expected answer is GLib 2.88's, from `g_variant_parse` and
        // `g_variant_print`.
        for (op, ty, text, glib) in [
            ("U", "", "1 2", "ERR expected end of input"),
            (
                "P",
                "s",
                "'abc\u{0000}def'",
                "ERR unterminated string constant",
            ),
            ("P", "(si)", "@(si) ('a', 1)", "('a', 1)"),
            ("P", "a{sv}", "@a{sv} {}", "@a{sv} {}"),
            ("U", "", "@a{sv} {}", "@a{sv} {}"),
            ("U", "", "@(s(ii)) ('a', (1, 2))", "('a', (1, 2))"),
            ("P", "a{si}", "{}", "@a{si} {}"),
            ("U", "", "{}", "ERR unable to infer type"),
            ("P", "i", "nope", "ERR unknown keyword"),
            ("P", "i", "@zz 1", "ERR invalid type declaration"),
            ("P", "i", "@a* []", "ERR type declarations must be definite"),
            ("P", "b", "boolean true", "true"),
            ("P", "q", "uint16 7", "uint16 7"),
            ("P", "h", "handle 3", "handle 3"),
            ("P", "x", "int64 -4", "int64 -4"),
            ("P", "t", "uint64 5", "uint64 5"),
            ("P", "d", "double 1", "1.0"),
            ("P", "s", "string 'x'", "'x'"),
            ("P", "o", "objectpath '/x'", "objectpath '/x'"),
            ("P", "g", "signature 'as'", "signature 'as'"),
            ("U", "", "handle 3", "handle 3"),
            ("U", "", "uint16 7", "uint16 7"),
            ("U", "", "boolean true", "true"),
            ("U", "", "double 1", "1.0"),
            ("U", "", "signature 'as'", "signature 'as'"),
            (
                "P",
                "s",
                "'\\a\\b\\f\\n\\r\\t\\v'",
                "'\\a\\b\\f\\n\\r\\t\\v'",
            ),
            (
                "P",
                "s",
                "'\\u12'",
                "ERR invalid 4-character unicode escape",
            ),
            ("P", "s", "'\\U0001F600'", "'😀'"),
            (
                "P",
                "s",
                "'\\u0000'",
                "ERR invalid 4-character unicode escape",
            ),
            (
                "P",
                "s",
                "'\\uzzzz'",
                "ERR invalid 4-character unicode escape",
            ),
            ("P", "s", "'abc\\'", "ERR unterminated string constant"),
            ("P", "ay", "b'abc", "ERR unterminated string constant"),
            ("P", "ay", "b'abc\\'", "ERR unterminated string constant"),
            ("P", "ay", "b'\\101\\7\\1234'", "b'A\\007S4'"),
            (
                "P",
                "ay",
                "b'\\a\\b\\f\\n\\r\\t\\v\\q'",
                "b'\\007\\b\\f\\n\\r\\t\\vq'",
            ),
            ("P", "s", "true", "ERR can not parse as value of type 's'"),
            ("P", "b", "1", "ERR can not parse as value of type 'b'"),
            ("P", "g", "'zz'", "ERR not a valid signature"),
            ("P", "g", "'a{sv}'", "signature 'a{sv}'"),
            ("P", "g", "'m'", "ERR not a valid signature"),
            ("P", "s", "b'x'", "ERR can not parse as value of type 's'"),
            ("P", "s", "[1]", "ERR can not parse as value of type 's'"),
            (
                "P",
                "ai",
                "[1, 'a']",
                "ERR can not parse as value of type 'i'",
            ),
            ("P", "s", "(1,)", "ERR can not parse as value of type 's'"),
            (
                "P",
                "(ii)",
                "(1,)",
                "ERR can not parse as value of type '(ii)'",
            ),
            ("P", "s", "{1, 2}", "ERR can not parse as value of type 's'"),
            (
                "P",
                "{si}",
                "{'a', 'b'}",
                "ERR can not parse as value of type 'i'",
            ),
            (
                "P",
                "s",
                "{'a': 1}",
                "ERR can not parse as value of type 's'",
            ),
            (
                "P",
                "as",
                "{'a': 1}",
                "ERR can not parse as value of type 'as'",
            ),
            (
                "P",
                "a{si}",
                "{'a': 'b'}",
                "ERR can not parse as value of type 'i'",
            ),
            ("P", "s", "<1>", "ERR can not parse as value of type 's'"),
            ("P", "i", "just 1", "ERR can not parse as value of type 'i'"),
            (
                "P",
                "mi",
                "just 'a'",
                "ERR can not parse as value of type 'i'",
            ),
            ("U", "", "true", "true"),
            ("U", "", "b'x'", "b'x'"),
            ("U", "", "{'a', 1}", "{'a', 1}"),
            (
                "U",
                "",
                "{[1], 2}",
                "ERR dictionary keys must have basic types",
            ),
            (
                "U",
                "",
                "{[1]: 2}",
                "ERR dictionary keys must have basic types",
            ),
            ("U", "", "<1>", "<1>"),
            ("U", "", "[<1>, <'a'>]", "[<1>, <'a'>]"),
            ("U", "", "[[], [1]]", "[@ai [], [1]]"),
            ("U", "", "[[], [(1, 'a')]]", "[@a(is) [], [(1, 'a')]]"),
            ("U", "", "[{}, {'a': 1}]", "[@a{si} {}, {'a': 1}]"),
            ("U", "", "[nothing, [1]]", "[@mai nothing, [1]]"),
            ("U", "", "[1, just 2]", "[@mi 1, 2]"),
            ("U", "", "[just 1, 2]", "[@mi 1, 2]"),
            ("U", "", "['a', @o '/x']", "ERR not a valid object path"),
            ("U", "", "[@o '/x', 'a']", "ERR not a valid object path"),
            ("U", "", "[1, @y 2]", "[byte 0x01, 0x02]"),
            ("U", "", "[@t 1, 2]", "[uint64 1, 2]"),
            ("U", "", "nothing", "ERR unable to infer type"),
            ("U", "", "[nothing]", "ERR unable to infer type"),
            (
                "U",
                "",
                "[(1, 'a'), (2,)]",
                "ERR unable to find a common type",
            ),
            (
                "U",
                "",
                "[(1,), (2, 3)]",
                "ERR unable to find a common type",
            ),
            ("P", "d", "inf", "inf"),
            ("P", "d", "nan", "nan"),
            ("P", "d", "1.2.3", "ERR invalid character in number"),
            ("P", "d", "1e999", "ERR number too big for any type"),
            ("P", "d", "1e5", "100000.0"),
            ("P", "n", "40000", "ERR number out of range for type 'n'"),
            ("P", "n", "-32768", "int16 -32768"),
            ("P", "n", "-32769", "ERR number out of range for type 'n'"),
            (
                "P",
                "q",
                "uint16 70000",
                "ERR number out of range for type 'q'",
            ),
            ("P", "q", "-1", "ERR number out of range for type 'q'"),
            (
                "P",
                "h",
                "2147483648",
                "ERR number out of range for type 'h'",
            ),
            ("P", "h", "-2147483648", "handle -2147483648"),
            (
                "P",
                "x",
                "9223372036854775808",
                "ERR number out of range for type 'x'",
            ),
            (
                "P",
                "x",
                "-9223372036854775808",
                "int64 -9223372036854775808",
            ),
            (
                "P",
                "t",
                "18446744073709551615",
                "uint64 18446744073709551615",
            ),
            ("P", "t", "-1", "ERR number out of range for type 't'"),
            ("P", "y", "0x", "ERR invalid character in number"),
            ("P", "i", "0xg", "ERR invalid character in number"),
            ("P", "i", "08", "ERR invalid character in number"),
            ("P", "i", "-0", "0"),
            ("P", "s", "1", "ERR can not parse as value of type 's'"),
            ("P", "o", "'/'", "objectpath '/'"),
            ("P", "o", "'/a//b'", "ERR not a valid object path"),
            ("P", "o", "'a'", "ERR not a valid object path"),
            ("P", "o", "'/a/'", "ERR not a valid object path"),
            ("P", "o", "'/a-b'", "ERR not a valid object path"),
            ("U", "", "[1, 1e3]", "[1.0, 1000.0]"),
            ("U", "", "[0x1e3]", "[483]"),
            ("U", "", "[1.5e3]", "[1500.0]"),
            ("U", "", "[inf, 1]", "[inf, 1.0]"),
            ("U", "", "[nan]", "[nan]"),
            ("P", "as", "@a\u{0000}s []", "ERR invalid type declaration"),
            ("P", "s", "'ab\\", "ERR unterminated string constant"),
            ("U", "", "[1, just 2]", "[@mi 1, 2]"),
            ("U", "", "{'a': 1, 'b': 2}", "{'a': 1, 'b': 2}"),
            (
                "U",
                "",
                "{'a': 1, 2: 2}",
                "ERR unable to find a common type",
            ),
            ("U", "", "[{'a', 1}, {'b', 2}]", "{'a': 1, 'b': 2}"),
            ("U", "", "[b'a', b'bc']", "[b'a', b'bc']"),
            ("U", "", "[[1], [just 2]]", "[[@mi 1], [2]]"),
            (
                "U",
                "",
                "[(1, nothing), (nothing, 'a')]",
                "[(@mi 1, @ms nothing), (nothing, 'a')]",
            ),
            ("U", "", "[{'a': 1}, {}]", "[{'a': 1}, {}]"),
            ("U", "", "[@a{sv} {}, {}]", "[@a{sv} {}, {}]"),
            ("U", "", "[@ay [], b'x']", "[@ay [], b'x']"),
            ("P", "b", "true", "true"),
            ("P", "b", "false", "false"),
            ("P", "y", "7", "byte 0x07"),
            ("P", "n", "-7", "int16 -7"),
            ("P", "q", "7", "uint16 7"),
            ("P", "i", "7", "7"),
            ("P", "u", "7", "uint32 7"),
            ("P", "x", "7", "int64 7"),
            ("P", "t", "7", "uint64 7"),
            ("P", "h", "7", "handle 7"),
            ("P", "d", "nan", "nan"),
            ("P", "d", "-1.5", "-1.5"),
            ("P", "s", "'x'", "'x'"),
            ("P", "o", "'/a'", "objectpath '/a'"),
            ("P", "g", "'a{sv}'", "signature 'a{sv}'"),
            ("P", "v", "<byte 1>", "<byte 0x01>"),
            ("P", "ao", "['/a', '/b']", "[objectpath '/a', '/b']"),
            ("P", "ag", "['s', 'i']", "[signature 's', 'i']"),
            ("P", "aq", "[1, 2]", "[uint16 1, 2]"),
            ("P", "at", "[1, 2]", "[uint64 1, 2]"),
            ("P", "ah", "[1, 2]", "[handle 1, 2]"),
            ("P", "an", "[1, 2]", "[int16 1, 2]"),
            ("P", "ax", "[1, 2]", "[int64 1, 2]"),
            ("P", "ab", "[true, false]", "[true, false]"),
            ("P", "ad", "[1, 2]", "[1.0, 2.0]"),
            ("P", "aas", "[['a'], []]", "[['a'], []]"),
            ("P", "a{si}", "{'a': 1, 'b': 2}", "{'a': 1, 'b': 2}"),
            ("P", "{si}", "{'a', 1}", "{'a', 1}"),
            ("P", "a{yv}", "{1: <2>}", "{byte 0x01: <2>}"),
            (
                "P",
                "(yqtgh)",
                "(1, 2, 3, 'i', 4)",
                "(byte 0x01, uint16 2, uint64 3, signature 'i', handle 4)",
            ),
            ("P", "v", "<{'a', 1}>", "<{'a', 1}>"),
            ("P", "v", "<[{1, 'x'}]>", "<{1: 'x'}>"),
            (
                "P",
                "s",
                "'\\a\\b\\f\\n\\r\\t\\v'",
                "'\\a\\b\\f\\n\\r\\t\\v'",
            ),
            ("P", "s", "'\\U000e0001'", "'\\U000e0001'"),
            ("P", "s", "'\\u0007x'", "'\\ax'"),
            ("P", "s", "'\\U0001F600'", "'😀'"),
            ("P", "s", "'\\ufdd0'", "'\\ufdd0'"),
            (
                "P",
                "ay",
                "b'\\b\\f\\n\\r\\t\\v\\\\x\"'",
                "b'\\b\\f\\n\\r\\t\\v\\\\x\\\"'",
            ),
            ("P", "ay", "b'\\001\\177\\200'", "b'\\001\\177\\200'"),
            ("P", "ay", "b'q\"\\''", "b\"q\\\"'\""),
            ("P", "mo", "'/a'", "@mo '/a'"),
            ("P", "as", "['it\\'s', 'a\"b']", "[\"it's\", 'a\"b']"),
            ("P", "(iai)", "(1, @ai)", "ERR expected value"),
            (
                "P",
                "(ii)",
                "(1, 'a')",
                "ERR can not parse as value of type 'i'",
            ),
        ] {
            assert_eq!(answer(op, ty, text), glib, "{op} {ty} {text:?}");
        }
        // `-inf` as GLib reads it, as the number parser has it (the
        // tokenizer does not hand it over yet).
        assert_eq!(
            number("-inf", &Type::of("d")),
            Ok(Value::Double(f64::NEG_INFINITY))
        );
        // Tokens the tokenizer never makes: a string ending in a lone
        // backslash, and bytes that are not UTF-8.
        assert_eq!(
            unescape_string(b"'ab\\'"),
            err("unterminated string constant")
        );
        assert_eq!(unescape_string(b"'\xff'"), err("invalid UTF-8 in string"));
        assert_eq!(
            unescape_bytes(b"b'ab\\'"),
            err("unterminated string constant")
        );
        // Refused as GLib refuses them, with other words.
        let deep = |inner: &str, n: usize| format!("{}{inner}{}", "[".repeat(n), "]".repeat(n));
        // The deepest nesting GLib reads.
        assert_eq!(answer("U", "", &deep("1", 127)), deep("1", 127));
        for (ty, text) in [
            ("d", "Infinity".to_owned()),
            ("i", "99999999999999999999".to_owned()),
            ("", deep("1", 128)),
            ("", deep("@aaaaaaaaaai []", 120)),
        ] {
            let op = if ty.is_empty() { "U" } else { "P" };
            assert!(answer(op, ty, &text).starts_with("ERR "), "{text}");
        }
    }
}
