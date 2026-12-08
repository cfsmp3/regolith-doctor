//! The expansion kanshi applies to an `include` path through `wordexp`:
//! the part of it that a file can be judged by.
//!
//! - `~` at the start (alone or before `/`), `$HOME` and `${HOME}` expand to
//!   the home; any other variable, `~user`, command substitution and
//!   arithmetic are not modelled and make the include an error.
//! - Backslashes, single and double quotes are removed the way the shell
//!   removes them; what they quote is literal. A backslash that ends the
//!   path is an error, as in `wordexp`.
//! - Unquoted blanks split the path into several paths; an unquoted
//!   newline or one of `|&;<>(){}` is an error, as in `wordexp`.
//! - Unquoted `*`, `?` and `[...]` glob, inside the root, in byte order. A
//!   leading `.` in a name is only matched literally. A pattern matching
//!   nothing stays as written.

use crate::rootfs::{FileKind, FsError, RootFs};

/// One path an include expands to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Path {
    /// The path.
    pub path: String,
    /// Whether it is a pattern that matched nothing.
    pub unmatched: bool,
}

/// A byte with whether it was quoted.
type Char = (u8, bool);

/// Expands `word`; `Err` holds why `wordexp` fails or is not modelled.
pub(crate) fn expand(
    fs: &RootFs,
    word: &[u8],
    home: Option<&str>,
) -> Result<Result<Vec<Path>, String>, FsError> {
    let fields = match fields(word, home) {
        Ok(fields) => fields,
        Err(message) => return Ok(Err(message)),
    };
    let mut out = Vec::new();
    for field in fields {
        let literal: Vec<u8> = field.iter().map(|&(b, _)| b).collect();
        let literal = String::from_utf8_lossy(&literal).into_owned();
        let pattern = field
            .iter()
            .any(|&(b, quoted)| !quoted && matches!(b, b'*' | b'?' | b'['));
        if !pattern || !literal.starts_with('/') {
            out.push(Path {
                path: literal,
                unmatched: false,
            });
            continue;
        }
        let matches = glob(fs, &field)?;
        if matches.is_empty() {
            out.push(Path {
                path: literal,
                unmatched: true,
            });
        }
        out.extend(matches.into_iter().map(|path| Path {
            path,
            unmatched: false,
        }));
    }
    Ok(Ok(out))
}

/// Removes quotes, expands the home and splits at unquoted blanks.
fn fields(word: &[u8], home: Option<&str>) -> Result<Vec<Vec<Char>>, String> {
    let mut fields = Vec::new();
    let mut current: Vec<Char> = Vec::new();
    let mut started = false;
    let mut i = 0;
    let push_home = |current: &mut Vec<Char>| -> Result<(), String> {
        let home = home.ok_or("there is no home to expand")?;
        current.extend(home.bytes().map(|b| (b, true)));
        Ok(())
    };
    if word.first() == Some(&b'~') {
        let end = word.iter().position(|&b| b == b'/').unwrap_or(word.len());
        if end > 1 {
            return Err(format!(
                "`{}` names another user's home, which is not modelled",
                String::from_utf8_lossy(&word[..end])
            ));
        }
        push_home(&mut current)?;
        started = true;
        i = 1;
    }
    while i < word.len() {
        let b = word[i];
        i += 1;
        match b {
            b' ' | b'\t' => {
                if started {
                    fields.push(std::mem::take(&mut current));
                }
                started = false;
                continue;
            }
            b'\n' | b'|' | b'&' | b';' | b'<' | b'>' | b'(' | b')' | b'{' | b'}' => {
                return Err(format!("unquoted '{}'", (b as char).escape_default()));
            }
            b'`' => return Err("command substitution is not modelled".into()),
            b'\\' => {
                // wordexp fails on a backslash with nothing after it.
                let &next = word.get(i).ok_or("a backslash ends the path")?;
                current.push((next, true));
                i += 1;
            }
            b'\'' => {
                let len = word[i..]
                    .iter()
                    .position(|&c| c == b'\'')
                    .ok_or("unterminated single quote")?;
                current.extend(word[i..i + len].iter().map(|&c| (c, true)));
                i += len + 1;
            }
            b'"' => loop {
                let Some(&c) = word.get(i) else {
                    return Err("unterminated double quote".into());
                };
                i += 1;
                match c {
                    b'"' => break,
                    b'`' => return Err("command substitution is not modelled".into()),
                    b'\\' if matches!(word.get(i), Some(b'$' | b'`' | b'"' | b'\\' | b'\n')) => {
                        current.push((word[i], true));
                        i += 1;
                    }
                    b'$' => {
                        i = variable(word, i, true, &mut current, &push_home)?;
                    }
                    c => current.push((c, true)),
                }
            },
            b'$' => {
                i = variable(word, i, false, &mut current, &push_home)?;
            }
            b => current.push((b, false)),
        }
        started = true;
    }
    if started {
        fields.push(current);
    }
    Ok(fields)
}

/// Expands the variable after a `$` at `i - 1`; the index after it.
fn variable(
    word: &[u8],
    i: usize,
    quoted: bool,
    current: &mut Vec<Char>,
    push_home: &dyn Fn(&mut Vec<Char>) -> Result<(), String>,
) -> Result<usize, String> {
    let is_name = |b: &u8| b.is_ascii_alphanumeric() || *b == b'_';
    let (name, next) = match word.get(i) {
        Some(b'(') => return Err("command substitution is not modelled".into()),
        Some(b'{') => {
            let len = word[i..]
                .iter()
                .position(|&b| b == b'}')
                .ok_or("unterminated `${`")?;
            (&word[i + 1..i + len], i + len + 1)
        }
        Some(b) if is_name(b) => {
            let len = word[i..].iter().take_while(|b| is_name(b)).count();
            (&word[i..i + len], i + len)
        }
        _ => {
            current.push((b'$', quoted));
            return Ok(i);
        }
    };
    if name != b"HOME" {
        return Err(format!(
            "the variable `{}` is not modelled",
            String::from_utf8_lossy(name)
        ));
    }
    push_home(current)?;
    Ok(next)
}

/// The paths inside the root matching an absolute pattern, in byte order.
fn glob(fs: &RootFs, pattern: &[Char]) -> Result<Vec<String>, FsError> {
    let components: Vec<&[Char]> = pattern
        .split(|&(b, _)| b == b'/')
        .filter(|c| !c.is_empty())
        .collect();
    let mut prefixes = vec![String::new()];
    for component in components {
        let meta = component
            .iter()
            .any(|&(b, quoted)| !quoted && matches!(b, b'*' | b'?' | b'['));
        let mut next = Vec::new();
        for prefix in &prefixes {
            if !meta {
                let name: Vec<u8> = component.iter().map(|&(b, _)| b).collect();
                next.push(format!("{prefix}/{}", String::from_utf8_lossy(&name)));
                continue;
            }
            let dir = if prefix.is_empty() { "/" } else { prefix };
            if fs.kind(dir)? != FileKind::Dir {
                continue;
            }
            let names = match fs.read_dir(dir) {
                Ok(names) => names,
                Err(FsError::Io { .. }) => continue,
                Err(e) => return Err(e),
            };
            for name in names {
                if matches(component, name.as_bytes()) {
                    next.push(format!("{prefix}/{name}"));
                }
            }
        }
        prefixes = next;
    }
    let mut found = Vec::new();
    for path in prefixes {
        if fs.entry_exists(&path)? {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}

/// Whether one path component matches a pattern component.
fn matches(pattern: &[Char], name: &[u8]) -> bool {
    // A leading dot is only matched by a literal dot.
    if name.first() == Some(&b'.') && pattern.first().map(|&(b, _)| b) != Some(b'.') {
        return false;
    }
    match_from(pattern, name)
}

fn match_from(pattern: &[Char], name: &[u8]) -> bool {
    let Some((&(p, quoted), rest)) = pattern.split_first() else {
        return name.is_empty();
    };
    if quoted {
        return name.first() == Some(&p) && match_from(rest, &name[1..]);
    }
    match p {
        b'*' => (0..=name.len()).any(|skip| match_from(rest, &name[skip..])),
        b'?' => !name.is_empty() && match_from(rest, &name[1..]),
        b'[' => match bracket(rest) {
            Some((set, after)) => {
                name.first().is_some_and(|&c| set.contains(c)) && match_from(after, &name[1..])
            }
            None => name.first() == Some(&b'[') && match_from(rest, &name[1..]),
        },
        _ => name.first() == Some(&p) && match_from(rest, &name[1..]),
    }
}

/// A bracket expression's set.
struct Set {
    negated: bool,
    ranges: Vec<(u8, u8)>,
}

impl Set {
    fn contains(&self, c: u8) -> bool {
        self.ranges.iter().any(|&(lo, hi)| lo <= c && c <= hi) != self.negated
    }
}

/// Parses the bracket expression after a `[`: its set and the rest of the
/// pattern; `None` when it never closes.
fn bracket(pattern: &[Char]) -> Option<(Set, &[Char])> {
    let mut i = 0;
    let negated = matches!(pattern.first(), Some(&(b'!' | b'^', false)));
    if negated {
        i += 1;
    }
    let mut ranges = Vec::new();
    let mut first = true;
    loop {
        let &(c, quoted) = pattern.get(i)?;
        if c == b']' && !quoted && !first {
            return Some((Set { negated, ranges }, &pattern[i + 1..]));
        }
        first = false;
        match (pattern.get(i + 1), pattern.get(i + 2)) {
            (Some(&(b'-', false)), Some(&(hi, hi_quoted))) if hi != b']' || hi_quoted => {
                ranges.push((c, hi));
                i += 3;
            }
            _ => {
                ranges.push((c, c));
                i += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempTree;

    fn expanded(fs: &RootFs, word: &str) -> Result<Vec<(String, bool)>, String> {
        expand(fs, word.as_bytes(), Some("/home/u"))
            .unwrap()
            .map(|paths| paths.into_iter().map(|p| (p.path, p.unmatched)).collect())
    }

    #[test]
    fn homes_quotes_and_globs() {
        let tree = TempTree::new();
        tree.file("/home/u/p/b", "")
            .file("/home/u/p/a", "")
            .file("/home/u/p/.h", "")
            .file("/home/u/p/A1", "")
            .dir("/home/u/p/d");
        let fs = RootFs::new(tree.root()).unwrap();
        let p = |s: &str| (s.to_owned(), false);
        assert_eq!(
            expanded(&fs, "~/p/*").unwrap(),
            [
                p("/home/u/p/A1"),
                p("/home/u/p/a"),
                p("/home/u/p/b"),
                p("/home/u/p/d")
            ]
        );
        assert_eq!(
            expanded(&fs, "$HOME/p/[ab]").unwrap(),
            [p("/home/u/p/a"), p("/home/u/p/b")]
        );
        assert_eq!(expanded(&fs, "${HOME}/p/?1").unwrap(), [p("/home/u/p/A1")]);
        assert_eq!(expanded(&fs, "/home/u/p/.*").unwrap(), [p("/home/u/p/.h")]);
        assert_eq!(expanded(&fs, "'/home/u/p/*'").unwrap(), [p("/home/u/p/*")]);
        assert_eq!(
            expanded(&fs, "/home/u/q/*").unwrap(),
            [("/home/u/q/*".to_owned(), true)]
        );
        assert_eq!(expanded(&fs, "/a /b").unwrap(), [p("/a"), p("/b")]);
        assert_eq!(expanded(&fs, "rel").unwrap(), [p("rel")]);
        assert_eq!(
            expanded(&fs, "/p/[!a]x").unwrap(),
            [("/p/[!a]x".to_owned(), true)]
        );
        for bad in [
            "$XDG_CONFIG_HOME/k",
            "~root/k",
            "$(id)",
            "`id`",
            "/a;b",
            "'/a",
            "/a{b}",
        ] {
            assert!(expanded(&fs, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn brackets() {
        let unquoted = |s: &str| s.bytes().map(|b| (b, false)).collect::<Vec<_>>();
        assert!(matches(&unquoted("[a-c]x"), b"bx"));
        assert!(!matches(&unquoted("[!a-c]x"), b"bx"));
        assert!(matches(&unquoted("[]]"), b"]"));
        assert!(matches(&unquoted("[x"), b"[x"));
        assert!(!matches(&unquoted("?h"), b".h"));
    }

    #[test]
    fn blanks_backslashes_double_quotes_and_dollars_as_wordexp_reads_them() {
        // Each expected answer is what glibc's wordexp(3) gives, with HOME
        // set to /home/u.
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        let p = |s: &str| (s.to_owned(), false);
        assert_eq!(expanded(&fs, "a  b").unwrap(), [p("a"), p("b")]);
        assert_eq!(expanded(&fs, " a ").unwrap(), [p("a")]);
        assert_eq!(expanded(&fs, "a\\ b").unwrap(), [p("a b")]);
        assert_eq!(expanded(&fs, "\"a\\\"b\"").unwrap(), [p("a\"b")]);
        assert_eq!(expanded(&fs, "\"\\$HOME\"").unwrap(), [p("$HOME")]);
        assert_eq!(expanded(&fs, "\"$HOME/x\"").unwrap(), [p("/home/u/x")]);
        assert_eq!(expanded(&fs, "\"\\q\"").unwrap(), [p("\\q")]);
        assert_eq!(expanded(&fs, "a$").unwrap(), [p("a$")]);
        assert_eq!(expanded(&fs, "$/x").unwrap(), [p("$/x")]);
        assert_eq!(
            expanded(&fs, "\"abc").unwrap_err(),
            "unterminated double quote"
        );
        assert_eq!(
            expanded(&fs, "\"a`id`\"").unwrap_err(),
            "command substitution is not modelled"
        );
    }

    #[test]
    fn globs_with_quoted_parts_later_names_and_unreadable_folders() {
        let tree = TempTree::new();
        tree.file("/d/xa/f", "")
            .dir("/d/xb")
            .dir("/d/ya")
            .dir("/locked/x");
        let fs = RootFs::new(tree.root()).unwrap();
        let p = |s: &str| (s.to_owned(), false);
        // A quoted part matches only itself.
        assert_eq!(expanded(&fs, "/d/'x'*").unwrap(), [p("/d/xa"), p("/d/xb")]);
        // A name after a pattern keeps only the matches that hold it.
        assert_eq!(expanded(&fs, "/d/*/f").unwrap(), [p("/d/xa/f")]);
        assert_eq!(
            expanded(&fs, "/d/x*/missing").unwrap(),
            [("/d/x*/missing".to_owned(), true)]
        );
        // A folder that cannot be read matches nothing.
        std::fs::set_permissions(
            tree.path("/locked"),
            std::os::unix::fs::PermissionsExt::from_mode(0o000),
        )
        .unwrap();
        let locked = expanded(&fs, "/locked/*");
        std::fs::set_permissions(
            tree.path("/locked"),
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        assert_eq!(locked.unwrap(), [("/locked/*".to_owned(), true)]);
    }
}
