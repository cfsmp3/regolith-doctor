//! systemd's environment file syntax: the lexer `environment.d` files and
//! `EnvironmentFile=` share, and the `$` expansion only `environment.d`
//! applies.
//!
//! The lexer follows systemd's own state machine byte for byte:
//!
//! - blanks before a name are skipped; a line whose first other character
//!   is `#` or `;` is a comment, and a comment never continues onto the
//!   next line;
//! - a line without `=` is ignored; blanks at the end of a name are
//!   dropped, blanks inside it are kept (so `export A=1` names
//!   `export A`, which is not a valid name);
//! - blanks after `=` are skipped; `'…'` and `"…"` group text and are
//!   removed, and text after a closing quote continues the value
//!   (`"a"  b` is `ab`); a quote inside unquoted text is an ordinary
//!   character;
//! - unquoted, `\` keeps the next character and drops itself, and `\`
//!   before a newline joins the lines; trailing blanks are dropped;
//! - inside `"…"`, `\` before `"`, `\`, `` ` `` or `$` keeps only that
//!   character, before a newline joins the lines, and before anything else
//!   stays; a newline is kept;
//! - an assignment with nothing after `=` (blanks and empty quotes
//!   included) has no value at all, which `environment.d` rejects;
//! - a quote left open runs to the end of the file.
//!
//! systemd does not read a file that holds a NUL byte at all; callers
//! skip such files.

use std::ops::Range;

/// One `NAME=VALUE` assignment of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assignment {
    /// The name as written, blanks at its end removed. It may not be a
    /// valid variable name; see [`is_valid_name`].
    pub name: Vec<u8>,
    /// The value with quotes and escapes resolved but nothing expanded;
    /// `None` when nothing followed `=`.
    pub value: Option<Vec<u8>>,
    /// The 1-based line the name starts on.
    pub line: u32,
    /// The 1-based line the assignment ends on (after joined lines and
    /// quoted newlines).
    pub last_line: u32,
    /// Bytes from the first character of the name to the end of the
    /// assignment, its final newline excluded.
    pub span: Range<usize>,
    /// Whether the value used a quote or a backslash.
    pub quoted: bool,
}

impl Assignment {
    /// The name as text (invalid UTF-8 replaced).
    pub fn name_str(&self) -> String {
        String::from_utf8_lossy(&self.name).into_owned()
    }
}

/// Whether `name` is a valid variable name: a letter or `_`, then letters,
/// digits and `_`.
pub fn is_valid_name(name: &[u8]) -> bool {
    match name.split_first() {
        Some((first, rest)) => {
            (first.is_ascii_alphabetic() || *first == b'_')
                && rest.iter().all(|&b| b.is_ascii_alphanumeric() || b == b'_')
        }
        None => false,
    }
}

fn is_blank(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r')
}

fn is_newline(byte: u8) -> bool {
    matches!(byte, b'\n' | b'\r')
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    PreKey,
    Key,
    PreValue,
    Value,
    ValueEscape,
    SingleQuote,
    DoubleQuote,
    DoubleQuoteEscape,
    Comment,
    CommentEscape,
}

/// Splits a file into its assignments, in order.
pub fn parse(bytes: &[u8]) -> Vec<Assignment> {
    let mut out = Vec::new();
    let mut state = State::PreKey;
    let mut key: Vec<u8> = Vec::new();
    let mut key_blank: Option<usize> = None;
    let mut value: Option<Vec<u8>> = None;
    let mut value_blank: Option<usize> = None;
    let mut start = 0;
    let mut start_line = 1;
    let mut line = 1u32;
    let mut quoted = false;

    let mut push = |key: &mut Vec<u8>,
                    key_blank: &mut Option<usize>,
                    value: &mut Option<Vec<u8>>,
                    value_blank: Option<usize>,
                    chomp: bool,
                    start: usize,
                    start_line: u32,
                    last_line: u32,
                    at: usize,
                    quoted: bool| {
        let mut name = std::mem::take(key);
        if let Some(cut) = key_blank.take() {
            name.truncate(cut);
        }
        let mut val = value.take();
        if chomp {
            if let (Some(v), Some(cut)) = (val.as_mut(), value_blank) {
                v.truncate(cut);
            }
        }
        out.push(Assignment {
            name,
            value: val,
            line: start_line,
            last_line,
            span: start..at,
            quoted,
        });
    };

    for (index, &c) in bytes.iter().enumerate() {
        match state {
            State::PreKey => {
                if c == b'#' || c == b';' {
                    state = State::Comment;
                } else if !is_blank(c) {
                    state = State::Key;
                    key_blank = None;
                    key.clear();
                    key.push(c);
                    start = index;
                    start_line = line;
                    quoted = false;
                }
            }
            State::Key => {
                if is_newline(c) {
                    state = State::PreKey;
                    key.clear();
                } else if c == b'=' {
                    state = State::PreValue;
                    value_blank = None;
                } else {
                    if !is_blank(c) {
                        key_blank = None;
                    } else if key_blank.is_none() {
                        key_blank = Some(key.len());
                    }
                    key.push(c);
                }
            }
            State::PreValue => {
                if is_newline(c) {
                    state = State::PreKey;
                    push(
                        &mut key,
                        &mut key_blank,
                        &mut value,
                        value_blank,
                        false,
                        start,
                        start_line,
                        line,
                        index,
                        quoted,
                    );
                } else if c == b'\'' {
                    state = State::SingleQuote;
                    quoted = true;
                } else if c == b'"' {
                    state = State::DoubleQuote;
                    quoted = true;
                } else if c == b'\\' {
                    state = State::ValueEscape;
                    quoted = true;
                } else if !is_blank(c) {
                    state = State::Value;
                    value.get_or_insert_with(Vec::new).push(c);
                }
            }
            State::Value => {
                if is_newline(c) {
                    state = State::PreKey;
                    push(
                        &mut key,
                        &mut key_blank,
                        &mut value,
                        value_blank,
                        true,
                        start,
                        start_line,
                        line,
                        index,
                        quoted,
                    );
                } else if c == b'\\' {
                    state = State::ValueEscape;
                    value_blank = None;
                    quoted = true;
                } else {
                    let v = value.get_or_insert_with(Vec::new);
                    if !is_blank(c) {
                        value_blank = None;
                    } else if value_blank.is_none() {
                        value_blank = Some(v.len());
                    }
                    v.push(c);
                }
            }
            State::ValueEscape => {
                state = State::Value;
                if !is_newline(c) {
                    value.get_or_insert_with(Vec::new).push(c);
                }
            }
            State::SingleQuote => {
                if c == b'\'' {
                    state = State::PreValue;
                } else {
                    value.get_or_insert_with(Vec::new).push(c);
                }
            }
            State::DoubleQuote => {
                if c == b'"' {
                    state = State::PreValue;
                } else if c == b'\\' {
                    state = State::DoubleQuoteEscape;
                } else {
                    value.get_or_insert_with(Vec::new).push(c);
                }
            }
            State::DoubleQuoteEscape => {
                state = State::DoubleQuote;
                if matches!(c, b'"' | b'\\' | b'`' | b'$') {
                    value.get_or_insert_with(Vec::new).push(c);
                } else if c != b'\n' {
                    let v = value.get_or_insert_with(Vec::new);
                    v.push(b'\\');
                    v.push(c);
                }
            }
            State::Comment => {
                if c == b'\\' {
                    state = State::CommentEscape;
                } else if is_newline(c) {
                    state = State::PreKey;
                }
            }
            State::CommentEscape => {
                state = if is_newline(c) {
                    State::PreKey
                } else {
                    State::Comment
                };
            }
        }
        if c == b'\n' {
            line += 1;
        }
    }
    if matches!(
        state,
        State::PreValue
            | State::Value
            | State::ValueEscape
            | State::SingleQuote
            | State::DoubleQuote
            | State::DoubleQuoteEscape
    ) {
        let last_line = if bytes.ends_with(b"\n") {
            line - 1
        } else {
            line
        };
        let at = if bytes.ends_with(b"\n") {
            bytes.len() - 1
        } else {
            bytes.len()
        };
        push(
            &mut key,
            &mut key_blank,
            &mut value,
            value_blank,
            state == State::Value,
            start,
            start_line,
            last_line.max(start_line),
            at.max(start),
            quoted,
        );
    }
    out
}

/// The variables an expansion looked at, and what it gave.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Expanded {
    /// The expanded value.
    pub value: Vec<u8>,
    /// Names looked up, in order, repeats included.
    pub refs: Vec<Vec<u8>>,
}

/// Expands `$NAME`, `${NAME}`, `${NAME:-word}` and `${NAME:+word}` in
/// `text` as systemd's environment generator does. `lookup` returns a
/// variable's value, `None` when it is unset.
///
/// `$$` gives `$`; a `$` that starts nothing stays; an unterminated `${…`
/// and an unsupported `${NAME:…}` operator stay as text; the test of
/// `:-` and `:+` is whether the variable is set, not whether it is empty;
/// `${NAME-word}` looks up the name `NAME-word`, which never exists.
pub fn expand(text: &[u8], lookup: &dyn Fn(&[u8]) -> Option<Vec<u8>>) -> Expanded {
    let mut refs = Vec::new();
    let value = replace(text, lookup, &mut refs);
    Expanded { value, refs }
}

fn is_name_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Expand {
    Word,
    Curly,
    Variable,
    VariableRaw,
    Test,
    Default,
    Alternate,
}

fn replace(
    text: &[u8],
    lookup: &dyn Fn(&[u8]) -> Option<Vec<u8>>,
    refs: &mut Vec<Vec<u8>>,
) -> Vec<u8> {
    let get = |name: &[u8], refs: &mut Vec<Vec<u8>>| {
        refs.push(name.to_vec());
        lookup(name)
    };
    let mut out = Vec::new();
    let mut state = Expand::Word;
    let mut word = 0;
    let mut test_value = 0;
    let mut len = 0;
    let mut nest = 0i32;
    let mut i = 0;
    while i < text.len() {
        let c = text[i];
        match state {
            Expand::Word => {
                if c == b'$' {
                    state = Expand::Curly;
                }
            }
            Expand::Curly => {
                if c == b'{' {
                    out.extend_from_slice(&text[word..i - 1]);
                    word = i - 1;
                    state = Expand::Variable;
                    nest += 1;
                } else if c == b'$' {
                    out.extend_from_slice(&text[word..i]);
                    word = i + 1;
                    state = Expand::Word;
                } else if is_name_char(c) {
                    out.extend_from_slice(&text[word..i - 1]);
                    word = i - 1;
                    state = Expand::VariableRaw;
                } else {
                    state = Expand::Word;
                }
            }
            Expand::Variable => {
                if c == b'}' {
                    if let Some(value) = get(&text[word + 2..i], refs) {
                        out.extend_from_slice(&value);
                    }
                    word = i + 1;
                    state = Expand::Word;
                    nest -= 1;
                } else if c == b':' {
                    len = i - word - 2;
                    state = Expand::Test;
                }
            }
            Expand::Test => {
                match c {
                    b'-' => state = Expand::Default,
                    b'+' => state = Expand::Alternate,
                    _ => {
                        state = Expand::Word;
                        i += 1;
                        continue;
                    }
                }
                test_value = i + 1;
            }
            Expand::Default | Expand::Alternate => {
                if c == b'{' {
                    nest += 1;
                } else if c == b'}' {
                    nest -= 1;
                    if nest == 0 {
                        let found = get(&text[word + 2..word + 2 + len], refs);
                        let inner = &text[test_value..i];
                        let piece = match (found, state) {
                            (Some(_), Expand::Alternate) | (None, Expand::Default) => {
                                Some(replace(inner, lookup, refs))
                            }
                            (found, _) => found.filter(|_| state == Expand::Default),
                        };
                        if let Some(piece) = piece {
                            out.extend_from_slice(&piece);
                        }
                        word = i + 1;
                        state = Expand::Word;
                    }
                }
            }
            Expand::VariableRaw => {
                if !is_name_char(c) {
                    if let Some(value) = get(&text[word + 1..i], refs) {
                        out.extend_from_slice(&value);
                    }
                    word = i;
                    state = Expand::Word;
                    continue;
                }
            }
        }
        i += 1;
    }
    if state == Expand::VariableRaw {
        if let Some(value) = get(&text[word + 1..], refs) {
            out.extend_from_slice(&value);
        }
        return out;
    }
    out.extend_from_slice(&text[word..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(text: &str) -> Vec<(String, Option<String>)> {
        parse(text.as_bytes())
            .into_iter()
            .map(|a| (a.name_str(), a.value.map(|v| String::from_utf8(v).unwrap())))
            .collect()
    }

    fn pair(name: &str, value: Option<&str>) -> (String, Option<String>) {
        (name.to_owned(), value.map(str::to_owned))
    }

    #[test]
    fn line_grammar_as_measured() {
        let text = "export EX=1\n1BAD=2\n  Q14 = spaced-key  \nQ6=x # comment\n;semi=1\n  # c\nNOEQUALS\nQ7=a=b\nE=\nE2=\"\"\nE4=   \n";
        assert_eq!(
            values(text),
            [
                pair("export EX", Some("1")),
                pair("1BAD", Some("2")),
                pair("Q14", Some("spaced-key")),
                pair("Q6", Some("x # comment")),
                pair("Q7", Some("a=b")),
                pair("E", None),
                pair("E2", None),
                pair("E4", None),
            ]
        );
        assert!(!is_valid_name(b"export EX"));
        assert!(!is_valid_name(b"1BAD"));
        assert!(!is_valid_name(b"B-AD"));
        assert!(is_valid_name(b"_A1"));
    }

    #[test]
    fn quoting_and_escapes_as_measured() {
        let text = "Q1=\"a b\"\nQ2=e\\ f\nQ3='c $A d'\nQ4=\"g \\\"h\\\" $A\"\nQ5=\\$A\nQ8=x\"y z\"\nQ9=\"a\"  b\nQ10=cont \\\nnued\nQ11=\"multi\nline\"\nQ18=\"d\\q \\\\ \\$ \\`\"\n";
        assert_eq!(
            values(text),
            [
                pair("Q1", Some("a b")),
                pair("Q2", Some("e f")),
                pair("Q3", Some("c $A d")),
                pair("Q4", Some("g \"h\" $A")),
                pair("Q5", Some("$A")),
                pair("Q8", Some("x\"y z\"")),
                pair("Q9", Some("ab")),
                pair("Q10", Some("cont nued")),
                pair("Q11", Some("multi\nline")),
                pair("Q18", Some("d\\q \\ $ `")),
            ]
        );
        let all = parse(text.as_bytes());
        assert_eq!((all[7].line, all[7].last_line), (8, 9));
        assert_eq!((all[8].line, all[8].last_line), (10, 11));
        assert_eq!(all[9].line, 12);
    }

    #[test]
    fn an_open_quote_runs_to_the_end_of_the_file() {
        assert_eq!(
            values("Q19=\"open\nX=1\nY=2\n"),
            [pair("Q19", Some("open\nX=1\nY=2\n"))]
        );
        assert_eq!(values("NOEOL=1"), [pair("NOEOL", Some("1"))]);
        let only = parse(b"NOEOL=1");
        assert_eq!(only[0].span, 0..7);
    }

    #[test]
    fn comments_end_at_the_newline_even_after_a_backslash() {
        assert_eq!(values("# x \\\nA=1\n"), [pair("A", Some("1"))]);
    }

    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&[u8]) -> Option<Vec<u8>> {
        move |name: &[u8]| {
            pairs
                .iter()
                .find(|(n, _)| n.as_bytes() == name)
                .map(|(_, v)| v.as_bytes().to_vec())
        }
    }

    fn x(text: &str, lookup: &dyn Fn(&[u8]) -> Option<Vec<u8>>) -> String {
        String::from_utf8(expand(text.as_bytes(), lookup).value).unwrap()
    }

    #[test]
    fn expansion_as_measured() {
        let a = env(&[("A", "1"), ("FOO", "fromenv"), ("EMPTY", "e"), ("I", "")]);
        assert_eq!(x("${A}x", &a), "1x");
        assert_eq!(x("$A-y", &a), "1-y");
        assert_eq!(x("${UNSET:-dflt}", &a), "dflt");
        assert_eq!(x("${A:-dflt}", &a), "1");
        assert_eq!(x("${A:+alt}", &a), "alt");
        assert_eq!(x("${UNSET:+alt}", &a), "");
        assert_eq!(x("$UNSET.z", &a), ".z");
        assert_eq!(x("${UNSET:-${FOO}}", &a), "fromenv");
        assert_eq!(x("${A}${A}", &a), "11");
        assert_eq!(x("$$ $ end", &a), "$ $ end");
        assert_eq!(x("${A", &a), "${A");
        assert_eq!(x("${ A }", &a), "");
        assert_eq!(x("${A:=assign} ${A:-x}", &a), "${A:=assign} ${A:-x}");
        assert_eq!(x("${EMPTY-dash}", &a), "");
        assert_eq!(x("${I:-dflt}|${I:+alt}", &a), "|alt");
        assert_eq!(x("c $UNSET d", &a), "c  d");
        assert_eq!(x("${A:-${FOO}} ${UNSET:-${A}}", &a), "1 1");
        assert_eq!(x("$", &a), "$");
        assert_eq!(x("end$A", &a), "end1");
    }

    #[test]
    fn expansion_reports_the_names_it_looked_up() {
        let a = env(&[("PATH", "/bin")]);
        let out = expand(b"$HOME/bin:${PATH}", &a);
        assert_eq!(out.value, b"/bin:/bin");
        assert_eq!(out.refs, [b"HOME".to_vec(), b"PATH".to_vec()]);
    }

    #[test]
    fn names_blanks_escapes_and_comment_escapes() {
        assert!(!is_valid_name(b""));
        let names = |text: &[u8]| -> Vec<(String, Option<Vec<u8>>)> {
            parse(text)
                .into_iter()
                .map(|a| (a.name_str(), a.value))
                .collect()
        };
        // Blanks inside a key are kept; a backslash and newline inside
        // double quotes join the lines; a comment escape that is no
        // newline stays in the comment.
        assert_eq!(
            names(b"A  B =1\nQ=\"x\\\ny\"\n#c\\d\nC=2\n"),
            [
                ("A  B".to_owned(), Some(b"1".to_vec())),
                ("Q".to_owned(), Some(b"xy".to_vec())),
                ("C".to_owned(), Some(b"2".to_vec())),
            ]
        );
    }
}
