//! What the bar's blocklet scripts read and run, found without running
//! them.
//!
//! - **Resource calls** ([`calls`]): the `xrescat` and `trawlcat` calls of a
//!   script in any language, found lexically. A call is the word `xrescat`
//!   or `trawlcat`, or a path ending in `/xrescat` or `/trawlcat`, with no
//!   byte of `[A-Za-z0-9_.-]` right before it. After it come blanks, quotes
//!   and commas, then the key: the longest run of `[A-Za-z0-9_.-]`. A key
//!   followed at once by `$`, `{` or a backquote is not literal, and the
//!   call is left out. After the key, one closing quote and any blanks and
//!   commas are passed over; the default is then a quoted text (to the same
//!   quote, without escapes) or the text up to the end of the line or the
//!   first blank, `)`, backquote, quote, `,`, `]` or `;`. Lines whose first
//!   character other than blanks is `#` are skipped, except the first line
//!   of the file.
//! - **Shell scripts** ([`shell`]): the programs a shell script's own code
//!   runs where nothing guards against their absence.

use std::ops::Range;

pub mod shell;

/// One resource call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    /// The line, counted from 1.
    pub line: u32,
    /// The key read.
    pub key: String,
    /// Where the key stands on its line, in bytes.
    pub key_range: Range<usize>,
    /// The default the call prints when the resource is not set.
    pub default: Option<String>,
    /// Where the default stands on its line, quotes included.
    pub default_range: Option<Range<usize>>,
}

/// The programs that read resources for the blocklets.
const READERS: [&[u8]; 2] = [b"xrescat", b"trawlcat"];

/// Whether a byte may be part of a key, or may not stand right before a
/// call.
fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-')
}

/// Whether a byte ends the path a call's word may be written as.
fn ends_path(b: u8) -> bool {
    matches!(
        b,
        b' ' | b'\t'
            | b'"'
            | b'\''
            | b'`'
            | b'$'
            | b'('
            | b')'
            | b'{'
            | b'}'
            | b'['
            | b']'
            | b','
            | b';'
            | b'|'
            | b'&'
            | b'<'
            | b'>'
            | b'='
    )
}

/// Whether a line of a file is a comment line for the lexer: its first
/// character other than blanks is `#`, and it is not the file's first line.
pub fn is_comment_line(number: u32, line: &[u8]) -> bool {
    number > 1
        && line
            .iter()
            .find(|&&b| b != b' ' && b != b'\t')
            .is_some_and(|&b| b == b'#')
}

/// Every resource call of a file, in order.
pub fn calls(text: &[u8]) -> Vec<Call> {
    let mut out = Vec::new();
    for (index, line) in text.split(|&b| b == b'\n').enumerate() {
        let number = index as u32 + 1;
        if !is_comment_line(number, line) {
            out.extend(line_calls(number, line));
        }
    }
    out
}

/// The resource calls of one line, whatever its kind.
pub fn line_calls(number: u32, line: &[u8]) -> Vec<Call> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < line.len() {
        let found = READERS
            .iter()
            .filter_map(|word| find(&line[at..], word).map(|p| (at + p, word.len())))
            .min();
        let Some((start, len)) = found else {
            break;
        };
        at = start + len;
        if let Some(call) = call_at(number, line, start, len) {
            out.push(call);
        }
    }
    out
}

/// The first position of `needle` in `hay`.
fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// The call whose word is at `start..start + len`, if it is one.
fn call_at(number: u32, line: &[u8], start: usize, len: usize) -> Option<Call> {
    let end = start + len;
    if line.get(end).is_some_and(|&b| is_name_byte(b)) {
        return None;
    }
    let mut first = start;
    if start > 0 && line[start - 1] == b'/' {
        // A path: it runs back to the byte that ends it.
        while first > 0 && !ends_path(line[first - 1]) {
            first -= 1;
        }
    }
    if first > 0 && is_name_byte(line[first - 1]) {
        return None;
    }
    let mut at = end;
    while at < line.len() && matches!(line[at], b' ' | b'\t' | b'"' | b'\'' | b',') {
        at += 1;
    }
    let key_start = at;
    while at < line.len() && is_name_byte(line[at]) {
        at += 1;
    }
    if at == key_start {
        return None;
    }
    if line
        .get(at)
        .is_some_and(|&b| matches!(b, b'$' | b'{' | b'`'))
    {
        return None;
    }
    let key_range = key_start..at;
    let key = String::from_utf8_lossy(&line[key_range.clone()]).into_owned();
    if line.get(at).is_some_and(|&b| b == b'"' || b == b'\'') {
        at += 1;
    }
    while at < line.len() && matches!(line[at], b' ' | b'\t' | b',') {
        at += 1;
    }
    let (default, default_range) = match line.get(at) {
        Some(&quote) if quote == b'"' || quote == b'\'' => {
            let body = at + 1;
            let close = line[body..]
                .iter()
                .position(|&b| b == quote)
                .map(|p| body + p);
            let text_end = close.unwrap_or(line.len());
            let range_end = close.map_or(line.len(), |c| c + 1);
            (
                Some(&line[body..text_end]).filter(|t| !t.is_empty()),
                Some(at..range_end),
            )
        }
        Some(_) => {
            let mut stop = at;
            while stop < line.len()
                && !matches!(
                    line[stop],
                    b';' | b']' | b',' | b'\'' | b'"' | b'`' | b')' | b' ' | b'\t' | b'\r'
                )
            {
                stop += 1;
            }
            let text = &line[at..stop];
            (
                Some(text).filter(|t| !t.is_empty()),
                Some(at..stop).filter(|r| !r.is_empty()),
            )
        }
        None => (None, None),
    };
    Some(Call {
        line: number,
        key,
        key_range,
        default: default.map(|d| String::from_utf8_lossy(d).into_owned()),
        default_range,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(text: &str) -> Vec<(u32, String, Option<String>)> {
        calls(text.as_bytes())
            .into_iter()
            .map(|c| (c.line, c.key, c.default))
            .collect()
    }

    fn one(key: &str, default: Option<&str>) -> Vec<(u32, String, Option<String>)> {
        vec![(1, key.to_owned(), default.map(str::to_owned))]
    }

    #[test]
    fn shell_calls_read_the_key_and_the_default() {
        assert_eq!(
            keys("LABEL_ICON=$(xrescat i3xrocks.label.time \u{f017})"),
            one("i3xrocks.label.time", Some("\u{f017}"))
        );
        assert_eq!(
            keys("x=${label_icon:-$(xrescat i3xrocks.label.wifi W)}"),
            one("i3xrocks.label.wifi", Some("W"))
        );
        assert_eq!(
            keys("C=$(xrescat i3xrocks.value.color \"#D8DEE9\")"),
            one("i3xrocks.value.color", Some("#D8DEE9"))
        );
        assert_eq!(
            keys("xrescat i3xrocks.date.format2"),
            one("i3xrocks.date.format2", None)
        );
        assert_eq!(
            keys("F=$(trawlcat i3xrocks.date.format2 '%a %d %b')"),
            one("i3xrocks.date.format2", Some("%a %d %b"))
        );
    }

    #[test]
    fn perl_python_and_paths_are_calls_too() {
        assert_eq!(
            keys("my $l = `xrescat i3xrocks.label.cpu C`;"),
            one("i3xrocks.label.cpu", Some("C"))
        );
        assert_eq!(
            keys("os.popen(\"/usr/bin/xrescat i3xrocks.label.bluetooth B \")"),
            one("i3xrocks.label.bluetooth", Some("B"))
        );
        assert_eq!(
            keys("run([\"xrescat\", \"i3xrocks.value.color\", \"#D8DEE9\"])"),
            one("i3xrocks.value.color", Some("#D8DEE9"))
        );
        assert_eq!(
            keys("x = ['xrescat','i3xrocks.a.b','d']"),
            one("i3xrocks.a.b", Some("d"))
        );
    }

    #[test]
    fn nested_calls_are_each_found() {
        assert_eq!(
            keys(
                "xrescat wm.bar.background.color \"$(xrescat i3-wm.bar.background.color '#000')\""
            ),
            vec![
                (
                    1,
                    "wm.bar.background.color".to_owned(),
                    Some("$(xrescat i3-wm.bar.background.color '#000')".to_owned())
                ),
                (
                    1,
                    "i3-wm.bar.background.color".to_owned(),
                    Some("#000".to_owned())
                ),
            ]
        );
    }

    #[test]
    fn words_that_are_not_calls() {
        assert!(keys("myxrescat i3xrocks.a b").is_empty());
        assert!(keys("xrescat.sh i3xrocks.a b").is_empty());
        assert!(keys("my.xrescat i3xrocks.a b").is_empty());
        assert!(keys("command -v trawlcat >/dev/null").is_empty());
        assert!(keys("xrescat \"i3xrocks.$X.color\" red").is_empty());
        assert!(keys("xrescat i3xrocks.${X} red").is_empty());
        assert!(keys("xrescat i3xrocks.a`b` red").is_empty());
    }

    #[test]
    fn comment_lines_are_skipped_but_the_first_line() {
        assert_eq!(
            keys(
                "#!/bin/sh\n  # xrescat i3xrocks.two\n# xrescat i3xrocks.x\necho # xrescat i3xrocks.three"
            ),
            vec![(4, "i3xrocks.three".to_owned(), None)]
        );
        assert_eq!(
            keys("# xrescat i3xrocks.one x"),
            one("i3xrocks.one", Some("x"))
        );
    }

    #[test]
    fn ranges_cover_the_key_and_the_quoted_default() {
        let line = b"L=$(xrescat i3xrocks.l \"ab\")";
        let call = &line_calls(4, line)[0];
        assert_eq!(&line[call.key_range.clone()], b"i3xrocks.l");
        assert_eq!(&line[call.default_range.clone().unwrap()], b"\"ab\"");
        assert_eq!(call.line, 4);
        let call = &line_calls(1, b"xrescat i3xrocks.l ''")[0];
        assert_eq!(call.default, None);
    }
}
