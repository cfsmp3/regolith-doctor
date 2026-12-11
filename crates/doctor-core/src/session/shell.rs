//! The shell profile lines the doctor follows. It never runs a shell
//! file; it understands only:
//!
//! - `NAME=VALUE` or `export NAME=VALUE` at the top level of the file
//!   (never inside `if`, `case`, a loop, a function or braces), where
//!   VALUE is one word made of bare, `'…'` and `"…"` parts holding
//!   literal text, `$NAME` and `${NAME}` references and a leading `~/`;
//! - Ubuntu's stock `~/.profile` block that puts `$HOME/bin` or
//!   `$HOME/.local/bin` first in `PATH` when the directory exists;
//! - the two blocks of snapd's stock `/etc/profile.d/apps-bin-path.sh`:
//!   `if test -z "$NAME"; then export NAME=VALUE; fi`, which sets an
//!   empty variable, and
//!   `if test -n "${NAME##*DIR}" && test -n "${NAME##*DIR:*}"; then export NAME="${NAME}:DIR"; fi`,
//!   which appends `DIR` unless the value already ends with it or holds it
//!   followed by a `:` (and, as there, appends nothing to an empty value).
//!   This is how `/snap/bin` reaches `PATH` and `/var/lib/snapd/desktop`
//!   reaches `XDG_DATA_DIRS` in every session that reads the profiles.
//!
//! Every other line is ignored. A VALUE with anything else in it (command
//! substitution, `${NAME:-…}`, positional parameters…) is kept as an
//! assignment whose value is not known.

/// One part of a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    /// Literal text.
    Text(String),
    /// A variable reference.
    Var(String),
}

/// A value, as parts, or `None` when the doctor cannot follow it.
pub type Word = Option<Vec<Part>>;

/// A line the doctor follows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// `[export ]NAME=VALUE`.
    Assign {
        /// The variable.
        name: String,
        /// The value.
        value: Word,
        /// 1-based line.
        line: u32,
    },
    /// The stock block: `PATH="<dir>:$PATH"` when `<dir>`, under the home,
    /// is a directory. `dir` is relative to the home (`bin`, `.local/bin`).
    PathIfExists {
        /// The directory, relative to the home.
        dir: String,
        /// The line of the `PATH=` assignment.
        line: u32,
    },
    /// snapd's block: `NAME=VALUE` when `NAME` is empty or unset.
    DefaultIfEmpty {
        /// The variable.
        name: String,
        /// The value.
        value: Word,
        /// The line of the assignment.
        line: u32,
    },
    /// snapd's block: `:DIR` appended to a non-empty `NAME` that neither
    /// ends with `DIR` nor holds `DIR:`.
    AppendIfMissing {
        /// The variable.
        name: String,
        /// The directory.
        dir: Word,
        /// The line of the assignment.
        line: u32,
    },
}

impl Line {
    /// The line number.
    pub fn line(&self) -> u32 {
        match self {
            Line::Assign { line, .. }
            | Line::PathIfExists { line, .. }
            | Line::DefaultIfEmpty { line, .. }
            | Line::AppendIfMissing { line, .. } => *line,
        }
    }
}

/// The lines of a profile the doctor follows, in order.
pub fn parse(text: &str) -> Vec<Line> {
    let logical = logical_lines(text);
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut heredoc: Option<String> = None;
    let mut i = 0;
    while i < logical.len() {
        let (number, line) = (&logical[i].0, logical[i].1.as_str());
        i += 1;
        if let Some(end) = &heredoc {
            if line.trim_start_matches('\t') == end {
                heredoc = None;
            }
            continue;
        }
        let trimmed = line.trim();
        if depth == 0 {
            if let Some((dir, consumed, at)) = stock_block(&logical[i - 1..]) {
                out.push(Line::PathIfExists { dir, line: at });
                i += consumed - 1;
                continue;
            }
            if let Some((found, consumed)) = snapd_block(&logical[i - 1..]) {
                out.push(found);
                i += consumed - 1;
                continue;
            }
            if let Some(assign) = assignment(trimmed, *number) {
                out.push(assign);
            }
        }
        let (delta, doc) = structure(trimmed);
        depth = (depth + delta).max(0);
        heredoc = doc;
    }
    out
}

/// Lines with `\`-newline joins resolved, each with the number of its
/// first physical line.
fn logical_lines(text: &str) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    let mut pending: Option<(u32, String)> = None;
    for (index, raw) in text.lines().enumerate() {
        let number = index as u32 + 1;
        let (start, mut acc) = pending.take().unwrap_or((number, String::new()));
        if let Some(cut) = raw.strip_suffix('\\') {
            acc.push_str(cut);
            pending = Some((start, acc));
        } else {
            acc.push_str(raw);
            out.push((start, acc));
        }
    }
    if let Some(rest) = pending {
        out.push(rest);
    }
    out
}

/// Matches the stock `~/.profile` block at the start of `lines`: the
/// directory, how many lines it takes and the line of its assignment.
fn stock_block(lines: &[(u32, String)]) -> Option<(String, usize, u32)> {
    let mut rest = lines.iter().filter(|(_, l)| !l.trim().is_empty());
    let (_, head) = rest.next()?;
    let head = squeeze(head);
    let dir = ["bin", ".local/bin"].into_iter().find(|dir| {
        [
            format!("if [ -d \"$HOME/{dir}\" ] ; then"),
            format!("if [ -d \"$HOME/{dir}\" ]; then"),
        ]
        .contains(&head)
    })?;
    let (at, body) = rest.next()?;
    let body = squeeze(body);
    if body != format!("PATH=\"$HOME/{dir}:$PATH\"") {
        return None;
    }
    let (end_line, end) = rest.next()?;
    if squeeze(end) != "fi" {
        return None;
    }
    let consumed = lines.iter().position(|(n, _)| n == end_line)? + 1;
    Some((dir.to_owned(), consumed, *at))
}

/// Matches one of the blocks of snapd's `apps-bin-path.sh` at the start
/// of `lines`: the line it gives and how many lines it takes.
fn snapd_block(lines: &[(u32, String)]) -> Option<(Line, usize)> {
    let mut rest = lines.iter().filter(|(_, l)| !l.trim().is_empty());
    let (_, head) = rest.next()?;
    let head = squeeze(head);
    let cond = head
        .strip_prefix("if ")?
        .strip_suffix("; then")
        .map(str::trim_end)?;
    let (at, body) = rest.next()?;
    let Line::Assign { name, value, line } = assignment(body.trim(), *at)? else {
        return None;
    };
    let (end_line, end) = rest.next()?;
    if squeeze(end) != "fi" {
        return None;
    }
    let found = if [
        format!("test -z \"${name}\""),
        format!("test -z \"${{{name}}}\""),
    ]
    .contains(&cond.to_owned())
    {
        Line::DefaultIfEmpty { name, value, line }
    } else {
        // test -n "${NAME##*DIR}" && test -n "${NAME##*DIR:*}"
        let dir = cond
            .strip_prefix(&format!("test -n \"${{{name}##*"))?
            .split_once("}\" && test -n ")?
            .0;
        if cond != format!("test -n \"${{{name}##*{dir}}}\" && test -n \"${{{name}##*{dir}:*}}\"") {
            return None;
        }
        let (dir_word, tail) = word(dir)?;
        let dir_parts = dir_word.clone()?;
        let mut expected = vec![Part::Var(name.clone()), Part::Text(":".to_owned())];
        expected.extend(dir_parts);
        if !tail.is_empty() || value.map(merged) != Some(merged(expected)) {
            return None;
        }
        Line::AppendIfMissing {
            name,
            dir: dir_word,
            line,
        }
    };
    let consumed = lines.iter().position(|(n, _)| n == end_line)? + 1;
    Some((found, consumed))
}

/// Parts with neighbouring texts joined.
fn merged(parts: Vec<Part>) -> Vec<Part> {
    let mut out: Vec<Part> = Vec::new();
    for part in parts {
        match (out.last_mut(), part) {
            (Some(Part::Text(prev)), Part::Text(text)) => prev.push_str(&text),
            (_, part) => out.push(part),
        }
    }
    out
}

/// A line with runs of blanks made single spaces and ends trimmed.
fn squeeze(line: &str) -> String {
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `[export ]NAME=VALUE` with nothing after VALUE but a comment.
fn assignment(line: &str, number: u32) -> Option<Line> {
    let body = match line.strip_prefix("export") {
        Some(rest) if rest.starts_with([' ', '\t']) => rest.trim_start(),
        _ => line,
    };
    let eq = body.find('=')?;
    let name = &body[..eq];
    if !super::envfile::is_valid_name(name.as_bytes()) {
        return None;
    }
    let (value, rest) = word(&body[eq + 1..])?;
    let rest = rest.trim_start();
    if !(rest.is_empty() || rest.starts_with('#') || rest == ";") {
        return None;
    }
    Some(Line::Assign {
        name: name.to_owned(),
        value,
        line: number,
    })
}

/// Reads one shell word: its parts (`None` when not followed) and the text
/// after it. `None` when the text is not a single word (an unclosed
/// quote).
fn word(text: &str) -> Option<(Word, &str)> {
    let mut parts: Vec<Part> = Vec::new();
    let mut known = true;
    let bytes = text.as_bytes();
    let mut i = 0;
    let mut literal = String::new();
    let flush = |literal: &mut String, parts: &mut Vec<Part>| {
        if !literal.is_empty() {
            parts.push(Part::Text(std::mem::take(literal)));
        }
    };
    if text.starts_with("~/") {
        flush(&mut literal, &mut parts);
        parts.push(Part::Var("HOME".to_owned()));
        literal.push('/');
        i = 2;
    }
    while i < bytes.len() {
        let c = bytes[i];
        match c {
            b' ' | b'\t' | b';' | b'&' | b'|' | b'<' | b'>' => break,
            b'`' => {
                known = false;
                i = text[i + 1..]
                    .find('`')
                    .map_or(bytes.len(), |end| i + 1 + end + 1);
            }
            b'(' | b')' => {
                known = false;
                i += 1;
            }
            b'\\' => {
                if let Some(next) = text[i + 1..].chars().next() {
                    literal.push(next);
                    i += 1 + next.len_utf8();
                } else {
                    i += 1;
                }
            }
            b'\'' => {
                let end = text[i + 1..].find('\'')? + i + 1;
                literal.push_str(&text[i + 1..end]);
                i = end + 1;
            }
            b'"' => {
                i += 1;
                loop {
                    let c = *bytes.get(i)?;
                    match c {
                        b'"' => {
                            i += 1;
                            break;
                        }
                        b'\\' => {
                            let next = text[i + 1..].chars().next()?;
                            if !matches!(next, '$' | '`' | '"' | '\\') {
                                literal.push('\\');
                            }
                            literal.push(next);
                            i += 1 + next.len_utf8();
                        }
                        b'`' => {
                            known = false;
                            i = text[i + 1..]
                                .find('`')
                                .map_or(bytes.len(), |end| i + 1 + end + 1);
                        }
                        b'$' => {
                            i = dollar(text, i, &mut literal, &mut parts, &mut known);
                        }
                        _ => {
                            let ch = text[i..].chars().next()?;
                            literal.push(ch);
                            i += ch.len_utf8();
                        }
                    }
                }
            }
            b'$' => {
                i = dollar(text, i, &mut literal, &mut parts, &mut known);
            }
            _ => {
                let ch = text[i..].chars().next()?;
                literal.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    flush(&mut literal, &mut parts);
    Some((known.then_some(parts), &text[i..]))
}

/// Reads a `$` at `at`: `$NAME`, `${NAME}`, or something not followed.
/// Returns where reading continues.
fn dollar(
    text: &str,
    at: usize,
    literal: &mut String,
    parts: &mut Vec<Part>,
    known: &mut bool,
) -> usize {
    let bytes = text.as_bytes();
    let rest = &text[at + 1..];
    let name_len = |s: &str| {
        let b = s.as_bytes();
        if b.first()
            .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
        {
            b.iter()
                .take_while(|c| c.is_ascii_alphanumeric() || **c == b'_')
                .count()
        } else {
            0
        }
    };
    if let Some(inner) = rest.strip_prefix('{') {
        let len = name_len(inner);
        if len > 0 && inner.as_bytes().get(len) == Some(&b'}') {
            if !literal.is_empty() {
                parts.push(Part::Text(std::mem::take(literal)));
            }
            parts.push(Part::Var(inner[..len].to_owned()));
            return at + 2 + len + 1;
        }
        *known = false;
        // Skip to the closing brace, if any, so the word ends where the
        // shell's would.
        return match inner.find('}') {
            Some(close) => at + 2 + close + 1,
            None => bytes.len(),
        };
    }
    let len = name_len(rest);
    if len > 0 {
        if !literal.is_empty() {
            parts.push(Part::Text(std::mem::take(literal)));
        }
        parts.push(Part::Var(rest[..len].to_owned()));
        return at + 1 + len;
    }
    match rest.as_bytes().first() {
        // A lone `$` before a blank, a quote or the end is literal.
        None | Some(b' ' | b'\t' | b'"' | b'\'') => {
            literal.push('$');
            at + 1
        }
        Some(b'(') => {
            *known = false;
            closing(bytes, at + 1, b'(', b')')
        }
        _ => {
            *known = false;
            at + 2
        }
    }
}

/// The index after the bracket that closes the one at `open`, or the end.
fn closing(bytes: &[u8], open: usize, left: u8, right: u8) -> usize {
    let mut depth = 0;
    for (i, &b) in bytes.iter().enumerate().skip(open) {
        if b == left {
            depth += 1;
        } else if b == right {
            depth -= 1;
            if depth == 0 {
                return i + 1;
            }
        }
    }
    bytes.len()
}

/// How a line changes the nesting depth, and the end word of a here
/// document it starts.
fn structure(line: &str) -> (i32, Option<String>) {
    let mut delta = 0;
    let mut heredoc = None;
    let mut command_position = true;
    for token in tokens(line) {
        match token.as_str() {
            ";" | "&&" | "||" | "|" | "&" => {
                command_position = true;
                continue;
            }
            "if" | "case" | "for" | "while" | "until" | "select" | "{" | "("
                if command_position =>
            {
                delta += 1;
            }
            "fi" | "esac" | "done" | "}" | ")" if command_position => delta -= 1,
            "then" | "do" | "else" | "elif" => {
                command_position = true;
                continue;
            }
            t if t.starts_with("<<") => {
                let end = t
                    .trim_start_matches("<<")
                    .trim_start_matches('-')
                    .trim_matches(['\'', '"']);
                if !end.is_empty() {
                    heredoc = Some(end.to_owned());
                }
            }
            t if t.ends_with("()") => {
                // A function definition: its body opens with `{` or `(`.
                command_position = true;
                continue;
            }
            _ => {}
        }
        command_position = false;
    }
    (delta, heredoc)
}

/// Splits a line into words and operators, quotes kept inside words, a
/// comment dropped.
fn tokens(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut chars = line.chars().peekable();
    let mut quote: Option<char> = None;
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            word.push(c);
            if c == q {
                quote = None;
            } else if c == '\\' && q == '"' {
                if let Some(n) = chars.next() {
                    word.push(n);
                }
            }
            continue;
        }
        match c {
            '\'' | '"' => {
                quote = Some(c);
                word.push(c);
            }
            '\\' => {
                word.push(c);
                if let Some(n) = chars.next() {
                    word.push(n);
                }
            }
            '#' if word.is_empty() => break,
            ' ' | '\t' => {
                if !word.is_empty() {
                    out.push(std::mem::take(&mut word));
                }
            }
            ';' | '&' | '|' => {
                if !word.is_empty() {
                    out.push(std::mem::take(&mut word));
                }
                let mut op = c.to_string();
                if chars.peek() == Some(&c) {
                    op.push(c);
                    chars.next();
                }
                out.push(op);
            }
            _ => word.push(c),
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

/// A value's text, with `lookup` giving each variable: `Some(Some(v))`
/// set, `Some(None)` unset, `None` not known. `None` when the value or a
/// variable it uses is not known.
pub fn evaluate(word: &Word, lookup: &dyn Fn(&str) -> Option<Option<String>>) -> Option<String> {
    let parts = word.as_ref()?;
    let mut out = String::new();
    for part in parts {
        match part {
            Part::Text(text) => out.push_str(text),
            Part::Var(name) => out.push_str(&lookup(name)?.unwrap_or_default()),
        }
    }
    Some(out)
}

/// Whether a value refers to `name`.
pub fn refers_to(word: &Word, name: &str) -> bool {
    word.as_ref()
        .is_some_and(|parts| parts.iter().any(|p| matches!(p, Part::Var(n) if n == name)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Part {
        Part::Text(s.to_owned())
    }

    fn var(s: &str) -> Part {
        Part::Var(s.to_owned())
    }

    #[test]
    fn top_level_assignments_only() {
        let profile = "# c\nexport PATH=\"$HOME/onlybash/bin:$PATH\"\nGTK_IM_MODULE=xim\nif [ -n \"$X\" ]; then\n  export INSIDE=1\nfi\nf() {\n  IN_FN=1\n}\nfor i in a; do\n  LOOP=1\ndone\nA=1 B=2\nB=$(id -u)\nC=~/x # comment\nD='a b'\"$C\"\nE=${X:-y}\ncase $x in\n  a) CASE=1 ;;\nesac\nAFTER=ok\n";
        let lines = parse(profile);
        assert_eq!(
            lines,
            [
                Line::Assign {
                    name: "PATH".into(),
                    value: Some(vec![var("HOME"), text("/onlybash/bin:"), var("PATH")]),
                    line: 2,
                },
                Line::Assign {
                    name: "GTK_IM_MODULE".into(),
                    value: Some(vec![text("xim")]),
                    line: 3,
                },
                Line::Assign {
                    name: "B".into(),
                    value: None,
                    line: 14,
                },
                Line::Assign {
                    name: "C".into(),
                    value: Some(vec![var("HOME"), text("/x")]),
                    line: 15,
                },
                Line::Assign {
                    name: "D".into(),
                    value: Some(vec![text("a b"), var("C")]),
                    line: 16,
                },
                Line::Assign {
                    name: "E".into(),
                    value: None,
                    line: 17,
                },
                Line::Assign {
                    name: "AFTER".into(),
                    value: Some(vec![text("ok")]),
                    line: 21,
                },
            ]
        );
    }

    #[test]
    fn snapds_profile_blocks() {
        // snapd 2.78's /etc/profile.d/apps-bin-path.sh, and spellings of
        // the same blocks with a literal folder and `$NAME`.
        let profile = "snap_bin_path=\"/snap/bin\"\n\
            if test -n \"${PATH##*${snap_bin_path}}\" && test -n \"${PATH##*${snap_bin_path}:*}\"; then\n    export PATH=\"$PATH:${snap_bin_path}\"\nfi\n\n\
            if test -z \"$XDG_DATA_DIRS\" ; then\n    export XDG_DATA_DIRS=\"/usr/local/share:/usr/share\"\nfi\n\
            if test -z \"${X}\"; then\n  X=1\nfi\n\
            if test -n \"${XDG_DATA_DIRS##*/var/lib/snapd/desktop}\" && test -n \"${XDG_DATA_DIRS##*/var/lib/snapd/desktop:*}\"; then\n    export XDG_DATA_DIRS=\"${XDG_DATA_DIRS}:/var/lib/snapd/desktop\"\nfi\n";
        assert_eq!(
            parse(profile),
            [
                Line::Assign {
                    name: "snap_bin_path".into(),
                    value: Some(vec![text("/snap/bin")]),
                    line: 1
                },
                Line::AppendIfMissing {
                    name: "PATH".into(),
                    dir: Some(vec![var("snap_bin_path")]),
                    line: 3
                },
                Line::DefaultIfEmpty {
                    name: "XDG_DATA_DIRS".into(),
                    value: Some(vec![text("/usr/local/share:/usr/share")]),
                    line: 7
                },
                Line::DefaultIfEmpty {
                    name: "X".into(),
                    value: Some(vec![text("1")]),
                    line: 10
                },
                Line::AppendIfMissing {
                    name: "XDG_DATA_DIRS".into(),
                    dir: Some(vec![text("/var/lib/snapd/desktop")]),
                    line: 13
                },
            ]
        );
        assert!(parse(profile).iter().map(Line::line).eq([1, 3, 7, 10, 13]));
        // Anything else inside such an `if` is not followed: another
        // test, a body for another variable or folder, another word after
        // the folder, a second line, or no `fi`.
        for other in [
            "if test -n \"$A\"; then\n  A=1\nfi\n",
            "if test -z \"$A\"; then\n  B=1\nfi\n",
            "if test -z \"$A\"; then\n  A=1\n  B=2\nfi\n",
            "if test -n \"${A##*/x}\" && test -n \"${A##*/x:*}\"; then\n  A=\"$A:/y\"\nfi\n",
            "if test -n \"${A##*/x}\" && test -n \"${A##*/y:*}\"; then\n  A=\"$A:/x\"\nfi\n",
            "if test -n \"${A##*/x y}\" && test -n \"${A##*/x y:*}\"; then\n  A=\"$A:/x y\"\nfi\n",
            "if test -n \"${A##*/x}\" && test -n \"${A##*/x:*}\"; then\n  A=\"$B:/x\"\nfi\n",
            "if test -n \"${A##*/x}\" && test -n \"${A##*/x:*}\" then\n  A=\"$A:/x\"\nfi\n",
            "if test -z \"$A\"; then\n  A=1\n",
        ] {
            assert_eq!(parse(other), [], "{other}");
        }
    }

    #[test]
    fn the_stock_profile_block() {
        let profile = "if [ -n \"$BASH_VERSION\" ]; then\n    if [ -f \"$HOME/.bashrc\" ]; then\n\t. \"$HOME/.bashrc\"\n    fi\nfi\n\n# set PATH so it includes user's private bin if it exists\nif [ -d \"$HOME/bin\" ] ; then\n    PATH=\"$HOME/bin:$PATH\"\nfi\n\nif [ -d \"$HOME/.local/bin\" ] ; then\n    PATH=\"$HOME/.local/bin:$PATH\"\nfi\nX=1\n";
        assert_eq!(
            parse(profile),
            [
                Line::PathIfExists {
                    dir: "bin".into(),
                    line: 9
                },
                Line::PathIfExists {
                    dir: ".local/bin".into(),
                    line: 13
                },
                Line::Assign {
                    name: "X".into(),
                    value: Some(vec![text("1")]),
                    line: 15
                },
            ]
        );
    }

    #[test]
    fn evaluation() {
        let word = Some(vec![var("HOME"), text("/bin:"), var("PATH")]);
        let lookup = |n: &str| match n {
            "HOME" => Some(Some("/home/user".to_owned())),
            "PATH" => Some(Some("/usr/bin".to_owned())),
            "UNK" => None,
            _ => Some(None),
        };
        assert_eq!(
            evaluate(&word, &lookup).as_deref(),
            Some("/home/user/bin:/usr/bin")
        );
        assert_eq!(evaluate(&Some(vec![var("UNK")]), &lookup), None);
        assert_eq!(
            evaluate(&Some(vec![var("NOPE"), text("x")]), &lookup).as_deref(),
            Some("x")
        );
        assert!(refers_to(&word, "PATH"));
    }

    /// A word's parts (`None` when not followed) and what follows it.
    fn read(text: &str) -> Option<(Word, &str)> {
        word(text)
    }

    #[test]
    fn words_with_escapes_quotes_and_what_is_not_followed() {
        assert_eq!(read("a\\ b c"), Some((Some(vec![text("a b")]), " c")));
        // A backslash at the very end escapes nothing.
        assert_eq!(read("a\\"), Some((Some(vec![text("a")]), "")));
        // Command substitutions and subshells are not followed; the word
        // ends where the shell's would.
        assert_eq!(read("`id -u`x; y"), Some((None, "; y")));
        assert_eq!(read("`id"), Some((None, "")));
        assert_eq!(read("a(b)"), Some((None, "")));
        assert_eq!(read("$(id -u) z"), Some((None, " z")));
        assert_eq!(read("$(id"), Some((None, "")));
        assert_eq!(read("\"`id`\""), Some((None, "")));
        assert_eq!(read("\"`id\""), None);
        // In double quotes a backslash escapes only $ ` " and itself.
        assert_eq!(
            read(r#""a\$b\x\"c\\d""#),
            Some((Some(vec![text("a$b\\x\"c\\d")]), ""))
        );
        // Unclosed quotes are no word at all.
        assert_eq!(read("\"a\\"), None);
        assert_eq!(read("\"abc"), None);
        assert_eq!(read("'abc"), None);
        // References.
        assert_eq!(
            read("a${HOME}b$USER"),
            Some((
                Some(vec![text("a"), var("HOME"), text("b"), var("USER")]),
                ""
            ))
        );
        assert_eq!(
            read("\"x${HOME}\""),
            Some((Some(vec![text("x"), var("HOME")]), ""))
        );
        assert_eq!(read("${X:-y} z"), Some((None, " z")));
        assert_eq!(read("${X"), Some((None, "")));
        assert_eq!(read("$1"), Some((None, "")));
        // A lone `$` is literal.
        assert_eq!(read("a$"), Some((Some(vec![text("a$")]), "")));
        assert_eq!(read("${HOME}"), Some((Some(vec![var("HOME")]), "")));
        // Nested parentheses in a command substitution.
        assert_eq!(read("$(a (b) c) z"), Some((None, " z")));
        assert_eq!(read("\"a$\""), Some((Some(vec![text("a$")]), "")));
    }

    #[test]
    fn here_documents_quotes_and_continued_lines() {
        let profile = "cat <<-'EOF'\nIN_DOC=1\n\tEOF\necho << x\necho if then\nX=\"a;b\" # c\nY=a\\;b\nZ=1 \\\n# c\nNOT=1 echo\nTAIL=1\\";
        assert_eq!(
            parse(profile),
            [
                Line::Assign {
                    name: "X".into(),
                    value: Some(vec![text("a;b")]),
                    line: 6
                },
                Line::Assign {
                    name: "Y".into(),
                    value: Some(vec![text("a;b")]),
                    line: 7
                },
                Line::Assign {
                    name: "Z".into(),
                    value: Some(vec![text("1")]),
                    line: 8
                },
                Line::Assign {
                    name: "TAIL".into(),
                    value: Some(vec![text("1")]),
                    line: 11
                },
            ]
        );
        assert_eq!(parse(profile)[1].line(), 7);
        let block = Line::PathIfExists {
            dir: "bin".into(),
            line: 2,
        };
        assert_eq!(block.line(), 2);
        // A name that is not one is no assignment.
        assert_eq!(parse("9X=1\n"), []);
        // A keyword that is no command opens nothing.
        for word in ["if", "case", "for", "while", "until", "select", "{", "("] {
            assert_eq!(structure(&format!("echo {word}")), (0, None), "{word}");
        }
        // A backslash at the end of a line, quoted or not.
        assert_eq!(tokens("x \"a\\"), ["x", "\"a\\"]);
        assert_eq!(tokens("x \\"), ["x", "\\"]);
        // Words with quotes and escapes keep the structure right.
        assert_eq!(
            tokens(r#"echo "a\"b" c\ d && x"#),
            ["echo", r#""a\"b""#, "c\\ d", "&&", "x"]
        );
    }

    #[test]
    fn a_stock_block_that_differs_is_no_block() {
        // Another body, or no `fi` after it: ordinary lines.
        for profile in [
            "if [ -d \"$HOME/bin\" ]; then\n  PATH=\"$HOME/other:$PATH\"\nfi\n",
            "if [ -d \"$HOME/bin\" ]; then\n  PATH=\"$HOME/bin:$PATH\"\nelse\n  X=1\nfi\n",
        ] {
            assert!(parse(profile).is_empty(), "{profile}");
        }
    }
}
