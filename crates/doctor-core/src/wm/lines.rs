//! Physical and logical lines of a window manager configuration file.
//!
//! Both window managers join a line that ends in a backslash with the next
//! physical line, dropping the backslash and the newline. i3 never joins a
//! comment, a line whose first word starts with `#`; sway skips the join
//! only when the very first byte of the line is `#`, so an indented comment
//! ending in a backslash swallows the next line.

use std::ops::Range;

use super::Wm;

/// One logical line: a physical line with the lines continuing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// Its first physical line, 1-based.
    pub first: u32,
    /// Its last physical line.
    pub last: u32,
    /// The bytes of all its physical lines, without the last newline.
    pub range: Range<usize>,
    /// The joined text, continuations removed.
    pub text: String,
    /// Whether the window manager reads it as a comment (its first
    /// character other than blanks is `#`).
    pub comment: bool,
}

impl Line {
    /// Whether the line holds nothing but blanks.
    pub fn is_blank(&self) -> bool {
        self.text.trim().is_empty()
    }
}

/// The physical lines of a file: each one's bytes without its newline, and
/// whether a newline ended it.
fn physical(bytes: &[u8]) -> Vec<(Range<usize>, bool)> {
    let mut lines = Vec::new();
    let mut start = 0;
    for (at, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            lines.push((start..at, true));
            start = at + 1;
        }
    }
    if start < bytes.len() {
        lines.push((start..bytes.len(), false));
    }
    lines
}

fn starts_comment(bytes: &[u8]) -> bool {
    bytes
        .iter()
        .find(|&&b| b != b' ' && b != b'\t')
        .is_some_and(|&b| b == b'#')
}

/// The logical lines of a file as `wm` reads them.
pub fn logical(bytes: &[u8], wm: Wm) -> Vec<Line> {
    let physical = physical(bytes);
    let mut lines = Vec::new();
    let mut index = 0;
    while index < physical.len() {
        let (range, _) = physical[index].clone();
        let first = &bytes[range.clone()];
        let joins = match wm {
            Wm::I3 => !starts_comment(first),
            Wm::Sway => first.first() != Some(&b'#'),
        };
        let mut text: Vec<u8> = first.to_vec();
        let mut end = range.end;
        let mut last = index;
        while joins && text.last() == Some(&b'\\') && physical[last].1 && last + 1 < physical.len()
        {
            text.pop();
            last += 1;
            let next = physical[last].0.clone();
            text.extend_from_slice(&bytes[next.clone()]);
            end = next.end;
        }
        let comment = starts_comment(&text);
        lines.push(Line {
            first: index as u32 + 1,
            last: last as u32 + 1,
            range: range.start..end,
            text: String::from_utf8_lossy(&text).into_owned(),
            comment,
        });
        index = last + 1;
    }
    lines
}

/// Splits a line into arguments as sway does: blanks separate them except
/// inside double or single quotes, which stay part of the argument, and a
/// backslash keeps the next character.
pub fn split_args(text: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                current.push(c);
                if let Some(next) = chars.next() {
                    current.push(next);
                }
                started = true;
            }
            '"' | '\'' if quote.is_none() => {
                quote = Some(c);
                current.push(c);
                started = true;
            }
            c if Some(c) == quote => {
                quote = None;
                current.push(c);
            }
            ' ' | '\t' if quote.is_none() => {
                if started {
                    args.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            c => {
                current.push(c);
                started = true;
            }
        }
    }
    if started {
        args.push(current);
    }
    args
}

/// Where the arguments [`split_args`] finds lie in `text`, as byte ranges.
pub fn split_arg_ranges(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut quote: Option<char> = None;
    let mut start: Option<usize> = None;
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '\\' => {
                start.get_or_insert(at);
                chars.next();
            }
            '"' | '\'' if quote.is_none() => {
                quote = Some(c);
                start.get_or_insert(at);
            }
            c if Some(c) == quote => quote = None,
            ' ' | '\t' if quote.is_none() => {
                if let Some(from) = start.take() {
                    ranges.push(from..at);
                }
            }
            _ => {
                start.get_or_insert(at);
            }
        }
    }
    if let Some(from) = start {
        ranges.push(from..text.len());
    }
    ranges
}

/// An argument with one pair of surrounding quotes removed.
pub fn strip_quotes(arg: &str) -> &str {
    for q in ['"', '\''] {
        if arg.len() >= 2 && arg.starts_with(q) && arg.ends_with(q) {
            return &arg[1..arg.len() - 1];
        }
    }
    arg
}

/// The first word of a line and the rest after the blanks that follow it.
pub fn first_word(text: &str) -> (&str, &str) {
    let text = text.trim_start_matches([' ', '\t']);
    match text.find([' ', '\t']) {
        Some(at) => (&text[..at], text[at..].trim_start_matches([' ', '\t'])),
        None => (text, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(lines: &[Line]) -> Vec<(u32, &str, bool)> {
        lines
            .iter()
            .map(|l| (l.first, l.text.as_str(), l.comment))
            .collect()
    }

    const CONT: &[u8] =
        b"bindsym a nop one \\\n    two\n# c \\\nbindsym b x\n  # d \\\nbindsym c y\n";

    #[test]
    fn i3_never_joins_a_comment() {
        let lines = logical(CONT, Wm::I3);
        assert_eq!(
            texts(&lines),
            [
                (1, "bindsym a nop one     two", false),
                (3, "# c \\", true),
                (4, "bindsym b x", false),
                (5, "  # d \\", true),
                (6, "bindsym c y", false),
            ]
        );
        assert_eq!(lines[0].last, 2);
        assert_eq!(lines[0].range, 0..27);
    }

    #[test]
    fn sway_joins_an_indented_comment() {
        let lines = logical(CONT, Wm::Sway);
        assert_eq!(
            texts(&lines),
            [
                (1, "bindsym a nop one     two", false),
                (3, "# c \\", true),
                (4, "bindsym b x", false),
                (5, "  # d bindsym c y", true),
            ]
        );
    }

    #[test]
    fn a_comment_line_is_joined_onto_a_continued_line() {
        let lines = logical(b"exec a \\\n# b\nx\n", Wm::I3);
        assert_eq!(texts(&lines), [(1, "exec a # b", false), (3, "x", false)]);
        // A last line without a newline is not continued.
        assert_eq!(logical(b"exec a \\", Wm::I3)[0].text, "exec a \\");
    }

    #[test]
    fn arguments_split_like_sway() {
        assert_eq!(
            split_args(r#"exec  "a  b" c\ d 'e f'"#),
            ["exec", "\"a  b\"", "c\\ d", "'e f'"]
        );
        let text = r#"exec  "a  b" c\ d 'e f'"#;
        let shown: Vec<&str> = split_arg_ranges(text)
            .into_iter()
            .map(|r| &text[r])
            .collect();
        assert_eq!(shown, split_args(text));
        assert_eq!(strip_quotes("\"x y\""), "x y");
        assert_eq!(first_word("  set $a  b c "), ("set", "$a  b c "));
    }

    #[test]
    fn a_final_backslash_stays() {
        assert_eq!(split_args("exec a\\"), ["exec", "a\\"]);
    }
}
