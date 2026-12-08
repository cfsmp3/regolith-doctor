//! GVariant values and their text form as `g_variant_print` writes it.

use std::cmp::Ordering;
use std::fmt::Write as _;

use super::ty::Type;

/// One GVariant value.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// `b`
    Bool(bool),
    /// `y`
    Byte(u8),
    /// `n`
    Int16(i16),
    /// `q`
    Uint16(u16),
    /// `i`
    Int32(i32),
    /// `u`
    Uint32(u32),
    /// `x`
    Int64(i64),
    /// `t`
    Uint64(u64),
    /// `h`
    Handle(i32),
    /// `d`
    Double(f64),
    /// `s`
    String(String),
    /// `o`
    ObjectPath(String),
    /// `g`
    Signature(String),
    /// `v`
    Variant(Box<Value>),
    /// A maybe value with its own (maybe) type: `nothing` or `just` a
    /// value of the element type.
    Maybe(Type, Option<Box<Value>>),
    /// An array with its own (array) type.
    Array(Type, Vec<Value>),
    /// A tuple.
    Tuple(Vec<Value>),
    /// A dictionary entry: key and value.
    DictEntry(Box<Value>, Box<Value>),
}

impl Value {
    /// The value's type.
    pub fn ty(&self) -> Type {
        Type::parse(&self.type_string()).expect("values have valid types")
    }

    /// The value's type string.
    pub fn type_string(&self) -> String {
        match self {
            Value::Bool(_) => "b".into(),
            Value::Byte(_) => "y".into(),
            Value::Int16(_) => "n".into(),
            Value::Uint16(_) => "q".into(),
            Value::Int32(_) => "i".into(),
            Value::Uint32(_) => "u".into(),
            Value::Int64(_) => "x".into(),
            Value::Uint64(_) => "t".into(),
            Value::Handle(_) => "h".into(),
            Value::Double(_) => "d".into(),
            Value::String(_) => "s".into(),
            Value::ObjectPath(_) => "o".into(),
            Value::Signature(_) => "g".into(),
            Value::Variant(_) => "v".into(),
            Value::Maybe(ty, _) | Value::Array(ty, _) => ty.as_str().to_owned(),
            Value::Tuple(items) => {
                let inner: String = items.iter().map(Value::type_string).collect();
                format!("({inner})")
            }
            Value::DictEntry(k, v) => format!("{{{}{}}}", k.type_string(), v.type_string()),
        }
    }

    /// The string of an `s`, `o` or `g` value.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) | Value::ObjectPath(s) | Value::Signature(s) => Some(s),
            _ => None,
        }
    }

    /// The strings of an array of strings.
    pub fn as_strs(&self) -> Option<Vec<&str>> {
        match self {
            Value::Array(_, items) => items.iter().map(Value::as_str).collect(),
            _ => None,
        }
    }

    /// The value of a number as a double, for numeric types.
    pub fn as_f64(&self) -> Option<f64> {
        Some(match *self {
            Value::Byte(v) => v.into(),
            Value::Int16(v) => v.into(),
            Value::Uint16(v) => v.into(),
            Value::Int32(v) | Value::Handle(v) => v.into(),
            Value::Uint32(v) => v.into(),
            Value::Int64(v) => v as f64,
            Value::Uint64(v) => v as f64,
            Value::Double(v) => v,
            _ => return None,
        })
    }

    /// Compares two numbers of the same type; `None` for anything else.
    pub fn compare(&self, other: &Value) -> Option<Ordering> {
        Some(match (self, other) {
            (Value::Byte(a), Value::Byte(b)) => a.cmp(b),
            (Value::Int16(a), Value::Int16(b)) => a.cmp(b),
            (Value::Uint16(a), Value::Uint16(b)) => a.cmp(b),
            (Value::Int32(a), Value::Int32(b)) | (Value::Handle(a), Value::Handle(b)) => a.cmp(b),
            (Value::Uint32(a), Value::Uint32(b)) => a.cmp(b),
            (Value::Int64(a), Value::Int64(b)) => a.cmp(b),
            (Value::Uint64(a), Value::Uint64(b)) => a.cmp(b),
            (Value::Double(a), Value::Double(b)) => a.partial_cmp(b)?,
            _ => return None,
        })
    }

    /// Whether two values are the same value, as `g_variant_equal` decides
    /// (doubles compare by their bits).
    pub fn same(&self, other: &Value) -> bool {
        self.type_string() == other.type_string() && self.print() == other.print()
    }

    /// The text form with type annotations where the text alone would be
    /// read as another type: exactly what `gsettings get` prints.
    pub fn print(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, true);
        out
    }

    fn write(&self, out: &mut String, annotate: bool) {
        match self {
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Byte(v) => {
                if annotate {
                    out.push_str("byte ");
                }
                let _ = write!(out, "0x{v:02x}");
            }
            Value::Int16(v) => annotated(out, annotate, "int16 ", v),
            Value::Uint16(v) => annotated(out, annotate, "uint16 ", v),
            Value::Int32(v) => annotated(out, false, "", v),
            Value::Uint32(v) => annotated(out, annotate, "uint32 ", v),
            Value::Int64(v) => annotated(out, annotate, "int64 ", v),
            Value::Uint64(v) => annotated(out, annotate, "uint64 ", v),
            Value::Handle(v) => annotated(out, annotate, "handle ", v),
            Value::Double(v) => out.push_str(&print_double(*v)),
            Value::String(s) => write_string(out, s),
            Value::ObjectPath(s) => {
                if annotate {
                    out.push_str("objectpath ");
                }
                let _ = write!(out, "'{s}'");
            }
            Value::Signature(s) => {
                if annotate {
                    out.push_str("signature ");
                }
                let _ = write!(out, "'{s}'");
            }
            Value::Variant(inner) => {
                out.push('<');
                inner.write(out, true);
                out.push('>');
            }
            Value::Maybe(ty, inner) => self.write_maybe(out, annotate, ty, inner.as_deref()),
            Value::Array(ty, items) => write_array(out, annotate, ty, items),
            Value::Tuple(items) => {
                out.push('(');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    item.write(out, annotate);
                }
                if items.len() == 1 {
                    out.push(',');
                }
                out.push(')');
            }
            Value::DictEntry(k, v) => {
                out.push('{');
                k.write(out, annotate);
                out.push_str(", ");
                v.write(out, annotate);
                out.push('}');
            }
        }
    }

    fn write_maybe(&self, out: &mut String, annotate: bool, ty: &Type, inner: Option<&Value>) {
        if annotate {
            let _ = write!(out, "@{ty} ");
        }
        if inner.is_none() {
            out.push_str("nothing");
            return;
        }
        // `just` is left out where the text is unambiguous: only a Nothing
        // nested inside needs the `just`s that lead to it.
        let mut depth = 0;
        let mut base = ty.clone();
        while base.is_maybe() {
            depth += 1;
            base = base.element();
        }
        let mut element = Some(self);
        let mut i = 0;
        while i < depth {
            element = match element {
                Some(Value::Maybe(_, Some(child))) => Some(child.as_ref()),
                _ => None,
            };
            i += 1;
            if element.is_none() {
                break;
            }
        }
        match element {
            Some(value) => value.write(out, false),
            None => {
                for _ in 1..i {
                    out.push_str("just ");
                }
                out.push_str("nothing");
            }
        }
    }
}

fn annotated(out: &mut String, annotate: bool, prefix: &str, value: &impl std::fmt::Display) {
    if annotate {
        out.push_str(prefix);
    }
    let _ = write!(out, "{value}");
}

fn write_array(out: &mut String, annotate: bool, ty: &Type, items: &[Value]) {
    let element = ty.element();
    if items.is_empty() {
        if annotate {
            let _ = write!(out, "@{ty} ");
        }
        out.push_str(if element.is_dict_entry() { "{}" } else { "[]" });
        return;
    }
    if element.is_dict_entry() {
        out.push('{');
        let mut annotate = annotate;
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            if let Value::DictEntry(k, v) = item {
                k.write(out, annotate);
                out.push_str(": ");
                v.write(out, annotate);
            }
            annotate = false;
        }
        out.push('}');
        return;
    }
    if element.as_str() == "y" {
        let bytes: Vec<u8> = items
            .iter()
            .map(|b| match b {
                Value::Byte(b) => *b,
                _ => 0,
            })
            .collect();
        if bytes.last() == Some(&0) && !bytes[..bytes.len() - 1].contains(&0) {
            write_bytestring(out, &bytes[..bytes.len() - 1]);
            return;
        }
    }
    out.push('[');
    let mut annotate = annotate;
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        item.write(out, annotate);
        annotate = false;
    }
    out.push(']');
}

/// A bytestring as `b'...'`, escaped as `g_strescape` does; double quotes
/// when the bytes hold a `'`.
fn write_bytestring(out: &mut String, bytes: &[u8]) {
    let quote = if bytes.contains(&b'\'') { '"' } else { '\'' };
    out.push('b');
    out.push(quote);
    for &b in bytes {
        match b {
            0x08 => out.push_str("\\b"),
            0x0c => out.push_str("\\f"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x0b => out.push_str("\\v"),
            b'\\' => out.push_str("\\\\"),
            b'"' => out.push_str("\\\""),
            b if !(0x20..0x7f).contains(&b) => {
                let _ = write!(out, "\\{:03o}", b);
            }
            b => out.push(char::from(b)),
        }
    }
    out.push(quote);
}

/// A string in quotes: `'` unless the string holds one, then `"`. The
/// quote and backslash are escaped, characters that are not printable
/// are written as escapes.
fn write_string(out: &mut String, s: &str) {
    let quote = if s.contains('\'') { '"' } else { '\'' };
    out.push(quote);
    for c in s.chars() {
        if c == quote || c == '\\' {
            out.push('\\');
        }
        if is_printable(c) {
            out.push(c);
            continue;
        }
        out.push('\\');
        match c {
            '\u{7}' => out.push('a'),
            '\u{8}' => out.push('b'),
            '\u{c}' => out.push('f'),
            '\n' => out.push('n'),
            '\r' => out.push('r'),
            '\t' => out.push('t'),
            '\u{b}' => out.push('v'),
            c if (c as u32) < 0x10000 => {
                let _ = write!(out, "u{:04x}", c as u32);
            }
            c => {
                let _ = write!(out, "U{:08x}", c as u32);
            }
        }
    }
    out.push(quote);
}

/// Whether GLib counts a character as printable: not a control or format
/// character and not a noncharacter.
fn is_printable(c: char) -> bool {
    let c = c as u32;
    const FORMAT: &[(u32, u32)] = &[
        (0x00ad, 0x00ad),
        (0x0600, 0x0605),
        (0x061c, 0x061c),
        (0x06dd, 0x06dd),
        (0x070f, 0x070f),
        (0x0890, 0x0891),
        (0x08e2, 0x08e2),
        (0x180e, 0x180e),
        (0x200b, 0x200f),
        (0x202a, 0x202e),
        (0x2060, 0x2064),
        (0x2066, 0x206f),
        (0xfeff, 0xfeff),
        (0xfff9, 0xfffb),
        (0x110bd, 0x110bd),
        (0x110cd, 0x110cd),
        (0x13430, 0x1343f),
        (0x1bca0, 0x1bca3),
        (0x1d173, 0x1d17a),
        (0xe0001, 0xe0001),
        (0xe0020, 0xe007f),
    ];
    let control = c < 0x20 || (0x7f..0xa0).contains(&c);
    let noncharacter = (0xfdd0..=0xfdef).contains(&c) || (c & 0xfffe) == 0xfffe;
    !control && !noncharacter && !FORMAT.iter().any(|&(lo, hi)| (lo..=hi).contains(&c))
}

/// A double as `g_variant_print` writes it: `%.17g`, with `.0` added when
/// the text would read as an integer.
pub fn print_double(v: f64) -> String {
    let mut text = format_g17(v);
    if !text.contains(['.', 'e', 'n', 'N']) {
        text.push_str(".0");
    }
    text
}

/// `printf("%.17g", v)` as glibc writes it.
fn format_g17(v: f64) -> String {
    let sign = if v.is_sign_negative() { "-" } else { "" };
    if v.is_nan() {
        return format!("{sign}nan");
    }
    if v.is_infinite() {
        return format!("{sign}inf");
    }
    if v == 0.0 {
        return format!("{sign}0");
    }
    const PRECISION: i32 = 17;
    let sci = format!("{:.*e}", (PRECISION - 1) as usize, v.abs());
    let (mantissa, exponent) = sci.split_once('e').expect("exponent form");
    let exponent: i32 = exponent.parse().expect("an integer exponent");
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    if !(-4..PRECISION).contains(&exponent) {
        let mut text = String::from(&digits[..1]);
        let rest = digits[1..].trim_end_matches('0');
        if !rest.is_empty() {
            text.push('.');
            text.push_str(rest);
        }
        let exp_sign = if exponent < 0 { '-' } else { '+' };
        return format!("{sign}{text}e{exp_sign}{:02}", exponent.abs());
    }
    let (int, frac) = if exponent >= 0 {
        let split = exponent as usize + 1;
        (digits[..split].to_owned(), digits[split..].to_owned())
    } else {
        let zeros = "0".repeat((-exponent - 1) as usize);
        ("0".to_owned(), format!("{zeros}{digits}"))
    };
    let frac = frac.trim_end_matches('0');
    if frac.is_empty() {
        format!("{sign}{int}")
    } else {
        format!("{sign}{int}.{frac}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strs(items: &[&str]) -> Value {
        Value::Array(
            Type::of("as"),
            items.iter().map(|s| Value::String((*s).into())).collect(),
        )
    }

    #[test]
    fn doubles_print_like_glib() {
        for (v, text) in [
            (0.1, "0.10000000000000001"),
            (1.25, "1.25"),
            (1.0, "1.0"),
            (1e20, "1e+20"),
            (-0.0, "-0.0"),
            (0.0, "0.0"),
            (1e-5, "1.0000000000000001e-05"),
            (123456789.0, "123456789.0"),
            (f64::INFINITY, "inf"),
            (2.5, "2.5"),
            (1e16, "10000000000000000.0"),
            (1e17, "1e+17"),
            (0.0001, "0.0001"),
        ] {
            assert_eq!(print_double(v), text, "{v}");
        }
    }

    #[test]
    fn annotations_appear_where_gsettings_prints_them() {
        assert_eq!(Value::Uint32(300).print(), "uint32 300");
        assert_eq!(Value::Int32(-3).print(), "-3");
        assert_eq!(strs(&[]).print(), "@as []");
        assert_eq!(Value::Array(Type::of("a(ss)"), vec![]).print(), "@a(ss) []");
        assert_eq!(strs(&["a", "it's"]).print(), "['a', \"it's\"]");
        let arr = Value::Array(Type::of("au"), vec![Value::Uint32(1), Value::Uint32(2)]);
        assert_eq!(arr.print(), "[uint32 1, 2]");
        let v = Value::Variant(Box::new(strs(&[])));
        assert_eq!(v.print(), "<@as []>");
        assert_eq!(Value::Tuple(vec![Value::Int32(1)]).print(), "(1,)");
        assert_eq!(Value::Tuple(vec![]).print(), "()");
        assert_eq!(Value::ObjectPath("/a".into()).print(), "objectpath '/a'");
    }

    #[test]
    fn maybes_drop_just_unless_a_nothing_is_nested() {
        let mi = Type::of("mi");
        let mmi = Type::of("mmi");
        let five = Value::Maybe(
            mmi.clone(),
            Some(Box::new(Value::Maybe(
                mi.clone(),
                Some(Box::new(Value::Int32(5))),
            ))),
        );
        assert_eq!(five.print(), "@mmi 5");
        let just_nothing = Value::Maybe(mmi.clone(), Some(Box::new(Value::Maybe(mi, None))));
        assert_eq!(just_nothing.print(), "@mmi just nothing");
        assert_eq!(Value::Maybe(mmi, None).print(), "@mmi nothing");
    }

    #[test]
    fn strings_and_bytestrings_escape_like_glib() {
        assert_eq!(Value::String("tab\there".into()).print(), "'tab\\there'");
        assert_eq!(
            Value::String("uni\u{e9} \u{200b} end".into()).print(),
            "'uni\u{e9} \\u200b end'"
        );
        assert_eq!(Value::String("a\\b".into()).print(), "'a\\\\b'");
        let bytes =
            |b: &[u8]| Value::Array(Type::of("ay"), b.iter().map(|&b| Value::Byte(b)).collect());
        assert_eq!(bytes(b"ab'c\0").print(), "b\"ab'c\"");
        assert_eq!(bytes(b"x\ty\0").print(), "b'x\\ty'");
        assert_eq!(bytes(b"\x01\0").print(), "b'\\001'");
        assert_eq!(bytes(&[1, 2]).print(), "[byte 0x01, 0x02]");
        assert_eq!(bytes(&[]).print(), "@ay []");
    }

    #[test]
    fn numbers_read_as_doubles_and_compare_within_their_type() {
        let numbers = [
            Value::Byte(200),
            Value::Int16(-3),
            Value::Uint16(3),
            Value::Int32(-4),
            Value::Handle(4),
            Value::Uint32(5),
            Value::Int64(-6),
            Value::Uint64(6),
            Value::Double(0.5),
        ];
        let doubles: Vec<Option<f64>> = numbers.iter().map(Value::as_f64).collect();
        assert_eq!(
            doubles,
            [200.0, -3.0, 3.0, -4.0, 4.0, 5.0, -6.0, 6.0, 0.5].map(Some)
        );
        for n in &numbers {
            assert_eq!(n.compare(n), Some(Ordering::Equal), "{n:?}");
        }
        assert_eq!(
            Value::Uint64(1).compare(&Value::Uint64(2)),
            Some(Ordering::Less)
        );
        assert_eq!(Value::Double(f64::NAN).compare(&Value::Double(1.0)), None);
        // Different types, or no number at all.
        assert_eq!(Value::Int32(1).compare(&Value::Uint32(1)), None);
        assert_eq!(Value::Bool(true).as_f64(), None);
        assert_eq!(Value::Bool(true).as_str(), None);
        assert_eq!(Value::Bool(true).as_strs(), None);
        assert_eq!(Value::Signature("as".into()).as_str(), Some("as"));
        assert_eq!(strs(&["a"]).as_strs(), Some(vec!["a"]));
        assert!(Value::Double(f64::NAN).same(&Value::Double(f64::NAN)));
        assert!(!Value::Int32(1).same(&Value::Uint32(1)));
        assert_eq!(print_double(-f64::NAN), "-nan");
    }

    #[test]
    fn items_that_do_not_fit_their_array_print_as_far_as_they_can() {
        // Values built by hand, not read: an entry list holding no entry,
        // a byte array holding another number.
        let entries = Value::Array(Type::of("a{si}"), vec![Value::Int32(1)]);
        assert_eq!(entries.print(), "{}");
        let bytes = Value::Array(Type::of("ay"), vec![Value::Int32(7), Value::Byte(0)]);
        assert_eq!(bytes.print(), "[7, 0x00]");
    }
}
