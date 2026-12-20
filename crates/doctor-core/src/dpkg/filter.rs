//! dpkg's path filters: the `path-exclude` and `path-include` options that
//! keep files of packages off the disk, as minimized systems and container
//! images set them (`path-exclude=/usr/share/doc/*` and so on).
//!
//! This follows dpkg's own code (`src/main/filters.c`,
//! `lib/dpkg/options.c` and `lib/dpkg/string.c`) and its manual page:
//!
//! - The options are read from the files of `/etc/dpkg/dpkg.cfg.d` whose
//!   names hold only ASCII letters, digits, `_` and `-` (so no dot), in name
//!   order, then from `/etc/dpkg/dpkg.cfg`. dpkg also reads
//!   `$HOME/.dpkg.cfg` of whoever runs it; the doctor cannot know that home,
//!   so it does not. dpkg sorts the directory with `alphasort`, which follows
//!   the locale's collation; the doctor uses byte order, which is the C
//!   locale's.
//! - A line is an option name made of ASCII letters, digits and `-`, then
//!   one separator character, an optional `=`, blanks and the value; one
//!   pair of matching surrounding quotes is removed from the value. Trailing
//!   white space is ignored, and so is a line that starts with `#` or is
//!   empty. Lines dpkg would refuse (an unbalanced quote, a missing value)
//!   are skipped here; dpkg refuses to run at all with them.
//! - Every rule is tried in order and the last one that matches decides: a
//!   matching `path-exclude` excludes the path, a matching `path-include`
//!   brings it back.
//! - A pattern is matched against the absolute path with `fnmatch(3)` and
//!   no flags: `*` and `?` match `/` and a leading `.` too, `[...]` is a
//!   bracket expression (with `!` or `^` for its complement, ranges and
//!   `[:class:]` names), and `\` quotes the next character.
//!
//! dpkg also brings back an excluded directory, or a link to one, when a
//! `path-include` pattern's fixed prefix names it, so that included files
//! below it can be unpacked. That rule is not modelled: the doctor asks
//! about files.

use crate::rootfs::{FsError, RootFs};

/// The directory of dpkg's configuration fragments.
pub const CONFIG_DIR: &str = "/etc/dpkg/dpkg.cfg.d";
/// dpkg's main configuration file, read after the fragments.
pub const CONFIG_FILE: &str = "/etc/dpkg/dpkg.cfg";

/// One `path-exclude` or `path-include` rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    /// The glob pattern.
    pub pattern: String,
    /// `true` for `path-include`, `false` for `path-exclude`.
    pub include: bool,
    /// The file the rule comes from, as a path inside the root.
    pub path: String,
    /// Its line, counted from 1.
    pub line: usize,
}

/// dpkg's path filters, in the order dpkg applies them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PathFilters {
    rules: Vec<Rule>,
}

impl PathFilters {
    /// The rules, in order.
    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    /// Adds the rules of one configuration file's text.
    pub fn add_config(&mut self, path: &str, text: &str) {
        for (index, line) in text.lines().enumerate() {
            if let Some((include, pattern)) = filter_option(line) {
                self.rules.push(Rule {
                    pattern,
                    include,
                    path: path.to_owned(),
                    line: index + 1,
                });
            }
        }
    }

    /// The rule that decides about `path` (an absolute path as the package
    /// ships it): the last one whose pattern matches, if any.
    pub fn deciding_rule(&self, path: &str) -> Option<&Rule> {
        self.rules.iter().rev().find(|r| fnmatch(&r.pattern, path))
    }

    /// Whether dpkg leaves `path` off the disk when it unpacks a package.
    pub fn excludes(&self, path: &str) -> bool {
        self.deciding_rule(path).is_some_and(|r| !r.include)
    }
}

/// Reads dpkg's path filters from the configuration under the root. No
/// configuration means no filters.
pub fn read_path_filters(fs: &RootFs) -> Result<PathFilters, FsError> {
    let mut filters = PathFilters::default();
    let mut files: Vec<String> = fs
        .read_dir(CONFIG_DIR)?
        .into_iter()
        .filter(|name| is_config_name(name))
        .map(|name| format!("{CONFIG_DIR}/{name}"))
        .collect();
    files.push(CONFIG_FILE.to_owned());
    for path in files {
        if let Some(text) = fs.read_to_string(&path)? {
            filters.add_config(&path, &text);
        }
    }
    Ok(filters)
}

/// Whether dpkg reads a file of its configuration directory: a name of
/// ASCII letters, digits, `_` and `-` only.
fn is_config_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// A configuration line's filter rule: `(include, pattern)`, or `None` for
/// any other line.
fn filter_option(line: &str) -> Option<(bool, String)> {
    let line = line.trim_end_matches(|c: char| c.is_ascii_whitespace());
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let name_len = line
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'-')
        .count();
    let (name, rest) = line.split_at(name_len);
    let include = match name {
        "path-exclude" => false,
        "path-include" => true,
        _ => return None,
    };
    // One separator character goes, then an optional `=`, then blanks.
    let mut chars = rest.chars();
    chars.next()?;
    let value = chars.as_str();
    let value = value.strip_prefix('=').unwrap_or(value);
    let value = value.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let value = strip_quotes(value)?;
    if value.is_empty() {
        return None;
    }
    Some((include, value.to_owned()))
}

/// Removes one pair of surrounding quotes, as dpkg's `str_strip_quotes`
/// does; `None` when the value starts with a quote it does not end with.
fn strip_quotes(value: &str) -> Option<&str> {
    match value.chars().next() {
        Some(quote @ ('"' | '\'')) => {
            if value.len() < 2 || !value.ends_with(quote) {
                return None;
            }
            Some(&value[1..value.len() - 1])
        }
        _ => Some(value),
    }
}

/// `fnmatch(pattern, name, 0)`: shell wildcards, where `*` and `?` match
/// any character including `/` and a leading `.`.
pub fn fnmatch(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    let (mut pi, mut ni) = (0, 0);
    // The last `*` seen and the name position it is tried at.
    let mut star: Option<(usize, usize)> = None;
    while ni < n.len() {
        let step = match p.get(pi) {
            Some('*') => {
                star = Some((pi, ni));
                pi += 1;
                continue;
            }
            Some('?') => Some(pi + 1),
            Some('[') => match bracket(&p, pi, n[ni]) {
                Some((true, next)) => Some(next),
                Some((false, _)) => None,
                // No closing `]`: the `[` is an ordinary character.
                None => (n[ni] == '[').then_some(pi + 1),
            },
            Some('\\') if pi + 1 < p.len() => (p[pi + 1] == n[ni]).then_some(pi + 2),
            Some(&c) => (c == n[ni]).then_some(pi + 1),
            None => None,
        };
        match step {
            Some(next) => {
                pi = next;
                ni += 1;
            }
            None => match star {
                Some((sp, sn)) => {
                    pi = sp + 1;
                    ni = sn + 1;
                    star = Some((sp, sn + 1));
                }
                None => return false,
            },
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

/// Whether [`fnmatch`] reads `pattern` as more than its literal text: it
/// holds a `*` or `?` that no backslash quotes, or a `[` that no backslash
/// quotes and that a `]` closes (an unclosed `[` is an ordinary
/// character).
pub fn has_wildcard(pattern: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let mut i = 0;
    while i < p.len() {
        match p[i] {
            '\\' => i += 2,
            '*' | '?' => return true,
            '[' if bracket(&p, i, '\0').is_some() => return true,
            _ => i += 1,
        }
    }
    false
}

/// Matches `c` against the bracket expression that starts at `p[start]`
/// (a `[`): `Some((matched, index after the closing ]))`, or `None` when
/// the expression is not closed.
fn bracket(p: &[char], start: usize, c: char) -> Option<(bool, usize)> {
    let mut i = start + 1;
    let negate = matches!(p.get(i), Some('!' | '^'));
    if negate {
        i += 1;
    }
    let mut matched = false;
    let mut first = true;
    loop {
        let ch = *p.get(i)?;
        if ch == ']' && !first {
            return Some((matched != negate, i + 1));
        }
        first = false;
        if ch == '[' && p.get(i + 1) == Some(&':') {
            let rest = &p[i + 2..];
            if let Some(end) = rest.windows(2).position(|w| w == [':', ']']) {
                let class: String = rest[..end].iter().collect();
                match in_class(&class, c) {
                    Some(member) => matched |= member,
                    // glibc fails the match at an unknown class name, unless
                    // a member before it matched already.
                    None if !matched => return Some((false, i)),
                    None => {}
                }
                i += 2 + end + 2;
                continue;
            }
        }
        let (low, after) = literal(p, i)?;
        i = after;
        if p.get(i) == Some(&'-') && p.get(i + 1).is_some_and(|&x| x != ']') {
            let (high, after) = literal(p, i + 1)?;
            i = after;
            matched |= low <= c && c <= high;
        } else {
            matched |= low == c;
        }
    }
}

/// The character at `p[i]` inside a bracket expression, `\` quoting the
/// next one, and the index after it.
fn literal(p: &[char], i: usize) -> Option<(char, usize)> {
    match p.get(i)? {
        '\\' => p.get(i + 1).map(|&c| (c, i + 2)),
        &c => Some((c, i + 1)),
    }
}

/// Whether `c` is in a `[:name:]` character class; `None` for a name that
/// is no class.
fn in_class(name: &str, c: char) -> Option<bool> {
    Some(match name {
        "alnum" => c.is_alphanumeric(),
        "alpha" => c.is_alphabetic(),
        "blank" => c == ' ' || c == '\t',
        "cntrl" => c.is_control(),
        "digit" => c.is_ascii_digit(),
        "graph" => !c.is_whitespace() && !c.is_control(),
        "lower" => c.is_lowercase(),
        "print" => !c.is_control(),
        "punct" => c.is_ascii_punctuation(),
        "space" => c.is_whitespace(),
        "upper" => c.is_uppercase(),
        "xdigit" => c.is_ascii_hexdigit(),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempTree;

    #[test]
    fn wildcards_match_slashes_and_dots() {
        assert!(fnmatch(
            "/usr/share/doc/*",
            "/usr/share/doc/ilia/README.md.gz"
        ));
        assert!(fnmatch("/usr/*/READ*", "/usr/share/doc/package/README"));
        assert!(fnmatch("/usr/share/doc/*", "/usr/share/doc/.hidden"));
        assert!(fnmatch("/a?b", "/a/b"));
        assert!(fnmatch(
            "/usr/share/locale/*/LC_MESSAGES/*.mo",
            "/usr/share/locale/pt_BR/LC_MESSAGES/regolith-control-center.mo"
        ));
        assert!(!fnmatch(
            "/usr/share/locale/*/LC_MESSAGES/*.mo",
            "/usr/share/locale/pt_BR/LC_TIME/x.po"
        ));
        assert!(!fnmatch("/usr/share/doc/*", "/usr/share/doc"));
        assert!(fnmatch("*", ""));
        assert!(!fnmatch("?", ""));
        assert!(fnmatch("/x/**/y*z", "/x/a/b/yyzz"));
    }

    #[test]
    fn wildcards_are_told_from_literal_text() {
        for pattern in [
            "Dell*",
            "a?b",
            "x [AB]",
            "[]]",
            "[!a]",
            "[[:alpha:]]",
            "[[:nope:]]",
        ] {
            assert!(has_wildcard(pattern), "{pattern}");
        }
        for pattern in [
            "Dell", "Dell [", "a\\*b", "a\\?", "\\[AB]", "[", "a]", "x\\", "[\\",
        ] {
            assert!(!has_wildcard(pattern), "{pattern}");
        }
    }

    #[test]
    fn brackets_and_escapes() {
        assert!(fnmatch("/man[0-9]/*", "/man8/x"));
        assert!(!fnmatch("/man[!0-9]/*", "/man8/x"));
        assert!(fnmatch("/man[^0-9]/*", "/manx/x"));
        assert!(fnmatch("/[]]", "/]"));
        assert!(fnmatch("/[!]]", "/a"));
        assert!(fnmatch("/a[-z]", "/a-"));
        assert!(fnmatch("/a[z-]", "/a-"));
        assert!(fnmatch("/[[:digit:]x]", "/7"));
        assert!(!fnmatch("/[[:digit:]x]", "/y"));
        assert!(fnmatch("/[a/b]", "/b"));
        // Not closed: an ordinary `[`.
        assert!(fnmatch("/a[b", "/a[b"));
        assert!(fnmatch("/a\\*", "/a*"));
        assert!(!fnmatch("/a\\*", "/ab"));
        assert!(fnmatch("/a[\\]]", "/a]"));
        assert!(fnmatch("/é?", "/éü"));
    }

    #[test]
    fn an_unknown_class_fails_the_bracket_as_glibc_does() {
        // glibc stops at an unknown class name and fails the match, unless a
        // member before it already matched; negation does not turn that
        // failure into a match.
        assert!(!fnmatch("/[[:nope:]x]", "/x"));
        assert!(fnmatch("/[x[:nope:]]", "/x"));
        assert!(!fnmatch("/[x[:nope:]]", "/y"));
        assert!(!fnmatch("/[![:nope:]x]", "/y"));
        assert!(!fnmatch("/[![:nope:]x]", "/x"));
        assert!(!fnmatch("/*[[:nope:]]", "/a/b"));
    }

    #[test]
    fn character_classes_match_as_glibc_fnmatch_does() {
        // Each case as glibc's fnmatch(3) answers it.
        for (pattern, name, glibc) in [
            ("/[[:alnum:]]", "/a", true),
            ("/[[:alpha:]]", "/7", false),
            ("/[[:blank:]]", "/\t", true),
            ("/[[:cntrl:]]", "/\u{1}", true),
            ("/[[:graph:]]", "/ ", false),
            ("/[[:graph:]]", "/x", true),
            ("/[[:lower:]]", "/A", false),
            ("/[[:print:]]", "/ ", true),
            ("/[[:punct:]]", "/!", true),
            ("/[[:space:]]", "/ ", true),
            ("/[[:upper:]]", "/A", true),
            ("/[[:xdigit:]]", "/f", true),
            ("/[[:xdigit:]]", "/g", false),
            ("/[[:nope:]]", "/n", false),
            // `[:` without `:]` is no class: `[`, `:` and `a` are in the set.
            ("/[[:a]", "/:", true),
            ("/[[:a]", "/a", true),
            ("/[[:a]", "/[", true),
        ] {
            assert_eq!(fnmatch(pattern, name), glibc, "{pattern} {name:?}");
        }
    }

    #[test]
    fn the_last_matching_rule_decides() {
        let mut filters = PathFilters::default();
        filters.add_config(
            "/etc/dpkg/dpkg.cfg.d/excludes",
            "path-exclude=/usr/share/doc/*\npath-include=/usr/share/doc/*/copyright\n",
        );
        assert!(filters.excludes("/usr/share/doc/ilia/README.md"));
        assert!(!filters.excludes("/usr/share/doc/ilia/copyright"));
        assert!(!filters.excludes("/usr/bin/ilia"));
        filters.add_config("/etc/dpkg/dpkg.cfg", "path-exclude /usr/share/doc/ilia/*\n");
        assert!(filters.excludes("/usr/share/doc/ilia/copyright"));
        assert!(!filters.excludes("/usr/share/doc/sway/copyright"));
        let rule = filters
            .deciding_rule("/usr/share/doc/sway/copyright")
            .unwrap();
        assert_eq!((rule.include, rule.line), (true, 2));
    }

    #[test]
    fn configuration_lines_are_read_as_dpkg_reads_them() {
        let mut filters = PathFilters::default();
        filters.add_config(
            "/etc/dpkg/dpkg.cfg",
            "# path-exclude=/commented\n\
             \n\
             path-exclude=/a/*   \n\
             path-exclude /b/*\n\
             path-exclude = /c/*\n\
             path-include=\"/d/*\"\n\
             path-exclude='/e/*'\n\
             path-exclude=\"/unbalanced\n\
             path-exclude=\n\
             \x20path-exclude=/indented\n\
             --path-exclude=/dashes\n\
             path-excludes=/other-option\n\
             force-unsafe-io\n\
             path-exclude:/f/*\n",
        );
        let rules: Vec<(&str, bool, usize)> = filters
            .rules()
            .iter()
            .map(|r| (r.pattern.as_str(), r.include, r.line))
            .collect();
        assert_eq!(
            rules,
            [
                ("/a/*", false, 3),
                ("/b/*", false, 4),
                ("/c/*", false, 5),
                ("/d/*", true, 6),
                ("/e/*", false, 7),
                ("/f/*", false, 14),
            ]
        );
    }

    #[test]
    fn fragments_come_first_in_name_order_and_odd_names_are_skipped() {
        let tree = TempTree::new();
        tree.file(
            "/etc/dpkg/dpkg.cfg.d/b-docs",
            "path-exclude=/usr/share/doc/*\n",
        )
        .file(
            "/etc/dpkg/dpkg.cfg.d/a-docs",
            "path-include=/usr/share/doc/*\n",
        )
        .file(
            "/etc/dpkg/dpkg.cfg.d/excludes.dpkg-old",
            "path-exclude=/usr/share/man/*\n",
        )
        .file("/etc/dpkg/dpkg.cfg.d/.hidden", "path-exclude=/usr/bin/*\n")
        .file(
            "/etc/dpkg/dpkg.cfg",
            "path-include=/usr/share/doc/*/copyright\n",
        );
        let filters = read_path_filters(&RootFs::new(tree.root()).unwrap()).unwrap();
        let order: Vec<&str> = filters.rules().iter().map(|r| r.path.as_str()).collect();
        assert_eq!(
            order,
            [
                "/etc/dpkg/dpkg.cfg.d/a-docs",
                "/etc/dpkg/dpkg.cfg.d/b-docs",
                "/etc/dpkg/dpkg.cfg"
            ]
        );
        assert!(filters.excludes("/usr/share/doc/ilia/README"));
        assert!(!filters.excludes("/usr/share/doc/ilia/copyright"));
        assert!(!filters.excludes("/usr/share/man/man1/ilia.1.gz"));
        assert!(!filters.excludes("/usr/bin/ilia"));
    }

    #[test]
    fn no_configuration_means_no_filters() {
        let tree = TempTree::new();
        let filters = read_path_filters(&RootFs::new(tree.root()).unwrap()).unwrap();
        assert!(filters.rules().is_empty());
        assert!(!filters.excludes("/usr/share/doc/x"));
    }
}
