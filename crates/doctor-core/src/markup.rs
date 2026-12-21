//! A small XML reader for the markup GLib's schema compiler accepts:
//! elements with attributes, text, the five predefined entities, numeric
//! character references, comments, CDATA sections, processing
//! instructions and a document type declaration (both skipped). Every
//! element remembers the line its start tag is on.

/// A node of a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    /// An element.
    Element(Element),
    /// Text, with entities resolved; CDATA sections are text too.
    Text(String),
}

/// An element and everything inside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Element {
    /// The element name.
    pub name: String,
    /// Attributes in document order.
    pub attributes: Vec<(String, String)>,
    /// The 1-based line of the `<` that opens the element.
    pub line: u32,
    /// The nodes inside.
    pub children: Vec<Node>,
    /// Whether the element is an empty-element tag (`<name/>`). GMarkup
    /// calls the text handler, with no text, for `<name></name>` but not
    /// for `<name/>`.
    pub empty_tag: bool,
}

impl Element {
    /// The value of an attribute.
    pub fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// The child elements.
    pub fn elements(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|node| match node {
            Node::Element(e) => Some(e),
            Node::Text(_) => None,
        })
    }

    /// All text directly inside the element, concatenated.
    pub fn text(&self) -> String {
        self.children
            .iter()
            .filter_map(|node| match node {
                Node::Text(t) => Some(t.as_str()),
                Node::Element(_) => None,
            })
            .collect()
    }
}

/// Why a document could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("line {line}: {message}")]
pub struct MarkupError {
    /// The 1-based line where reading stopped.
    pub line: u32,
    /// What is wrong.
    pub message: String,
}

/// Reads a document and returns its root element.
pub fn parse(text: &str) -> Result<Element, MarkupError> {
    let mut reader = Reader {
        s: text.as_bytes(),
        pos: 0,
        line: 1,
    };
    reader.skip_prolog()?;
    if !reader.at(b"<") {
        return reader.fail("document must begin with an element");
    }
    let root = reader.element(0)?;
    reader.skip_misc()?;
    if reader.pos < reader.s.len() {
        return reader.fail("content after the root element");
    }
    Ok(root)
}

struct Reader<'a> {
    s: &'a [u8],
    pos: usize,
    line: u32,
}

const MAX_NESTING: usize = 256;

impl Reader<'_> {
    fn fail<T>(&self, message: &str) -> Result<T, MarkupError> {
        Err(MarkupError {
            line: self.line,
            message: message.to_owned(),
        })
    }

    fn at(&self, prefix: &[u8]) -> bool {
        self.s[self.pos..].starts_with(prefix)
    }

    fn advance(&mut self, n: usize) {
        let end = (self.pos + n).min(self.s.len());
        self.line += self.s[self.pos..end]
            .iter()
            .filter(|&&b| b == b'\n')
            .count() as u32;
        self.pos = end;
    }

    fn skip_ws(&mut self) {
        while self.pos < self.s.len() && matches!(self.s[self.pos], b' ' | b'\t' | b'\n' | b'\r') {
            self.advance(1);
        }
    }

    /// Skips up to and including `end`.
    fn skip_past(&mut self, end: &[u8], what: &str) -> Result<usize, MarkupError> {
        let start = self.pos;
        match self.s[self.pos..].windows(end.len()).position(|w| w == end) {
            Some(i) => {
                self.advance(i + end.len());
                Ok(start)
            }
            None => self.fail(&format!("unterminated {what}")),
        }
    }

    fn skip_misc(&mut self) -> Result<(), MarkupError> {
        loop {
            self.skip_ws();
            if self.at(b"<!--") {
                self.skip_past(b"-->", "comment")?;
            } else if self.at(b"<?") {
                self.skip_past(b"?>", "processing instruction")?;
            } else {
                return Ok(());
            }
        }
    }

    fn skip_prolog(&mut self) -> Result<(), MarkupError> {
        loop {
            self.skip_misc()?;
            if !self.at(b"<!DOCTYPE") {
                return Ok(());
            }
            let mut depth = 0;
            while self.pos < self.s.len() {
                let b = self.s[self.pos];
                self.advance(1);
                match b {
                    b'[' => depth += 1,
                    b']' => depth -= 1,
                    b'>' if depth <= 0 => break,
                    _ => {}
                }
            }
        }
    }

    fn name(&mut self) -> Result<String, MarkupError> {
        let start = self.pos;
        while self.pos < self.s.len() {
            let b = self.s[self.pos];
            let ok =
                b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'-' | b'.') || b >= 0x80;
            if !ok || (self.pos == start && (b.is_ascii_digit() || b == b'-' || b == b'.')) {
                break;
            }
            self.pos += 1;
        }
        if self.pos == start {
            return self.fail("expected a name");
        }
        Ok(String::from_utf8_lossy(&self.s[start..self.pos]).into_owned())
    }

    fn element(&mut self, depth: usize) -> Result<Element, MarkupError> {
        if depth > MAX_NESTING {
            return self.fail("elements nested too deeply");
        }
        let line = self.line;
        self.advance(1); // '<'
        let name = self.name()?;
        let mut attributes: Vec<(String, String)> = Vec::new();
        loop {
            self.skip_ws();
            if self.at(b"/>") {
                self.advance(2);
                return Ok(Element {
                    name,
                    attributes,
                    line,
                    children: Vec::new(),
                    empty_tag: true,
                });
            }
            if self.at(b">") {
                self.advance(1);
                break;
            }
            if self.pos >= self.s.len() {
                return self.fail("unterminated start tag");
            }
            let attr = self.name()?;
            self.skip_ws();
            if !self.at(b"=") {
                return self.fail(&format!("attribute '{attr}' has no value"));
            }
            self.advance(1);
            self.skip_ws();
            let quote = match self.s.get(self.pos) {
                Some(&q @ (b'"' | b'\'')) => q,
                _ => return self.fail(&format!("value of attribute '{attr}' is not quoted")),
            };
            self.advance(1);
            let start = self.pos;
            // GMarkup takes any character but the quote, `<` included.
            while self.pos < self.s.len() && self.s[self.pos] != quote {
                self.advance(1);
            }
            if self.pos >= self.s.len() {
                return self.fail("unterminated attribute value");
            }
            let raw = String::from_utf8_lossy(&self.s[start..self.pos]).into_owned();
            self.advance(1);
            if attributes.iter().any(|(n, _)| *n == attr) {
                return self.fail(&format!("attribute '{attr}' given twice"));
            }
            let value = self.entities(&raw)?;
            attributes.push((attr, value));
        }
        let mut children = Vec::new();
        let mut text = String::new();
        loop {
            if self.pos >= self.s.len() {
                return self.fail(&format!("element '{name}' was not closed"));
            }
            if self.at(b"</") {
                self.advance(2);
                let end = self.name()?;
                self.skip_ws();
                if !self.at(b">") || end != name {
                    return self.fail(&format!("element '{name}' was closed by '{end}'"));
                }
                self.advance(1);
                if !text.is_empty() {
                    children.push(Node::Text(text));
                }
                return Ok(Element {
                    name,
                    attributes,
                    line,
                    children,
                    empty_tag: false,
                });
            }
            if self.at(b"<!--") {
                self.skip_past(b"-->", "comment")?;
            } else if self.at(b"<![CDATA[") {
                self.advance(9);
                let start = self.skip_past(b"]]>", "CDATA section")?;
                text.push_str(&String::from_utf8_lossy(&self.s[start..self.pos - 3]));
            } else if self.at(b"<?") {
                self.skip_past(b"?>", "processing instruction")?;
            } else if self.at(b"<") {
                if !text.is_empty() {
                    children.push(Node::Text(std::mem::take(&mut text)));
                }
                children.push(Node::Element(self.element(depth + 1)?));
            } else {
                let start = self.pos;
                while self.pos < self.s.len() && self.s[self.pos] != b'<' {
                    self.advance(1);
                }
                let raw = String::from_utf8_lossy(&self.s[start..self.pos]).into_owned();
                text.push_str(&self.entities(&raw)?);
            }
        }
    }

    /// Resolves entity and character references.
    fn entities(&self, raw: &str) -> Result<String, MarkupError> {
        let mut out = String::with_capacity(raw.len());
        let mut rest = raw;
        while let Some(amp) = rest.find('&') {
            out.push_str(&rest[..amp]);
            let after = &rest[amp + 1..];
            let Some(semi) = after.find(';') else {
                return self.fail("'&' does not start an entity");
            };
            let entity = &after[..semi];
            let c = match entity {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                _ => {
                    let code = if let Some(hex) = entity.strip_prefix("#x") {
                        u32::from_str_radix(hex, 16).ok()
                    } else if let Some(dec) = entity.strip_prefix('#') {
                        dec.parse().ok()
                    } else {
                        return self.fail(&format!("entity name '{entity}' is not known"));
                    };
                    match code.filter(|&c| c != 0).and_then(char::from_u32) {
                        Some(c) => c,
                        None => return self.fail(&format!("'&{entity};' is not a character")),
                    }
                }
            };
            out.push(c);
            rest = &after[semi + 1..];
        }
        out.push_str(rest);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_elements_text_entities_and_lines() {
        let doc = "<?xml version=\"1.0\"?>\n<!-- c -->\n<!DOCTYPE x>\n<a x='1&amp;2'>\n  <b>t &lt;&#65;&#x42;&apos;&quot;</b>\n  <c/><![CDATA[<raw>]]>\n</a>\n";
        let root = parse(doc).unwrap();
        assert_eq!(root.name, "a");
        assert_eq!(root.line, 4);
        assert_eq!(root.attribute("x"), Some("1&2"));
        let kids: Vec<&Element> = root.elements().collect();
        assert_eq!(kids[0].text(), "t <AB'\"");
        assert_eq!(kids[0].line, 5);
        assert_eq!(kids[1].name, "c");
        assert!(root.text().contains("<raw>"));
        assert!(kids[1].empty_tag && !kids[0].empty_tag && !root.empty_tag);
        // An empty pair is not an empty-element tag, though it holds nothing.
        let pair = parse("<a></a>").unwrap();
        assert!(!pair.empty_tag && pair.children.is_empty());
    }

    #[test]
    fn rejects_what_glib_rejects() {
        for bad in [
            "\u{feff}<a/>",
            "<a>&nbsp;</a>",
            "<a><b></a>",
            "<a>",
            "text",
            "<a/><b/>",
            "<a x=1/>",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_less_than_sign_in_an_attribute_value_is_kept_as_glib_does() {
        // GMarkup takes `<` in a quoted attribute value as an ordinary
        // character: glib-compile-schemas --strict accepts
        // `<schemalist gettext-domain='a<b'>`.
        let root = parse("<a b='x<y' c=\"<&lt;\"/>").unwrap();
        assert_eq!(
            root.attributes,
            [
                ("b".to_owned(), "x<y".to_owned()),
                ("c".to_owned(), "<<".to_owned())
            ]
        );
    }

    #[test]
    fn rejects_these_too_as_glib_does() {
        // GLib's schema compiler refuses each of these documents in its
        // markup parser (or, for a doubled attribute, right after it).
        let message = |text: &str| parse(text).unwrap_err().message;
        assert_eq!(message("<a><!-- c"), "unterminated comment");
        assert_eq!(message("<a><></a>"), "expected a name");
        assert_eq!(message("<a "), "unterminated start tag");
        assert_eq!(message("<a x></a>"), "attribute 'x' has no value");
        assert_eq!(message("<a x='1/>"), "unterminated attribute value");
        assert_eq!(message("<a x='1' x='2'/>"), "attribute 'x' given twice");
        assert_eq!(message("<a>&amp</a>"), "'&' does not start an entity");
        assert_eq!(message("<a>&#0;</a>"), "'&#0;' is not a character");
        assert_eq!(message("<a>&#xD800;</a>"), "'&#xD800;' is not a character");
        assert_eq!(message("<?pi"), "unterminated processing instruction");
        // The doctor's own bound on nesting.
        let deep = format!("{}{}", "<a>".repeat(300), "</a>".repeat(300));
        assert_eq!(message(&deep), "elements nested too deeply");
    }

    #[test]
    fn accepts_a_document_type_with_an_internal_subset_and_misc_in_the_prolog() {
        let root =
            parse("<!DOCTYPE x [<!ENTITY y 'z'>]>\n<!-- c --><?pi x?><a><?pi?>t</a>").unwrap();
        assert_eq!(
            (root.name.as_str(), root.line, root.text()),
            ("a", 2, "t".to_owned())
        );
    }
}
