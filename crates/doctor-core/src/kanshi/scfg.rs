//! The scfg syntax kanshi's configuration is written in, parsed byte for
//! byte the way libscfg 0.2 parses it.
//!
//! libscfg reads a character at a time and treats a NUL byte like the end
//! of the input: it ends a block or a directive line, and it ends a bare
//! word (where the NUL itself is consumed, so the rest of the line goes on
//! as a further word). An escaped NUL stays inside the word; since kanshi
//! uses words as C strings, the word then ends there for kanshi.

/// One directive: its name, its parameters, its line and the directives of
/// its block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Directive {
    pub name: Vec<u8>,
    pub params: Vec<Vec<u8>>,
    pub line: u32,
    pub children: Vec<Directive>,
}

/// A syntax error: the line the parser was on, the line of the directive
/// whose block it was in (for a block left open), and the message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SyntaxError {
    pub line: u32,
    pub message: String,
}

/// The parser's position.
struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
    /// The last character read, `None` right after an unread; `Some(0)` for
    /// a NUL or the end of the input, which cannot be unread.
    prev: Option<u8>,
    line: u32,
}

impl Parser<'_> {
    fn read(&mut self) -> u8 {
        let Some(&ch) = self.bytes.get(self.pos) else {
            self.prev = Some(0);
            return 0;
        };
        self.pos += 1;
        self.prev = Some(ch);
        if ch == b'\n' {
            self.line += 1;
        }
        ch
    }

    fn unread(&mut self) {
        match self.prev {
            Some(0) | None => {}
            Some(ch) => {
                self.pos -= 1;
                if ch == b'\n' {
                    self.line -= 1;
                }
            }
        }
        self.prev = None;
    }

    fn error(&self, message: impl Into<String>) -> SyntaxError {
        SyntaxError {
            line: self.line,
            message: message.into(),
        }
    }

    fn skip_blanks(&mut self) {
        loop {
            match self.read() {
                b' ' | b'\t' => {}
                _ => {
                    self.unread();
                    return;
                }
            }
        }
    }

    fn skip_line(&mut self) {
        loop {
            if matches!(self.read(), 0 | b'\n') {
                return;
            }
        }
    }

    fn atom(&mut self) -> Result<Vec<u8>, SyntaxError> {
        let mut word = Vec::new();
        loop {
            match self.read() {
                0 | b' ' | b'\t' | b'\n' => {
                    self.unread();
                    return Ok(word);
                }
                ch @ (b'"' | b'\'' | b'{' | b'}') => {
                    return Err(self.error(format!("unexpected '{}' in a bare word", ch as char)));
                }
                b'\\' => match self.read() {
                    b'\n' => return Err(self.error("a bare word cannot escape a newline")),
                    ch => word.push(ch),
                },
                ch => word.push(ch),
            }
        }
    }

    fn quoted(&mut self, quote: u8) -> Result<Vec<u8>, SyntaxError> {
        let mut word = Vec::new();
        loop {
            match self.read() {
                0 | b'\n' => return Err(self.error("unterminated quoted word")),
                ch if ch == quote => return Ok(word),
                b'\\' if quote == b'"' => match self.read() {
                    b'\n' => return Err(self.error("a quoted word cannot escape a newline")),
                    ch => word.push(ch),
                },
                ch => word.push(ch),
            }
        }
    }

    fn word(&mut self) -> Result<Vec<u8>, SyntaxError> {
        match self.read() {
            quote @ (b'"' | b'\'') => self.quoted(quote),
            _ => {
                self.unread();
                self.atom()
            }
        }
    }

    fn directive(&mut self) -> Result<Directive, SyntaxError> {
        let line = self.line;
        let name = self.word()?;
        let mut directive = Directive {
            name,
            params: Vec::new(),
            line,
            children: Vec::new(),
        };
        self.skip_blanks();
        loop {
            match self.read() {
                0 | b'\n' => break,
                b'{' => {
                    let (children, closed) = self.block()?;
                    if !closed {
                        return Err(SyntaxError {
                            line,
                            message: "a block is never closed with '}'".into(),
                        });
                    }
                    directive.children = children;
                    break;
                }
                b'}' => return Err(self.error("unexpected '}'")),
                _ => {
                    self.unread();
                    directive.params.push(self.word()?);
                    self.skip_blanks();
                }
            }
        }
        Ok(directive)
    }

    /// Reads directives up to a `}` or the end; whether a `}` ended it.
    fn block(&mut self) -> Result<(Vec<Directive>, bool), SyntaxError> {
        let mut directives = Vec::new();
        loop {
            self.skip_blanks();
            match self.read() {
                b'\n' => {}
                b'#' => self.skip_line(),
                0 => return Ok((directives, false)),
                b'}' => return Ok((directives, true)),
                _ => {
                    self.unread();
                    directives.push(self.directive()?);
                }
            }
        }
    }
}

/// Parses a whole file.
pub(crate) fn parse(bytes: &[u8]) -> Result<Vec<Directive>, SyntaxError> {
    let mut parser = Parser {
        bytes,
        pos: 0,
        prev: None,
        line: 1,
    };
    let (directives, closed) = parser.block()?;
    if closed {
        return Err(parser.error("unexpected '}'"));
    }
    Ok(directives)
}

/// A word as kanshi sees it: up to its first NUL.
pub(crate) fn c_str(word: &[u8]) -> &[u8] {
    match word.iter().position(|&b| b == 0) {
        Some(nul) => &word[..nul],
        None => word,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(directives: &[Directive]) -> Vec<String> {
        directives
            .iter()
            .map(|d| String::from_utf8_lossy(&d.name).into_owned())
            .collect()
    }

    #[test]
    fn words_blocks_and_comments() {
        let text = b"# c\nprofile docked {\n\toutput \"Dell \\\"U\\\"\" 'a\\b' c\\ d\n  # c\n}\n\noutput x";
        let directives = parse(text).unwrap();
        assert_eq!(names(&directives), ["profile", "output"]);
        let output = &directives[0].children[0];
        assert_eq!(
            output.params,
            [b"Dell \"U\"".to_vec(), b"a\\b".to_vec(), b"c d".to_vec()]
        );
        assert_eq!((output.line, directives[1].line), (3, 7));
    }

    #[test]
    fn syntax_errors() {
        for (text, line) in [
            (&b"profile { output eDP-1 }\n"[..], 1),
            (b"profile {\n output a\n", 1),
            (b"}\n", 1),
            (b"profile {\n}\n}\n", 3),
            (b"output \"a\n", 2),
            (b"output a b{\n", 1),
        ] {
            let result = parse(text);
            assert_eq!(
                result.map_err(|e| e.line),
                Err(line),
                "{}",
                String::from_utf8_lossy(text)
            );
        }
        // `#` after a directive has begun is a word of its own.
        assert_eq!(parse(b"output a#b # c\n").unwrap()[0].params.len(), 3);
    }

    #[test]
    fn nul_bytes_and_carriage_returns() {
        let directives = parse(b"output a\0b c\nprofile {}\r\n").unwrap();
        assert_eq!(
            directives[0].params,
            [b"a".to_vec(), b"b".to_vec(), b"c".to_vec()]
        );
        assert_eq!(names(&directives), ["output", "profile", "\r"]);
        assert_eq!(c_str(b"x\0y"), b"x");
        // Skipping blanks swallows a NUL; read where a directive begins, a
        // NUL ends the block.
        assert_eq!(
            names(&parse(b"output a\n\0profile {}\n").unwrap()),
            ["output", "profile"]
        );
        assert!(parse(b"output a  \0\0}\n").is_err());
        // A block can begin in the middle of a line.
        let directives = parse(b"profile {output a\n} output b\n").unwrap();
        assert_eq!(names(&directives), ["profile", "output"]);
    }
}
