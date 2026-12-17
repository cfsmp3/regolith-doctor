//! CFG-010: user bindings the keybinding help cannot show.
//!
//! ilia's keybinding page (0.20.1, the one Regolith 3.5 ships; remontoire
//! 1.4.4 reads rows the same way) lists the rows of `##` comments it finds
//! in the configuration, `## group // action // keys ##`, each with the
//! bindings that follow it. The check reads the user's files the session
//! loads as ilia reads them:
//!
//! - A row is a line that, stripped of blanks at both ends, is longer than
//!   13 bytes, starts with `##`, holds another `##` from index 3 on and
//!   holds `//`. Any other line starting with `#` is a plain comment
//!   (banners of `#` included).
//! - The text between the opening `##` and the next `##` split on `//`
//!   gives the row's fields. ilia throws at a row without exactly three,
//!   and the whole page stays empty (remontoire aborts): a warning per row.
//! - Each file is read alone; under sway an `include` line also starts
//!   afresh, since ilia reads sway's included files itself. A `{` line
//!   opens a block and a `}` line closes it; a row waits, in its block, for
//!   the next `bindsym` or `bindcode` line of that block, through blank
//!   lines, comments, `set` lines and other statements, and a later row
//!   takes its place. That binding starts the row's group, which the
//!   following bindings join while only comments and `set` lines come
//!   between; a blank line or another statement ends it, and closing the
//!   block drops a waiting row. A binding no row takes is not listed: an
//!   info per file names each one. Bindings in a `bar` block are the bar's
//!   pointer bindings and are left out.
//!
//! Every note suggests a row ilia reads.

use doctor_core::fix::Proposal;
use doctor_core::wm::Wm;
use doctor_core::{Context, Evidence, Finding, FixClass, Severity};

use super::{Facts, HelpRows, is_home, session_name};

/// The longest stripped line that is never a row (`"##x//y//z//##"` in
/// ilia's source).
const NEVER_A_ROW: usize = 13;

/// A row's opening and closing mark.
const MARK: &[u8] = b"##";

/// What separates a row's fields.
const SEPARATOR: &[u8] = b"//";

/// A line stripped of blanks (spaces, tabs, line breaks) at both ends, as
/// ilia strips it.
fn strip(line: &[u8]) -> &[u8] {
    let blank = |b: &u8| b.is_ascii_whitespace() || *b == 0x0b;
    let start = line.iter().position(|b| !blank(b)).unwrap_or(line.len());
    let end = line
        .iter()
        .rposition(|b| !blank(b))
        .map_or(start, |e| e + 1);
    &line[start..end]
}

/// Where `needle` first occurs in `hay` at or after `from`.
fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    hay.get(from..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|at| at + from)
}

/// Whether a stripped line is a row of the keybinding page.
pub(super) fn is_row(stripped: &[u8]) -> bool {
    stripped.len() > NEVER_A_ROW
        && stripped.starts_with(MARK)
        && find(stripped, MARK, 3).is_some()
        && find(stripped, SEPARATOR, 0).is_some()
}

/// The fields of a row: what lies between the opening `##` and the next
/// `##` (from index 3 on), split on `//`, each stripped.
pub(super) fn fields(row: &[u8]) -> Vec<String> {
    let end = find(row, MARK, 3).unwrap_or(row.len());
    let inner = &row[MARK.len()..end];
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(next) = find(inner, SEPARATOR, at) {
        out.push(String::from_utf8_lossy(strip(&inner[at..next])).into_owned());
        at = next + SEPARATOR.len();
    }
    out.push(String::from_utf8_lossy(strip(&inner[at..])).into_owned());
    out
}

/// Why a stripped line starting with `##`, or holding `##` further on, is
/// not a row; `None` for a row or a line without `##`.
fn not_a_row(stripped: &[u8]) -> Option<&'static str> {
    if is_row(stripped) || find(stripped, MARK, 0).is_none() {
        return None;
    }
    Some(if !stripped.starts_with(MARK) {
        "its `##` does not start the line"
    } else if stripped.len() <= NEVER_A_ROW {
        "it is 13 bytes or shorter"
    } else if find(stripped, MARK, 3).is_none() {
        "it has no closing `##`"
    } else {
        "it has no `//` between its fields"
    })
}

/// A field of a suggested row: no `#`, no `//`, no `/` or blank at either
/// end, at most 60 characters, `fallback` when nothing is left.
fn field(text: &str, fallback: &str) -> String {
    let mut s: String = text
        .chars()
        .filter(|c| *c != '#' && !c.is_control())
        .collect();
    while s.contains("//") {
        s = s.replace("//", "/");
    }
    let words: Vec<&str> = s.split_whitespace().collect();
    let joined = words.join(" ");
    let trim = |t: &str| {
        t.trim_matches(|c: char| c == '/' || c.is_whitespace())
            .to_owned()
    };
    let mut out = trim(&joined);
    if out.chars().count() > 60 {
        out = trim(&out.chars().take(60).collect::<String>());
    }
    if out.is_empty() {
        fallback.to_owned()
    } else {
        out
    }
}

/// A row ilia reads, from three fields.
pub(super) fn suggest(group: &str, action: &str, keys: &str) -> String {
    let row = format!(
        "## {} // {} // {} ##",
        field(group, "Custom"),
        field(action, "Action"),
        field(keys, "keys")
    );
    debug_assert!(is_row(row.as_bytes()) && fields(row.as_bytes()).len() == 3);
    row
}

/// A row read in a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Row {
    /// Its one-based line.
    pub line: u32,
    /// Its fields.
    pub fields: Vec<String>,
    /// The keys of the binding that starts its group, when one does.
    pub keys: Option<String>,
}

/// A binding no row takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Unlisted {
    /// Its one-based line.
    pub line: u32,
    /// Its keys, as written.
    pub keys: String,
    /// Its command, as written.
    pub command: String,
    /// Why the `##` line right above it is not a row, when there is one.
    pub above: Option<&'static str>,
}

/// The rows and unlisted bindings of a file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Page {
    pub rows: Vec<Row>,
    pub unlisted: Vec<Unlisted>,
}

/// One open block.
#[derive(Debug, Clone, Copy, Default)]
struct Level {
    /// The row waiting for a binding, as an index into the rows.
    waiting: Option<usize>,
    /// Whether the block is a bar or sits in one.
    bar: bool,
}

/// A `bindsym` or `bindcode` line: its keys and command, past the options.
/// `None` for any other line, and for a binding line naming no key.
fn binding(stripped: &[u8]) -> Option<(String, String)> {
    let starts = ["bindsym ", "bindsym\t", "bindcode ", "bindcode\t"]
        .iter()
        .any(|p| stripped.starts_with(p.as_bytes()));
    if !starts {
        return None;
    }
    let text = String::from_utf8_lossy(stripped);
    let mut words = text.split_ascii_whitespace().skip(1).peekable();
    while words.peek().is_some_and(|w| w.starts_with("--")) {
        words.next();
    }
    let keys = words.next()?.to_owned();
    Some((keys, words.collect::<Vec<_>>().join(" ")))
}

/// Whether a line is a `set` or `set_from_resource` line.
fn is_set(stripped: &[u8]) -> bool {
    let word = stripped
        .split(|b| *b == b' ' || *b == b'\t')
        .next()
        .unwrap_or_default();
    word == b"set" || word == b"set_from_resource"
}

/// Whether a line is a sway `include` line, which ilia follows itself.
fn is_include(stripped: &[u8]) -> bool {
    stripped.starts_with(b"include ") || stripped.starts_with(b"include\t")
}

/// Whether the text opening a block names a bar.
fn opens_bar(opener: &[u8]) -> bool {
    opener
        .split(|b| b.is_ascii_whitespace())
        .next()
        .is_some_and(|w| w == b"bar")
}

/// Reads a file's rows and bindings as ilia does for `wm`.
pub(super) fn read(bytes: &[u8], wm: Wm) -> Page {
    let mut page = Page::default();
    let mut levels = vec![Level::default()];
    // The row whose group the next binding joins.
    let mut group: Option<usize> = None;
    let mut last_statement: Vec<u8> = Vec::new();
    let mut previous: &[u8] = b"";
    for (index, raw) in bytes.split(|b| *b == b'\n').enumerate() {
        let number = u32::try_from(index + 1).unwrap_or(u32::MAX);
        let line = strip(raw);
        let above = previous;
        previous = line;
        if wm == Wm::Sway && is_include(line) {
            levels = vec![Level::default()];
            group = None;
            last_statement = line.to_vec();
            continue;
        }
        let level = levels.len() - 1;
        if is_row(line) {
            page.rows.push(Row {
                line: number,
                fields: fields(line),
                keys: None,
            });
            levels[level].waiting = Some(page.rows.len() - 1);
            group = None;
        } else if line.is_empty() {
            group = None;
        } else if line.starts_with(b"#") || is_set(line) {
            continue;
        } else if let Some((keys, command)) = binding(line) {
            last_statement = line.to_vec();
            if group.is_none() {
                if let Some(row) = levels[level].waiting.take() {
                    page.rows[row].keys = Some(keys.clone());
                    group = Some(row);
                }
            }
            if group.is_none() && !levels[level].bar {
                page.unlisted.push(Unlisted {
                    line: number,
                    keys,
                    command,
                    above: not_a_row(above),
                });
            }
        } else {
            group = None;
            if line.ends_with(b"{") {
                let opener = strip(&line[..line.len() - 1]);
                let opener = if opener.is_empty() {
                    &last_statement[..]
                } else {
                    opener
                };
                let bar = levels[level].bar || opens_bar(opener);
                levels.push(Level { waiting: None, bar });
            } else if line == b"}" && level > 0 {
                levels.pop();
            }
            last_statement = line.to_vec();
        }
    }
    page
}

/// The suggested row of a row that does not have three fields: its first
/// field, the middle ones joined, and the keys (its last field when it has
/// more than three, else the keys of its binding).
fn mended(row: &Row) -> String {
    let f = &row.fields;
    let keys = row.keys.clone().unwrap_or_default();
    match f.len() {
        0 | 1 => suggest("Custom", f.first().map_or("", String::as_str), &keys),
        2 => suggest(&f[0], &f[1], &keys),
        n => suggest(&f[0], &f[1..n - 1].join(" / "), &f[n - 1]),
    }
}

pub(super) fn help_rows(_cx: &Context, facts: &Facts) -> Vec<Proposal> {
    let mut findings = Vec::new();
    for config in &facts.configs {
        let wm = Wm::of(config.session);
        let session = session_name(config.session);
        for file in config.files.iter().filter(|f| is_home(config, f)) {
            let page = read(&file.bytes, wm);
            let path = &file.path;
            for row in page.rows.iter().filter(|r| r.fields.len() != 3) {
                let suggestion = mended(row);
                findings.push(
                    Finding::new(
                        HelpRows::ID,
                        Severity::Warning,
                        format!(
                            "{path}:{}: this keybinding help row splits into {} fields instead of three, so ilia's keybinding page for the {session} session comes up empty (remontoire aborts)",
                            row.line,
                            row.fields.len()
                        ),
                    )
                    .with_sessions(&[config.session])
                    .with_evidence(
                        Evidence::file(path.clone())
                            .at_line(row.line)
                            .with_note(format!(
                                "ilia reads `## group // action // keys ##` and fails to load the whole page when the part between the first `##` and the next `##` does not split on `//` into exactly three fields; a row it reads: `{suggestion}`"
                            )),
                    )
                    .with_fix(
                        FixClass::ReportOnly,
                        format!(
                            "Give the row exactly three fields separated by `//`, for example `{suggestion}`, and keep `//` out of the fields; the doctor changes nothing."
                        ),
                    ),
                );
            }
            if page.unlisted.is_empty() {
                continue;
            }
            let count = page.unlisted.len();
            let mut finding = Finding::new(
                HelpRows::ID,
                Severity::Info,
                format!(
                    "{path}: {count} {} no `## group // action // keys ##` row above, so ilia's keybinding page for the {session} session does not list {}",
                    if count == 1 { "binding has" } else { "bindings have" },
                    if count == 1 { "it" } else { "them" }
                ),
            )
            .with_sessions(&[config.session]);
            for binding in &page.unlisted {
                let suggestion = suggest("Custom", &binding.command, &binding.keys);
                let remark = binding
                    .above
                    .map(|why| format!("; the `##` line above is not a row: {why}"))
                    .unwrap_or_default();
                finding = finding.with_evidence(
                    Evidence::file(path.clone())
                        .at_line(binding.line)
                        .with_note(format!(
                            "{} is not listed; a row such as `{suggestion}` right above it lists it{remark}",
                            binding.keys
                        )),
                );
            }
            findings.push(finding.with_fix(
                FixClass::ReportOnly,
                "Put a `## group // action // keys ##` row above each binding (each note suggests one); the doctor changes nothing.",
            ));
        }
    }
    findings.into_iter().map(Proposal::manual).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(page: &Page) -> Vec<(u32, usize, Option<&str>)> {
        page.rows
            .iter()
            .map(|r| (r.line, r.fields.len(), r.keys.as_deref()))
            .collect()
    }

    fn unlisted(page: &Page) -> Vec<u32> {
        page.unlisted.iter().map(|u| u.line).collect()
    }

    #[test]
    fn a_row_needs_length_marks_and_a_separator() {
        assert!(is_row(b"## Launch // Terminal // <> Enter ##"));
        // Exactly 13 bytes is never a row; 14 can be.
        assert!(!is_row(b"##a//b//c//##"));
        assert!(is_row(b"##a//b//c// ##"));
        assert!(!is_row(b"## Launch // Terminal // <> Enter"));
        assert!(!is_row(b"## Launch, Terminal, Enter ##"));
        assert!(!is_row(b"# ## Launch // Terminal // Enter ##"));
        assert!(!is_row(b"###############################################"));
        // The closing mark counts from index 3: `###` alone does not close.
        assert!(!is_row(b"### a // b // c"));
        assert!(is_row(b"### a // b // c ##"));
    }

    #[test]
    fn fields_are_cut_at_the_next_mark_and_stripped() {
        assert_eq!(
            fields(b"## Launch // Terminal // <> Enter ## more // text"),
            ["Launch", "Terminal", "<> Enter"]
        );
        assert_eq!(fields(b"## a //  // c ##"), ["a", "", "c"]);
        assert_eq!(fields(b"## Launch // Terminal ##").len(), 2);
        assert_eq!(fields(b"## a // b // c // d ##").len(), 4);
        assert_eq!(fields(b"## Web // open https://x.org // w ##").len(), 4);
        assert_eq!(fields(b"## a // b // c // ##").len(), 4);
    }

    #[test]
    fn rows_wait_in_their_block_and_groups_end_at_statements() {
        let text = b"## A // one // k ##\n\
            \n\
            # a comment\n\
            set $x y\n\
            exec foo\n\
            bindsym Mod4+a exec a\n\
            # comment\n\
            set_from_resource $z z.key 1\n\
            bindsym Mod4+b exec b\n\
            \n\
            bindsym Mod4+c exec c\n\
            ## B // two // k ##\n\
            ## C // three // k ##\n\
            bindsym --release --to-code Mod4+d exec d\n\
            exec bar\n\
            bindsym Mod4+e exec e\n";
        let page = read(text, Wm::I3);
        assert_eq!(
            rows(&page),
            [
                (1, 3, Some("Mod4+a")),
                (12, 3, None),
                (13, 3, Some("Mod4+d"))
            ]
        );
        assert_eq!(unlisted(&page), [11, 16]);
    }

    #[test]
    fn blocks_scope_rows_and_bars_are_left_out() {
        let text = b"## Resize // enter // r ##\n\
            mode \"resize\" {\n\
            \x20   ## Resize // grow // Right ##\n\
            \x20   bindsym Right resize grow\n\
            \x20   bindsym Left resize shrink\n\
            \x20   ## Resize // dropped // x ##\n\
            }\n\
            bindsym Mod4+r mode \"resize\"\n\
            bar {\n\
            \x20 bindsym button4 nop\n\
            \x20 colors {\n\
            \x20   bindsym button5 nop\n\
            \x20 }\n\
            }\n\
            bindcode 172 exec play\n";
        let page = read(text, Wm::Sway);
        assert_eq!(
            rows(&page),
            [(1, 3, Some("Mod4+r")), (3, 3, Some("Right")), (6, 3, None)]
        );
        assert_eq!(unlisted(&page), [15]);
    }

    #[test]
    fn a_brace_on_its_own_line_opens_the_block_of_the_line_before() {
        let text = b"bar\n{\nbindsym button4 nop\n}\nbindsym Mod4+x exec x\n";
        assert_eq!(unlisted(&read(text, Wm::I3)), [5]);
    }

    #[test]
    fn sway_starts_afresh_at_an_include_and_i3_does_not() {
        let text = b"## A // one // k ##\ninclude /etc/other\nbindsym Mod4+a exec a\n";
        assert_eq!(unlisted(&read(text, Wm::Sway)), [3]);
        assert!(unlisted(&read(text, Wm::I3)).is_empty());
    }

    #[test]
    fn the_line_above_an_unlisted_binding_says_why_it_is_no_row() {
        let text = b"## A//b//c ##\nbindsym x exec x\n## Launch // Terminal\nbindsym y exec y\n";
        let page = read(text, Wm::I3);
        assert_eq!(page.unlisted[0].above, Some("it is 13 bytes or shorter"));
        assert_eq!(page.unlisted[1].above, Some("it has no closing `##`"));
    }

    #[test]
    fn only_the_user_files_a_session_loads_are_judged() {
        use doctor_core::testutil::TempTree;
        use doctor_core::{Check, RootFs, Session};

        let t = TempTree::new();
        let status: String = ["regolith-session-flashback", "regolith-session-sway"]
            .iter()
            .map(|p| {
                format!(
                    "Package: {p}\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n"
                )
            })
            .collect();
        t.file("/var/lib/dpkg/status", status);
        for wm in ["i3", "sway"] {
            t.file(
                &format!("/etc/regolith/{wm}/config"),
                format!(
                    "include /usr/share/regolith/common/config.d/*\ninclude ~/.config/regolith3/common-wm/config.d/*\ninclude ~/.config/regolith3/{wm}/config.d/*\n"
                ),
            );
        }
        let common = "/home/user/.config/regolith3/common-wm/config.d/90_keys";
        t.file(
            "/usr/share/regolith/common/config.d/50_shipped",
            "## Bad // row ##\nbindsym Mod4+x exec x\n",
        )
        .file(
            common,
            "## Launch // run // Mod4 y ##\nbindsym Mod4+y exec y\n\nbindsym Mod4+z exec z\n## Two // fields ##\n",
        )
        // The i3 session reads a user root without the user's i3 folder.
        .file(
            "/home/user/.config/regolith3/i3/config",
            "include ~/.config/regolith3/common-wm/config.d/*\n",
        )
        .file(
            "/home/user/.config/regolith3/i3/config.d/90_off",
            "## Bad // row ##\nbindsym Mod4+q exec q\n",
        );
        let mut cx = Context::new(RootFs::new(t.root()).unwrap());
        cx.home = Some("/home/user".into());
        let found = HelpRows.run(&cx).unwrap();
        let mut got: Vec<_> = found
            .iter()
            .map(|f| {
                (
                    f.sessions.clone(),
                    f.severity,
                    f.evidence
                        .iter()
                        .map(|e| (e.path.clone().unwrap(), e.line.unwrap()))
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        got.sort_by_key(|(s, sev, _)| (format!("{s:?}"), *sev));
        let at = |line| vec![(common.to_owned(), line)];
        assert_eq!(
            got,
            [
                (vec![Session::I3], Severity::Info, at(4)),
                (vec![Session::I3], Severity::Warning, at(5)),
                (vec![Session::Sway], Severity::Info, at(4)),
                (vec![Session::Sway], Severity::Warning, at(5)),
            ]
        );
        for finding in &found {
            let note = finding.evidence[0].note.as_deref().unwrap();
            let start = note.find("`##").unwrap() + 1;
            let end = note[start..].find('`').unwrap() + start;
            let row = &note.as_bytes()[start..end];
            assert!(is_row(row) && fields(row).len() == 3, "{note}");
        }
    }

    #[test]
    fn suggestions_are_rows_with_three_fields() {
        for (g, a, k) in [
            ("", "", ""),
            ("#", "exec a // b ## c", "Mod4+#"),
            ("x", "/usr/bin/foo --flag=//x/", "/"),
            ("Launch", &"y".repeat(200), "$mod+Return"),
        ] {
            let row = suggest(g, a, k);
            assert!(is_row(row.as_bytes()), "{row}");
            assert_eq!(fields(row.as_bytes()).len(), 3, "{row}");
        }
        let two = Row {
            line: 1,
            fields: vec!["Launch".into(), "Terminal".into()],
            keys: Some("$mod+Return".into()),
        };
        assert_eq!(mended(&two), "## Launch // Terminal // $mod+Return ##");
        let url = Row {
            line: 1,
            fields: vec!["Web".into(), "open https:".into(), "x".into(), "w".into()],
            keys: None,
        };
        assert_eq!(mended(&url), "## Web // open https: / x // w ##");
    }
}
