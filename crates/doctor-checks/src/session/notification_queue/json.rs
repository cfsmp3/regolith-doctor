//! The JSON dialect used for Rofication's Python queue. Preserve source
//! spans for lossless edits and return the offending byte offset for syntax.

#[derive(Debug)]
pub(super) struct Node<'a> {
    pub(super) offset: usize,
    pub(super) text: &'a str,
    pub(super) value: Value<'a>,
}

#[derive(Debug)]
pub(super) enum Value<'a> {
    Null,
    Bool(bool),
    Number(f64),
    // Escaped lone surrogates are valid in this decoder.
    String(Vec<u16>),
    Array(Vec<Node<'a>>),
    Object(Vec<(Vec<u16>, Node<'a>)>),
}

pub(super) fn line(bytes: &[u8], offset: usize) -> u32 {
    1 + bytes[..offset]
        .iter()
        .filter(|&&byte| byte == b'\n')
        .count() as u32
}

pub(super) fn parse(text: &str) -> Result<Node<'_>, usize> {
    let mut parser = Parser { text, pos: 0 };
    let node = parser.value(0)?;
    parser.space();
    if parser.pos == text.len() {
        Ok(node)
    } else {
        Err(parser.pos)
    }
}

struct Parser<'a> {
    text: &'a str,
    pos: usize,
}

impl<'a> Parser<'a> {
    fn current(&self) -> Option<u8> {
        self.text.as_bytes().get(self.pos).copied()
    }

    fn space(&mut self) {
        while matches!(self.current(), Some(b' ' | b'\r' | b'\n' | b'\t')) {
            self.pos += 1;
        }
    }

    fn take(&mut self, byte: u8) -> bool {
        let matches = self.current() == Some(byte);
        self.pos += usize::from(matches);
        matches
    }

    fn expect(&mut self, byte: u8) -> Result<(), usize> {
        self.take(byte).then_some(()).ok_or(self.pos)
    }

    fn value(&mut self, depth: usize) -> Result<Node<'a>, usize> {
        self.space();
        let offset = self.pos;
        // Bound nested input before recursive descent.
        if depth >= 1000 {
            return Err(offset);
        }
        let value = match self.current() {
            Some(b'[') => Value::Array(self.array(depth + 1)?),
            Some(b'{') => Value::Object(self.object(depth + 1)?),
            Some(b'"') => Value::String(self.string()?),
            Some(b'n') => self.literal("null", Value::Null)?,
            Some(b't') => self.literal("true", Value::Bool(true))?,
            Some(b'f') => self.literal("false", Value::Bool(false))?,
            Some(b'N') => self.literal("NaN", Value::Number(f64::NAN))?,
            Some(b'I') => self.literal("Infinity", Value::Number(f64::INFINITY))?,
            Some(b'-') if self.text[self.pos..].starts_with("-Infinity") => {
                self.literal("-Infinity", Value::Number(f64::NEG_INFINITY))?
            }
            Some(b'-' | b'0'..=b'9') => Value::Number(self.number()?),
            _ => return Err(offset),
        };
        Ok(Node {
            offset,
            text: &self.text[offset..self.pos],
            value,
        })
    }

    fn literal(&mut self, literal: &str, value: Value<'a>) -> Result<Value<'a>, usize> {
        if self.text[self.pos..].starts_with(literal) {
            self.pos += literal.len();
            Ok(value)
        } else {
            Err(self.pos)
        }
    }

    fn array(&mut self, depth: usize) -> Result<Vec<Node<'a>>, usize> {
        self.pos += 1;
        self.space();
        let mut entries = Vec::new();
        if self.take(b']') {
            return Ok(entries);
        }
        loop {
            entries.push(self.value(depth)?);
            self.space();
            if self.take(b']') {
                return Ok(entries);
            }
            self.expect(b',')?;
        }
    }

    fn object(&mut self, depth: usize) -> Result<Vec<(Vec<u16>, Node<'a>)>, usize> {
        self.pos += 1;
        self.space();
        let mut fields = Vec::new();
        if self.take(b'}') {
            return Ok(fields);
        }
        loop {
            let key = self.string()?;
            self.space();
            self.expect(b':')?;
            fields.push((key, self.value(depth)?));
            self.space();
            if self.take(b'}') {
                return Ok(fields);
            }
            self.expect(b',')?;
            self.space();
        }
    }

    fn digits(&mut self) {
        while self.current().is_some_and(|byte| byte.is_ascii_digit()) {
            self.pos += 1;
        }
    }

    fn number(&mut self) -> Result<f64, usize> {
        let start = self.pos;
        self.take(b'-');
        match self.current() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => self.digits(),
            _ => return Err(start),
        }
        let integer_end = self.pos;
        if self.take(b'.') {
            let fraction = self.pos;
            self.digits();
            if self.pos == fraction {
                self.pos = integer_end;
            }
        }
        let significand_end = self.pos;
        if self.take(b'e') || self.take(b'E') {
            if !self.take(b'+') {
                self.take(b'-');
            }
            let exponent = self.pos;
            self.digits();
            if self.pos == exponent {
                self.pos = significand_end;
            }
        }
        self.text[start..self.pos].parse().map_err(|_| start)
    }

    fn string(&mut self) -> Result<Vec<u16>, usize> {
        let start = self.pos;
        self.expect(b'"')?;
        let mut text = Vec::new();
        loop {
            match self.current() {
                None => return Err(start),
                Some(b'"') => {
                    self.pos += 1;
                    return Ok(text);
                }
                Some(b'\\') => text.push(self.escape(start)?),
                Some(0..=0x1f) => return Err(self.pos),
                Some(_) => {
                    let ch = self.text[self.pos..].chars().next().expect("current byte");
                    text.extend_from_slice(ch.encode_utf16(&mut [0; 2]));
                    self.pos += ch.len_utf8();
                }
            }
        }
    }

    fn escape(&mut self, opening_quote: usize) -> Result<u16, usize> {
        let slash = self.pos;
        self.pos += 1;
        let Some(byte) = self.current() else {
            return Err(opening_quote);
        };
        self.pos += 1;
        Ok(match byte {
            b'"' | b'\\' | b'/' => u16::from(byte),
            b'b' => 8,
            b'f' => 12,
            b'n' => 10,
            b'r' => 13,
            b't' => 9,
            b'u' => {
                let u = self.pos - 1;
                let hex = self
                    .text
                    .as_bytes()
                    .get(self.pos..self.pos + 4)
                    .filter(|hex| hex.iter().all(u8::is_ascii_hexdigit))
                    .ok_or(u)?;
                self.pos += hex.len();
                u16::from_str_radix(&self.text[self.pos - 4..self.pos], 16).map_err(|_| u)?
            }
            _ => return Err(slash),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoder_reports_syntax_offsets() {
        for (text, offset) in [
            ("[\n 1,\n", 6),
            ("[\n \"unclosed", 3),
            ("[1e+]", 2),
            ("[1.]", 2),
            ("[0] trailing", 4),
            ("\u{feff}[]", 0),
            (r#""\u123z""#, 2),
            (r#""\z""#, 1),
            ("-", 0),
            ("tru", 0),
            ("\"unfinished\\", 0),
            ("\"\u{1f}\"", 1),
            ("[0 1]", 3),
            ("{\"id\" 1}", 6),
            ("{\"id\": 1 \"urgency\": 1}", 9),
        ] {
            assert_eq!(parse(text).unwrap_err(), offset, "{text:?}");
        }
    }

    #[test]
    fn strings_decode_escapes_and_utf16_without_changing_the_source_span() {
        let text = r#""é🔔\"\\\/\b\f\n\r\t""#;
        let node = parse(text).unwrap();
        let decoded: Vec<_> = "é🔔\"\\/\u{8}\u{c}\n\r\t".encode_utf16().collect();
        assert!(matches!(node.value, Value::String(value) if value == decoded));
        assert_eq!(node.text, text);
    }

    #[test]
    fn decoder_bounds_recursive_descent_at_the_offending_open_bracket() {
        let text = "[".repeat(1001) + &"]".repeat(1001);
        let offset = std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(move || parse(&text).unwrap_err())
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(offset, 1000);
    }

    #[test]
    fn numbers_accept_signed_fraction_and_exponent() {
        for (text, number) in [
            ("-0.25e-2", -0.0025),
            ("12.5E+2", 1250.0),
            ("Infinity", f64::INFINITY),
        ] {
            assert!(matches!(parse(text).unwrap().value, Value::Number(n) if n == number));
        }
    }

    #[test]
    fn nodes_hold_original_spans_and_python_numbers() {
        let array = parse(r#"[ NaN, -Infinity , 1e500, "\ud800", { "\u0069d" : 2 } ]"#).unwrap();
        let Value::Array(entries) = array.value else {
            panic!("expected a list")
        };
        assert!(matches!(entries[0].value, Value::Number(n) if n.is_nan()));
        assert!(matches!(entries[1].value, Value::Number(n) if n == f64::NEG_INFINITY));
        assert!(matches!(entries[2].value, Value::Number(n) if n == f64::INFINITY));
        assert!(matches!(&entries[3].value, Value::String(s) if s == &[0xd800]));
        assert_eq!(entries[4].text, r#"{ "\u0069d" : 2 }"#);
    }
}
