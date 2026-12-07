//! The first phases of GCC's preprocessor: line endings, line splicing,
//! comments and preprocessing tokens.
//!
//! [`Source`] holds a file as the preprocessor sees it: every line ending
//! (`\n`, `\r\n` or a lone `\r`) becomes `\n`, and every backslash that
//! ends a line (blanks may sit between the two) is removed together with
//! the line ending, joining the lines. It keeps the original bytes and
//! where each physical line starts, so that everything found later can be
//! mapped back to a file and line.
//!
//! [`Lexer`] cuts the spliced text into tokens the way GCC does for C
//! (`-std=gnu23` with `-fno-extended-identifiers`): identifiers may hold
//! `$`, numbers follow the pp-number rule with digit separators, string
//! and character literals that are not closed on their line become a
//! single "other" token reaching to the end of the line, every byte or
//! valid UTF-8 character that fits no other rule is an "other" token of
//! its own, and comments and NUL bytes count as whitespace.

use std::ops::Range;

/// A file as the preprocessor reads it.
#[derive(Debug, Clone)]
pub struct Source {
    /// The file's bytes as they are on disk.
    pub bytes: Vec<u8>,
    /// The spliced text.
    pub(crate) text: Vec<u8>,
    /// Offset in `text` at which each physical line starts.
    text_starts: Vec<usize>,
    /// Offset in `bytes` at which each physical line starts.
    byte_starts: Vec<usize>,
    /// The splices, in file order.
    pub splices: Vec<Splice>,
}

/// A backslash that joined a line to the next one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Splice {
    /// The physical line that ends in the backslash.
    pub line: u32,
    /// The backslash, as a range of the original bytes.
    pub backslash: Range<usize>,
    /// The line ending after it (and after any blanks), as a range of the
    /// original bytes.
    pub newline: Range<usize>,
}

/// Blanks GCC accepts between a line-ending backslash and the newline.
fn is_splice_blank(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | 0x0b | 0x0c | 0)
}

impl Source {
    /// Splices `bytes`.
    pub fn new(bytes: Vec<u8>) -> Self {
        let mut text = Vec::with_capacity(bytes.len());
        let mut text_starts = vec![0];
        let mut byte_starts = vec![0];
        let mut splices = Vec::new();
        let newline_len = |i: usize| -> usize {
            match bytes.get(i) {
                Some(b'\n') => 1,
                Some(b'\r') if bytes.get(i + 1) == Some(&b'\n') => 2,
                Some(b'\r') => 1,
                _ => 0,
            }
        };
        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'\\' {
                let mut j = i + 1;
                while j < bytes.len() && is_splice_blank(bytes[j]) {
                    j += 1;
                }
                let len = newline_len(j);
                if len > 0 {
                    splices.push(Splice {
                        line: byte_starts.len() as u32,
                        backslash: i..i + 1,
                        newline: j..j + len,
                    });
                    i = j + len;
                    text_starts.push(text.len());
                    byte_starts.push(i);
                    continue;
                }
            }
            let len = newline_len(i);
            if len > 0 {
                text.push(b'\n');
                i += len;
                text_starts.push(text.len());
                byte_starts.push(i);
                continue;
            }
            text.push(b);
            i += 1;
        }
        // A final line ending does not start another line.
        if text_starts.len() > 1 && byte_starts.last() == Some(&bytes.len()) {
            text_starts.pop();
            byte_starts.pop();
        }
        Source {
            bytes,
            text,
            text_starts,
            byte_starts,
            splices,
        }
    }

    /// The physical line (1-based) of an offset in the spliced text.
    pub(crate) fn line_of(&self, offset: usize) -> u32 {
        self.text_starts.partition_point(|&s| s <= offset).max(1) as u32
    }

    /// Number of physical lines.
    pub fn line_count(&self) -> u32 {
        if self.bytes.is_empty() {
            0
        } else {
            self.byte_starts.len() as u32
        }
    }

    /// The original bytes of physical line `line` (1-based), without its
    /// line ending. A line that does not exist is empty.
    pub fn line_range(&self, line: u32) -> Range<usize> {
        let Some(&start) = self.byte_starts.get((line as usize).wrapping_sub(1)) else {
            return self.bytes.len()..self.bytes.len();
        };
        let mut end = self
            .byte_starts
            .get(line as usize)
            .copied()
            .unwrap_or(self.bytes.len());
        if end > start && self.bytes[end - 1] == b'\n' {
            end -= 1;
            if end > start && self.bytes[end - 1] == b'\r' {
                end -= 1;
            }
        } else if end > start && self.bytes[end - 1] == b'\r' {
            end -= 1;
        }
        start..end
    }

    /// The original bytes of physical line `line`, without its ending.
    pub fn line(&self, line: u32) -> &[u8] {
        &self.bytes[self.line_range(line)]
    }
}

/// What kind of preprocessing token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// An identifier.
    Name,
    /// A pp-number.
    Number,
    /// A character constant without prefix.
    Char,
    /// A string literal without prefix.
    Str,
    /// A character constant or string literal with an encoding prefix.
    Prefixed,
    /// A punctuator.
    Punct(Punct),
    /// Anything else: a stray byte or character, or an unterminated
    /// literal.
    Other,
}

/// The punctuators, named after GCC's token types where it matters for
/// spacing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Punct {
    Eq,
    Not,
    Greater,
    Less,
    Plus,
    Minus,
    Mult,
    Div,
    Mod,
    And,
    Or,
    Xor,
    Rshift,
    Lshift,
    Colon,
    Comma,
    OpenParen,
    CloseParen,
    LessEq,
    Deref,
    Dot,
    Hash,
    Paste,
    /// Every other punctuator; none of them takes part in GCC's spacing
    /// rules.
    Plain,
}

/// Punctuators, longest first, as (spelling, kind).
const PUNCTUATORS: &[(&str, Punct)] = &[
    ("%:%:", Punct::Paste),
    ("...", Punct::Plain),
    ("<<=", Punct::Plain),
    (">>=", Punct::Plain),
    ("->", Punct::Deref),
    ("++", Punct::Plain),
    ("--", Punct::Plain),
    ("<<", Punct::Lshift),
    (">>", Punct::Rshift),
    ("<=", Punct::LessEq),
    (">=", Punct::Plain),
    ("==", Punct::Plain),
    ("!=", Punct::Plain),
    ("&&", Punct::Plain),
    ("||", Punct::Plain),
    ("*=", Punct::Plain),
    ("/=", Punct::Plain),
    ("%=", Punct::Plain),
    ("+=", Punct::Plain),
    ("-=", Punct::Plain),
    ("&=", Punct::Plain),
    ("^=", Punct::Plain),
    ("|=", Punct::Plain),
    ("##", Punct::Paste),
    ("::", Punct::Plain),
    ("<:", Punct::Plain),
    (":>", Punct::Plain),
    ("<%", Punct::Plain),
    ("%>", Punct::Plain),
    ("%:", Punct::Hash),
    ("[", Punct::Plain),
    ("]", Punct::Plain),
    ("(", Punct::OpenParen),
    (")", Punct::CloseParen),
    ("{", Punct::Plain),
    ("}", Punct::Plain),
    (".", Punct::Dot),
    ("&", Punct::And),
    ("*", Punct::Mult),
    ("+", Punct::Plus),
    ("-", Punct::Minus),
    ("~", Punct::Plain),
    ("!", Punct::Not),
    ("/", Punct::Div),
    ("%", Punct::Mod),
    ("<", Punct::Less),
    (">", Punct::Greater),
    ("^", Punct::Xor),
    ("|", Punct::Or),
    ("?", Punct::Plain),
    (":", Punct::Colon),
    (";", Punct::Plain),
    ("=", Punct::Eq),
    (",", Punct::Comma),
    ("#", Punct::Hash),
];

/// A token as the lexer found it.
#[derive(Debug, Clone)]
pub(crate) struct Lexeme {
    pub kind: Kind,
    /// Its bytes in the spliced text.
    pub span: Range<usize>,
    /// Whitespace or a comment came before it.
    pub white: bool,
    /// It is the first token of a logical line.
    pub bol: bool,
}

/// A comment, as the linting needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comment {
    /// Physical line it starts on.
    pub line: u32,
    /// Physical line it ends on.
    pub end_line: u32,
    /// `/* */` rather than `//`.
    pub block: bool,
    /// It starts after the first `:` of a line that is neither a
    /// directive nor a `!` comment: inside a resource value.
    pub in_value: bool,
}

/// The tokens of one [`Source`].
#[derive(Debug)]
pub(crate) struct Lexer {
    pos: usize,
    bol: bool,
    /// What the current logical line has shown so far.
    line_kind: LineKind,
    line_has_colon: bool,
    /// Comments met, in order.
    pub comments: Vec<Comment>,
    /// Comments are not recorded while set (text a conditional skips).
    pub quiet: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineKind {
    Empty,
    Directive,
    Bang,
    Other,
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$'
}

fn is_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

/// Length of the valid UTF-8 character at the start of `bytes`, if any.
fn utf8_len(bytes: &[u8]) -> Option<usize> {
    let len = match bytes.first()? {
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return None,
    };
    let candidate = bytes.get(..len)?;
    std::str::from_utf8(candidate).ok().map(|_| len)
}

impl Lexer {
    pub(crate) fn new() -> Self {
        Lexer {
            pos: 0,
            bol: true,
            line_kind: LineKind::Empty,
            line_has_colon: false,
            comments: Vec::new(),
            quiet: false,
        }
    }

    /// Skips the rest of the current logical line, newline included.
    pub(crate) fn skip_line(&mut self, src: &Source) {
        while self.next(src, true).is_some() {}
    }

    /// The raw text from the current position to the end of the logical
    /// line, leaving the position where it is. Used for `#include`, whose
    /// operand is not tokenized like other text.
    pub(crate) fn peek_include_operand(&self, src: &Source) -> Option<(u8, Range<usize>)> {
        let text = &src.text;
        let mut i = self.pos;
        loop {
            while i < text.len() && matches!(text[i], b' ' | b'\t' | 0x0b | 0x0c | 0) {
                i += 1;
            }
            if text[i..].starts_with(b"/*") {
                let end = find(&text[i + 2..], b"*/").map_or(text.len(), |e| i + 2 + e + 2);
                i = end;
                continue;
            }
            break;
        }
        let open = *text.get(i)?;
        let close = match open {
            b'"' => b'"',
            b'<' => b'>',
            _ => return None,
        };
        let start = i + 1;
        let mut j = start;
        while j < text.len() && text[j] != b'\n' {
            if text[j] == close {
                return Some((open, start..j));
            }
            j += 1;
        }
        None
    }

    /// The next token of the logical line, or of the following lines when
    /// `in_line` is false. `None` at the end of the line (`in_line`) or of
    /// the text.
    pub(crate) fn next(&mut self, src: &Source, in_line: bool) -> Option<Lexeme> {
        let text = &src.text;
        let mut white = false;
        loop {
            let &b = text.get(self.pos)?;
            match b {
                b'\n' => {
                    if in_line {
                        self.pos += 1;
                        self.new_line();
                        return None;
                    }
                    self.pos += 1;
                    self.new_line();
                    white = false;
                }
                b' ' | b'\t' | 0x0b | 0x0c | 0 => {
                    self.pos += 1;
                    white = true;
                }
                b'/' if text.get(self.pos + 1) == Some(&b'*') => {
                    let start = self.pos;
                    let end =
                        find(&text[start + 2..], b"*/").map_or(text.len(), |e| start + 2 + e + 2);
                    self.note_comment(src, start, end, true);
                    self.pos = end;
                    white = true;
                }
                b'/' if text.get(self.pos + 1) == Some(&b'/') => {
                    let start = self.pos;
                    let end = text[start..]
                        .iter()
                        .position(|&c| c == b'\n')
                        .map_or(text.len(), |e| start + e);
                    self.note_comment(src, start, end, false);
                    self.pos = end;
                    white = true;
                }
                _ => break,
            }
        }
        let start = self.pos;
        let kind = self.scan(text);
        let lexeme = Lexeme {
            kind,
            span: start..self.pos,
            white,
            bol: self.bol,
        };
        if self.bol {
            self.line_kind = match kind {
                Kind::Punct(Punct::Hash) => LineKind::Directive,
                _ if text[start] == b'!' => LineKind::Bang,
                _ => LineKind::Other,
            };
        }
        if kind == Kind::Punct(Punct::Colon) {
            self.line_has_colon = true;
        }
        self.bol = false;
        Some(lexeme)
    }

    fn new_line(&mut self) {
        self.bol = true;
        self.line_kind = LineKind::Empty;
        self.line_has_colon = false;
    }

    fn note_comment(&mut self, src: &Source, start: usize, end: usize, block: bool) {
        if self.quiet {
            return;
        }
        self.comments.push(Comment {
            line: src.line_of(start),
            end_line: src.line_of(end.saturating_sub(1).max(start)),
            block,
            in_value: self.line_kind == LineKind::Other && self.line_has_colon,
        });
    }

    /// Scans one token starting at `self.pos` and returns its kind.
    fn scan(&mut self, text: &[u8]) -> Kind {
        let start = self.pos;
        let b = text[start];
        let rest = &text[start..];
        if is_ident_start(b) {
            let mut end = start + 1;
            while end < text.len() && is_ident(text[end]) {
                end += 1;
            }
            let word = &text[start..end];
            if matches!(word, b"L" | b"u" | b"U" | b"u8")
                && matches!(text.get(end), Some(b'"' | b'\''))
            {
                self.pos = end;
                let quote = text[end];
                return match self.literal(text, quote) {
                    Kind::Other => Kind::Other,
                    _ => Kind::Prefixed,
                };
            }
            self.pos = end;
            return Kind::Name;
        }
        if b.is_ascii_digit() || (b == b'.' && rest.get(1).is_some_and(u8::is_ascii_digit)) {
            let mut end = start + 1;
            while end < text.len() {
                let c = text[end];
                let prev = text[end - 1];
                let sign = matches!(c, b'+' | b'-') && matches!(prev, b'e' | b'E' | b'p' | b'P');
                if is_ident(c) || c == b'.' || sign {
                    end += 1;
                } else if c == b'\'' && text.get(end + 1).is_some_and(|&n| is_ident(n)) {
                    end += 2;
                } else {
                    break;
                }
            }
            self.pos = end;
            return Kind::Number;
        }
        if b == b'"' || b == b'\'' {
            return self.literal(text, b);
        }
        for (spelling, punct) in PUNCTUATORS {
            if rest.starts_with(spelling.as_bytes()) {
                self.pos = start + spelling.len();
                return Kind::Punct(*punct);
            }
        }
        self.pos = start + utf8_len(rest).unwrap_or(1);
        Kind::Other
    }

    /// Scans a literal whose opening quote is at `self.pos`.
    fn literal(&mut self, text: &[u8], quote: u8) -> Kind {
        let mut i = self.pos + 1;
        while i < text.len() {
            match text[i] {
                b'\\' if text.get(i + 1).is_some_and(|&c| c != b'\n') => i += 2,
                b'\n' => break,
                c if c == quote => {
                    self.pos = i + 1;
                    return if quote == b'"' { Kind::Str } else { Kind::Char };
                }
                _ => i += 1,
            }
        }
        // Not closed on its line: everything up to the line end is one
        // token, comments included.
        self.pos = i.min(text.len());
        Kind::Other
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Whether GCC's preprocessor puts a space between two adjacent tokens
/// that would otherwise read as one (`cpp_avoid_paste`).
pub(crate) fn avoid_paste(a: Kind, a_text: &[u8], b: Kind, b_text: &[u8]) -> bool {
    use Punct as P;
    let c = match b {
        Kind::Punct(_) => b_text.first().copied().unwrap_or(0),
        _ => 0,
    };
    if let Kind::Punct(p) = a {
        let eq_family = matches!(
            p,
            P::Eq
                | P::Not
                | P::Greater
                | P::Less
                | P::Plus
                | P::Minus
                | P::Mult
                | P::Div
                | P::Mod
                | P::And
                | P::Or
                | P::Xor
                | P::Rshift
                | P::Lshift
        );
        if eq_family && c == b'=' {
            return true;
        }
        return match p {
            P::Greater => c == b'>',
            P::Less => matches!(c, b'<' | b'%' | b':'),
            P::Plus => c == b'+',
            P::Minus => matches!(c, b'-' | b'>'),
            P::Div => matches!(c, b'/' | b'*'),
            P::Mod => matches!(c, b':' | b'%'),
            P::And => c == b'&',
            P::Or => c == b'|',
            P::Colon => matches!(c, b':' | b'>'),
            P::Deref => c == b'*',
            P::Dot => matches!(c, b'.' | b'%') || b == Kind::Number,
            P::Hash => matches!(c, b'#' | b'%'),
            P::LessEq => c == b'>',
            _ => false,
        };
    }
    match a {
        // A number pastes onto a name only when it reads as more of the
        // name (`1`, `0x1f`; not `1.5`).
        Kind::Name => {
            matches!(b, Kind::Name | Kind::Char | Kind::Str)
                || (b == Kind::Number && b_text.iter().all(|&c| is_ident(c)))
        }
        Kind::Number => {
            matches!(b, Kind::Number | Kind::Name | Kind::Char) || matches!(c, b'.' | b'+' | b'-')
        }
        Kind::Other => a_text.first() == Some(&b'\\') && b == Kind::Name,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(text: &str) -> Vec<(String, bool)> {
        let src = Source::new(text.as_bytes().to_vec());
        let mut lexer = Lexer::new();
        let mut out = Vec::new();
        while let Some(t) = lexer.next(&src, false) {
            out.push((
                String::from_utf8_lossy(&src.text[t.span]).into_owned(),
                t.white,
            ));
        }
        out
    }

    #[test]
    fn splicing_joins_lines_and_keeps_physical_numbers() {
        let src = Source::new(b"a \\\n b\\  \r\nc\rd\n".to_vec());
        assert_eq!(src.text, b"a  bc\nd\n");
        assert_eq!(src.splices.len(), 2);
        assert_eq!(src.splices[0].line, 1);
        assert_eq!(src.splices[1].newline, 9..11);
        assert_eq!(src.line_count(), 4);
        assert_eq!(src.line_of(3), 2);
        assert_eq!(src.line_of(4), 3);
        assert_eq!(src.line_of(6), 4);
        assert_eq!(src.line(2), b" b\\  ");
        assert_eq!(src.line(3), b"c");
        assert_eq!(src.line(4), b"d");
    }

    #[test]
    fn tokens_follow_gcc() {
        assert_eq!(
            tokens("wm.a: http://x\n$HOME/1'2'3 0x1e+5 a::b"),
            [
                ("wm".into(), false),
                (".".into(), false),
                ("a".into(), false),
                (":".into(), false),
                ("http".into(), true),
                (":".into(), false),
                ("$HOME".into(), false),
                ("/".into(), false),
                ("1'2'3".into(), false),
                ("0x1e+5".into(), true),
                ("a".into(), true),
                ("::".into(), false),
                ("b".into(), false),
            ]
        );
        assert_eq!(
            tokens("x: don't // keep\n\"a\\\"b\" u8\"x\""),
            [
                ("x".into(), false),
                (":".into(), false),
                ("don".into(), true),
                ("'t // keep".into(), false),
                ("\"a\\\"b\"".into(), false),
                ("u8\"x\"".into(), true),
            ]
        );
        assert_eq!(tokens("é\u{f02d8}\u{e9}")[0].0, "é");
        assert_eq!(tokens("a\x00b"), [("a".into(), false), ("b".into(), true)]);
    }

    #[test]
    fn comments_in_values_are_noted() {
        let src =
            Source::new(b"! a: http://x\nk: v // c\n#define u // d\nk: x /* a\nb */\n".to_vec());
        let mut lexer = Lexer::new();
        while lexer.next(&src, false).is_some() {}
        let found: Vec<(u32, u32, bool, bool)> = lexer
            .comments
            .iter()
            .map(|c| (c.line, c.end_line, c.block, c.in_value))
            .collect();
        assert_eq!(
            found,
            [
                (1, 1, false, false),
                (2, 2, false, true),
                (3, 3, false, false),
                (4, 5, true, true)
            ]
        );
    }

    #[test]
    fn spacing_between_pasted_tokens() {
        let p = |s: &str| Kind::Punct(PUNCTUATORS.iter().find(|(t, _)| *t == s).unwrap().1);
        assert!(avoid_paste(Kind::Number, b"1", p("-"), b"-"));
        assert!(!avoid_paste(p("-"), b"-", Kind::Number, b"2"));
        assert!(avoid_paste(p("."), b".", Kind::Number, b"1"));
        assert!(avoid_paste(p("+"), b"+", p("+"), b"+"));
        assert!(avoid_paste(p("<"), b"<", p(":"), b":"));
        assert!(!avoid_paste(p("<"), b"<", p("#"), b"#"));
        assert!(avoid_paste(p(":"), b":", p(":"), b":"));
        assert!(!avoid_paste(Kind::Name, b"x", p("-"), b"-"));
        assert!(avoid_paste(Kind::Name, b"a", Kind::Number, b"0x1f"));
        assert!(!avoid_paste(Kind::Name, b"a", Kind::Number, b"1.5"));
    }

    #[test]
    fn lines_of_an_empty_text_and_beyond_the_last() {
        assert_eq!(Source::new(Vec::new()).line_count(), 0);
        let src = Source::new(b"a\nb".to_vec());
        assert_eq!(src.line(2), b"b");
        assert_eq!(src.line(3), b"");
        assert_eq!(src.line(0), b"");
    }

    #[test]
    fn include_operands_after_comments_and_operands_that_are_none() {
        let operand = |text: &str| {
            let src = Source::new(text.as_bytes().to_vec());
            Lexer::new()
                .peek_include_operand(&src)
                .map(|(open, range)| (open, String::from_utf8_lossy(&src.text[range]).into_owned()))
        };
        assert_eq!(operand(" /* a */ \"x\""), Some((b'"', "x".into())));
        assert_eq!(operand("<y> z"), Some((b'<', "y".into())));
        assert_eq!(operand("MACRO"), None);
        assert_eq!(operand("\"open\nx\""), None);
        assert_eq!(operand("/* never closed"), None);
    }

    #[test]
    fn skipped_comments_are_not_noted_and_open_prefixed_literals_are_other() {
        let src = Source::new(b"/* noted */\n/* skipped */ x\n".to_vec());
        let mut lexer = Lexer::new();
        assert!(lexer.next(&src, true).is_none());
        lexer.quiet = true;
        lexer.skip_line(&src);
        lexer.quiet = false;
        assert_eq!(lexer.comments.len(), 1);
        assert_eq!(lexer.comments[0].line, 1);
        let src = Source::new(b"u8\"open".to_vec());
        assert_eq!(
            Lexer::new().next(&src, true).map(|t| t.kind),
            Some(Kind::Other)
        );
    }

    #[test]
    fn spacing_between_every_punctuator_that_pastes() {
        let p = |s: &str| Kind::Punct(PUNCTUATORS.iter().find(|(t, _)| *t == s).unwrap().1);
        for (a, b) in [
            ("<", "="),
            (">", ">"),
            ("%", ":"),
            ("&", "&"),
            ("|", "|"),
            ("->", "*"),
            ("#", "#"),
            ("<=", ">"),
        ] {
            assert!(
                avoid_paste(p(a), a.as_bytes(), p(b), b.as_bytes()),
                "{a} {b}"
            );
        }
        assert!(avoid_paste(Kind::Other, b"\\", Kind::Name, b"u"));
        assert!(!avoid_paste(Kind::Str, b"\"s\"", Kind::Name, b"x"));
    }
}
