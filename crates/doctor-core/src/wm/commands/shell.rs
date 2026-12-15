//! The words a POSIX shell makes of the text an `exec` hands it, as far as
//! desktop-entry field codes need: where each word starts and ends, and
//! whether it carries quoting of its own.
//!
//! Blanks and newlines separate words, and so do the operators `;`, `&`,
//! `|`, `(`, `)`, `<` and `>` outside quotes; single quotes, double quotes
//! and a backslash quote what they enclose; `$(…)`, `${…}` and backquotes
//! stay inside the word they start in; a `#` that starts a word starts a
//! comment that runs to the end of the text.

use std::ops::Range;

/// The desktop-entry field codes, in the order the specification lists
/// them.
pub const FIELD_CODES: [&str; 13] = [
    "%f", "%F", "%u", "%U", "%d", "%D", "%n", "%N", "%i", "%c", "%k", "%v", "%m",
];

/// Whether `word` is exactly one of the [`FIELD_CODES`].
pub fn is_field_code(word: &str) -> bool {
    FIELD_CODES.contains(&word)
}

/// Text handed to the shell, with the byte offset each of its bytes has in
/// the command it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellText {
    /// The text the shell receives.
    pub text: String,
    /// For each byte of `text`, its offset in the command.
    pub map: Vec<usize>,
}

impl ShellText {
    /// A stretch of the command handed over unchanged.
    pub fn verbatim(command: &str, range: Range<usize>) -> Self {
        ShellText {
            text: command[range.clone()].to_owned(),
            map: range.collect(),
        }
    }

    /// The command range a range of `text` covers.
    pub fn source(&self, range: Range<usize>) -> Range<usize> {
        if range.is_empty() {
            let at = self.map.get(range.start).copied().unwrap_or_default();
            return at..at;
        }
        self.map[range.start]..self.map[range.end - 1] + 1
    }
}

fn is_operator(b: u8) -> bool {
    matches!(b, b';' | b'&' | b'|' | b'(' | b')' | b'<' | b'>')
}

fn is_separator(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n') || is_operator(b)
}

/// Skips the inside of `$(`…`)`, `${`…`}` or a backquote opened just
/// before `at`, honouring quotes and nesting; the offset after the close.
fn skip_substitution(bytes: &[u8], mut at: usize, close: u8) -> usize {
    let open = match close {
        b')' => Some(b'('),
        b'}' => Some(b'{'),
        _ => None,
    };
    let mut depth = 1;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 1,
            b'\'' if close != b'`' => {
                at += 1;
                while at < bytes.len() && bytes[at] != b'\'' {
                    at += 1;
                }
            }
            b'"' if close != b'`' => {
                at += 1;
                while at < bytes.len() && bytes[at] != b'"' {
                    if bytes[at] == b'\\' {
                        at += 1;
                    }
                    at += 1;
                }
            }
            b if Some(b) == open => depth += 1,
            b if b == close => {
                depth -= 1;
                if depth == 0 {
                    return at + 1;
                }
            }
            _ => {}
        }
        at += 1;
    }
    bytes.len()
}

/// The words of `text`: each word's byte range as written, quotes
/// included.
pub fn words(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut words = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if is_separator(bytes[at]) {
            at += 1;
            continue;
        }
        if bytes[at] == b'#' {
            break;
        }
        let start = at;
        while at < bytes.len() && !is_separator(bytes[at]) {
            match bytes[at] {
                b'\\' => at += 2,
                b'\'' => {
                    at += 1;
                    while at < bytes.len() && bytes[at] != b'\'' {
                        at += 1;
                    }
                    at += 1;
                }
                b'"' => {
                    at += 1;
                    while at < bytes.len() && bytes[at] != b'"' {
                        if bytes[at] == b'\\' {
                            at += 1;
                        }
                        at += 1;
                    }
                    at += 1;
                }
                b'`' => at = skip_substitution(bytes, at + 1, b'`'),
                b'$' if matches!(bytes.get(at + 1), Some(b'(')) => {
                    at = skip_substitution(bytes, at + 2, b')');
                }
                b'$' if matches!(bytes.get(at + 1), Some(b'{')) => {
                    at = skip_substitution(bytes, at + 2, b'}');
                }
                _ => at += 1,
            }
        }
        let end = at.min(bytes.len());
        words.push(start..end);
        at = end;
    }
    words
}

/// The field codes the shell receives as words of their own, unquoted:
/// each code with its range in `text`.
pub fn field_codes(text: &str) -> Vec<(String, Range<usize>)> {
    words(text)
        .into_iter()
        .filter(|w| is_field_code(&text[w.clone()]))
        .map(|w| (text[w.clone()].to_owned(), w))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(text: &str) -> Vec<&str> {
        words(text).into_iter().map(|w| &text[w]).collect()
    }

    #[test]
    fn words_keep_quoting_and_substitutions_together() {
        assert_eq!(
            shown(r#"a "b c" 'd e' f\ g $(h i) ${j k} `l m`"#),
            [
                "a", "\"b c\"", "'d e'", "f\\ g", "$(h i)", "${j k}", "`l m`"
            ]
        );
        assert_eq!(shown("a;b&&c|d>e (f)"), ["a", "b", "c", "d", "e", "f"]);
        assert_eq!(shown("a #b c"), ["a"]);
        assert_eq!(shown("a#b"), ["a#b"]);
        assert_eq!(shown("x \"unterminated"), ["x", "\"unterminated"]);
    }

    #[test]
    fn field_codes_count_only_bare_words() {
        let codes =
            |t: &str| -> Vec<String> { field_codes(t).into_iter().map(|(c, _)| c).collect() };
        assert_eq!(codes("/opt/x %U"), ["%U"]);
        assert_eq!(
            codes("/opt/x %f %F %u %k %v %m"),
            ["%f", "%F", "%u", "%k", "%v", "%m"]
        );
        assert!(codes("/opt/x '%U' \"%U\" \\%U %U%U %%U %x %").is_empty());
        assert_eq!(codes("/opt/x %U&"), ["%U"]);
        assert!(codes("sh -c 'x %U'").is_empty());
        assert!(codes("x # %U").is_empty());
        assert_eq!(field_codes("x %U")[0].1, 2..4);
    }

    #[test]
    fn a_shell_text_maps_back_to_the_command() {
        let t = ShellText::verbatim("exec /opt/x %U", 5..14);
        assert_eq!(t.text, "/opt/x %U");
        assert_eq!(t.source(7..9), 12..14);
    }
}
