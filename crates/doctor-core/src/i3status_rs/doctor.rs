//! What i3status-rs says about itself: its version, and the report of its
//! own diagnostic mode, `--doctor`, which it has since 0.40.0.
//!
//! - **Version.** A package's version gives its leading
//!   `MAJOR.MINOR.PATCH`, after an epoch: Regolith's
//!   `0.40.0-4-1regolith-resolute` is 0.40.0 (the Debian upstream part,
//!   `0.40.0-4`, carries a revision of its own, so cutting at the last
//!   hyphen would be wrong). The program's `--version` gives the numbers
//!   of a first line matching `^i3status-rs (\d+)\.(\d+)\.(\d+)`; anything
//!   may follow them.
//! - **Report.** The report is plain text, and its Problems section closes
//!   it: a line `Problems (N)`, `Problems: none found` or
//!   `Problems: none statically provable (…)`, the last two meaning no
//!   problem. After `Problems (N)` item *k* starts with a line `k. ` and
//!   ends before item *k + 1*, or at the end of the output; it ends with
//!   `   (no fix suggestion)`, or with a line `   Fix: <text>` that may go
//!   on over further indented lines (0.40.0 prints a TOML example that
//!   way), and the lines before are the diagnosis. The exit status must
//!   agree: 0 without problems, 1 with some. Anything else is no answer.
//! - **Diagnoses** are told apart by how they start ([`Diagnosis`]).

use std::fmt;

/// An i3status-rs release number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    /// The major number.
    pub major: u64,
    /// The minor number.
    pub minor: u64,
    /// The patch number.
    pub patch: u64,
}

/// The first release with `--doctor`.
pub const DOCTOR_SINCE: Version = Version {
    major: 0,
    minor: 40,
    patch: 0,
};

impl Version {
    /// The release a package version stands for: its leading
    /// `MAJOR.MINOR.PATCH` once an epoch (`1:`) is dropped. `None` when it
    /// does not start with three numbers.
    pub fn of_package(version: &str) -> Option<Version> {
        let upstream = match version.split_once(':') {
            Some((epoch, rest))
                if !epoch.is_empty() && epoch.bytes().all(|b| b.is_ascii_digit()) =>
            {
                rest
            }
            _ => version,
        };
        leading(upstream.as_bytes())
    }

    /// The release `i3status-rs --version` names on the first line of its
    /// standard output; `None` when that line does not start with
    /// `i3status-rs MAJOR.MINOR.PATCH`.
    pub fn of_version_output(stdout: &[u8]) -> Option<Version> {
        let first = stdout.split(|&b| b == b'\n').next().unwrap_or_default();
        leading(first.strip_prefix(b"i3status-rs ")?)
    }

    /// Whether this release has `--doctor`.
    pub fn has_doctor(self) -> bool {
        self >= DOCTOR_SINCE
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// The three dot-separated numbers `text` starts with.
fn leading(text: &[u8]) -> Option<Version> {
    let mut numbers = [0u64; 3];
    let mut rest = text;
    for (index, number) in numbers.iter_mut().enumerate() {
        if index > 0 {
            rest = rest.strip_prefix(b".")?;
        }
        let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 {
            return None;
        }
        *number = std::str::from_utf8(&rest[..digits]).ok()?.parse().ok()?;
        rest = &rest[digits..];
    }
    let [major, minor, patch] = numbers;
    Some(Version {
        major,
        minor,
        patch,
    })
}

/// The arguments that ask the program its version.
pub fn version_args() -> Vec<String> {
    vec!["--version".to_owned()]
}

/// The arguments of the static doctor run for the configuration `config`
/// drawn with the bar font `font`. The live block test never runs (it
/// would run every block's commands, D-Bus calls and network requests);
/// icons are reported by name; the font is joined to its option with `=`,
/// since an X core font name starts with `-`.
pub fn doctor_args(font: &str, config: &str) -> Vec<String> {
    vec![
        "--doctor".to_owned(),
        "--doctor-skip-live".to_owned(),
        "--noicons".to_owned(),
        format!("--font={font}"),
        config.to_owned(),
    ]
}

/// Whether the arguments of a status command start i3status-rs on a
/// directory of configuration fragments (`-d`, `-u`, `--conf-dir`,
/// `--user-conf-dir`, also with their value attached), which `--doctor`
/// refuses to combine with.
pub fn uses_fragments<S: AsRef<str>>(args: &[S]) -> bool {
    args.iter().map(AsRef::as_ref).any(|arg| {
        ["--conf-dir", "--user-conf-dir"]
            .iter()
            .any(|long| arg == *long || arg.strip_prefix(long).is_some_and(|v| v.starts_with('=')))
            || (!arg.starts_with("--") && (arg.starts_with("-d") || arg.starts_with("-u")))
    })
}

/// One problem of a report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// The diagnosis as printed, without its number; it may span lines.
    pub diagnosis: String,
    /// The text of the `Fix:` line, if the program suggests one.
    pub fix: Option<String>,
}

impl Problem {
    /// The diagnosis's first line.
    pub fn summary(&self) -> &str {
        self.diagnosis.lines().next().unwrap_or_default()
    }

    /// The line the diagnosis names (`at line N`), if any.
    pub fn line(&self) -> Option<u32> {
        self.diagnosis
            .match_indices("at line ")
            .find_map(|(at, marker)| {
                let rest = &self.diagnosis[at + marker.len()..];
                let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
                rest[..digits].parse().ok()
            })
    }

    /// What kind of problem the diagnosis describes.
    pub fn kind(&self) -> Diagnosis<'_> {
        Diagnosis::of(&self.diagnosis)
    }
}

/// The problems a doctor run reported, read from its standard output and
/// exit status; `None` when the run gave no usable answer: a Problems
/// section that is missing or does not parse, or an exit status that
/// disagrees with it (2 is a usage error).
pub fn read_report(stdout: &[u8], status: Option<i32>) -> Option<Vec<Problem>> {
    let text = String::from_utf8_lossy(stdout);
    let text = text.strip_suffix('\n').unwrap_or(&text);
    let lines: Vec<&str> = text.split('\n').collect();
    let start = lines.iter().position(|line| is_header(line))?;
    let header = lines[start];
    let rest = &lines[start + 1..];
    let count = match header
        .strip_prefix("Problems (")
        .and_then(|h| h.strip_suffix(')'))
    {
        Some(count) => count.parse::<usize>().ok().filter(|&n| n > 0)?,
        None => {
            let empty = rest.iter().all(|line| line.is_empty());
            return (empty && status == Some(0)).then(Vec::new);
        }
    };
    if status != Some(1) {
        return None;
    }
    // Items: their first lines are `1. `, `2. ` … in order.
    let mut starts = Vec::with_capacity(count);
    let mut index = 0;
    for k in 1..=count {
        let opening = format!("{k}. ");
        let found = rest[index..]
            .iter()
            .position(|line| line.starts_with(&opening))?;
        if k == 1 && !rest[..found].iter().all(|line| is_note(line)) {
            return None;
        }
        index += found;
        starts.push(index);
        index += 1;
    }
    let mut problems = Vec::with_capacity(count);
    for (k, &from) in starts.iter().enumerate() {
        let to = starts.get(k + 1).copied().unwrap_or(rest.len());
        let item = &rest[from..to];
        let (body, fix) = match item.split_last()? {
            (&"   (no fix suggestion)", body) => (body, None),
            _ => {
                // A fix may go on over indented lines.
                let at = item.iter().rposition(|line| line.starts_with(FIX))?;
                if !item[at + 1..].iter().all(|line| line.starts_with("   ")) {
                    return None;
                }
                let fix = std::iter::once(&item[at][FIX.len()..])
                    .chain(item[at + 1..].iter().copied())
                    .collect::<Vec<_>>()
                    .join("\n");
                (&item[..at], Some(fix))
            }
        };
        let first = body.first()?.strip_prefix(&format!("{}. ", k + 1))?;
        let mut diagnosis = first.to_owned();
        for line in &body[1..] {
            diagnosis.push('\n');
            diagnosis.push_str(line);
        }
        problems.push(Problem { diagnosis, fix });
    }
    Some(problems)
}

/// How a fix line starts.
const FIX: &str = "   Fix: ";

/// Whether a line opens the Problems section.
fn is_header(line: &str) -> bool {
    line == "Problems: none found"
        || (line.starts_with("Problems: none statically provable (") && line.ends_with(')'))
        || line
            .strip_prefix("Problems (")
            .and_then(|h| h.strip_suffix(')'))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether a line is one of the report's notes, never a problem.
fn is_note(line: &str) -> bool {
    line.starts_with("note:") || line.starts_with("   note:")
}

/// What a diagnosis describes, by how it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Diagnosis<'a> {
    /// `Configuration does not validate:`: the bar turns the configuration
    /// down and shows one error line.
    Refused {
        /// It names the unknown field `regolith_look`, a setting only
        /// Regolith's build reads.
        regolith_only: bool,
        /// The block the build was compiled without (`behind a feature
        /// gate '<X>'`).
        feature: Option<&'a str>,
    },
    /// The icon set or its overrides keep the bar from loading.
    IconSet,
    /// ``Block `<label>` cannot be prepared from its configuration:``.
    Block,
    /// Icons blocks declare that nothing defines.
    UndefinedIcons,
    /// `<N> icon glyph(s) have no provider at all`.
    NoProvider,
    /// `<N> icon glyph(s) will be drawn by fonts outside the bar's font
    /// list`.
    Substitution,
    /// The configuration file is not valid TOML, cannot be found or
    /// resolved, or cannot be read.
    File,
    /// `Font "<F>" is in the bar's font list but not installed`.
    MissingFont,
    /// Anything else.
    Other,
}

impl<'a> Diagnosis<'a> {
    /// The kind of `diagnosis`.
    pub fn of(diagnosis: &'a str) -> Diagnosis<'a> {
        let first = diagnosis.lines().next().unwrap_or_default();
        let has = |prefix: &str, part: &str| {
            first
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.contains(part))
        };
        if first.starts_with("Configuration does not validate:") {
            const GATE: &str = "behind a feature gate '";
            let feature = diagnosis.find(GATE).and_then(|at| {
                let rest = &diagnosis[at + GATE.len()..];
                rest.find('\'').map(|end| &rest[..end])
            });
            return Diagnosis::Refused {
                regolith_only: diagnosis.contains("unknown field `regolith_look`"),
                feature,
            };
        }
        if has("Icon set \"", "not found")
            || has("Icon set ", "cannot be resolved")
            || has("Icon set file ", "cannot be parsed")
            || has("`icons = ", "at the top level")
            || first.starts_with("[icons.overrides] is not a valid icon table")
            || first.contains(": icons_overrides is not a valid icon table")
        {
            return Diagnosis::IconSet;
        }
        if has("Block `", "` cannot be prepared from its configuration:") {
            return Diagnosis::Block;
        }
        if first.starts_with(
            "Icon(s) declared by a block but not defined in your icon set or overrides:",
        ) {
            return Diagnosis::UndefinedIcons;
        }
        if let Some(rest) = counted(first) {
            if rest.starts_with(" icon glyph(s) have no provider at all") {
                return Diagnosis::NoProvider;
            }
            if rest.starts_with(" icon glyph(s) will be drawn by fonts outside the bar's font list")
            {
                return Diagnosis::Substitution;
            }
        }
        if first.starts_with("Configuration is not valid TOML:")
            || has("Configuration file ", "not found")
            || has("Configuration file ", "cannot be resolved")
            || first.starts_with("Cannot read ")
        {
            return Diagnosis::File;
        }
        if has("Font \"", "\" is in the bar's font list but not installed") {
            return Diagnosis::MissingFont;
        }
        Diagnosis::Other
    }
}

/// The text after the number a line starts with.
fn counted(line: &str) -> Option<&str> {
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    (digits > 0).then(|| &line[digits..])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(major: u64, minor: u64, patch: u64) -> Version {
        Version {
            major,
            minor,
            patch,
        }
    }

    #[test]
    fn versions_come_from_packages_and_from_the_program() {
        for (package, version) in [
            ("0.40.0-4-1regolith-resolute", Some(v(0, 40, 0))),
            (
                "0.40.0-4-1regolith+git20261128.185429.fc5eef4-resolute",
                Some(v(0, 40, 0)),
            ),
            ("0.32.1-2-1regolith-resolute", Some(v(0, 32, 1))),
            ("1:0.41.12-1", Some(v(0, 41, 12))),
            ("0.40.1+ds-1", Some(v(0, 40, 1))),
            ("0.40-1", None),
            ("v0.40.0", None),
            ("", None),
        ] {
            assert_eq!(Version::of_package(package), version, "{package}");
        }
        for (stdout, version) in [
            (
                &b"i3status-rs 0.32.1 (commit 0fef792 2026-10-11)\n"[..],
                Some(v(0, 32, 1)),
            ),
            (b"i3status-rs 0.40.1 (commit  )\n", Some(v(0, 40, 1))),
            (b"i3status-rs 0.40.0\xff\n", Some(v(0, 40, 0))),
            (b"i3status-rs  0.40.0\n", None),
            (b"i3status 0.40.0\n", None),
            (b"\ni3status-rs 0.40.0\n", None),
            (b"", None),
        ] {
            assert_eq!(Version::of_version_output(stdout), version);
        }
        assert!(v(0, 40, 0).has_doctor() && v(1, 0, 0).has_doctor());
        assert!(!v(0, 39, 99).has_doctor());
        assert_eq!(v(0, 40, 0).to_string(), "0.40.0");
    }

    #[test]
    fn fragment_options_are_recognised() {
        assert!(uses_fragments(&[
            "-d",
            "/usr/share/regolith/i3status-rust/conf.d"
        ]));
        assert!(uses_fragments(&["--user-conf-dir=/x"]));
        assert!(uses_fragments(&["-u/x"]));
        assert!(!uses_fragments(&[
            "/etc/regolith/i3status-rust/config.toml"
        ]));
        assert!(!uses_fragments(&["--conf-dirs"]));
    }

    const TWO: &str = "\
Config: /etc/x.toml
note: dynamic icon source in: net.
Problems (2)
1. Block `cpu` cannot be prepared from its configuration: unknown field `intervall`
   (no fix suggestion)
2. 18 icon glyph(s) will be drawn by fonts outside the bar's font list (red rows above).
   Fix: Add a font.
";

    #[test]
    fn reports_are_read_by_their_problems_section() {
        let problems = read_report(TWO.as_bytes(), Some(1)).unwrap();
        assert_eq!(problems.len(), 2);
        assert_eq!(problems[0].kind(), Diagnosis::Block);
        assert_eq!(problems[0].fix, None);
        assert_eq!(problems[1].kind(), Diagnosis::Substitution);
        assert_eq!(problems[1].fix.as_deref(), Some("Add a font."));
        // The exit status must agree.
        assert_eq!(read_report(TWO.as_bytes(), Some(0)), None);
        assert_eq!(read_report(TWO.as_bytes(), Some(2)), None);
        assert_eq!(read_report(TWO.as_bytes(), None), None);
        let none = "Blocks: skipped\nProblems: none statically provable (the live block test did not run)\n";
        assert_eq!(read_report(none.as_bytes(), Some(0)), Some(vec![]));
        assert_eq!(read_report(none.as_bytes(), Some(1)), None);
        assert_eq!(
            read_report(b"Problems: none found\n", Some(0)),
            Some(vec![])
        );
        for broken in [
            "",
            "error: unexpected argument '--doctor' found\n",
            "Problems (2)\n1. a\n   (no fix suggestion)\n",
            "Problems (1)\n1. a\n   Fix:\n",
            "Problems (1)\n1. a\n",
            "Problems (1)\nstray\n1. a\n   (no fix suggestion)\n",
        ] {
            assert_eq!(read_report(broken.as_bytes(), Some(1)), None, "{broken}");
        }
    }

    #[test]
    fn diagnoses_can_span_lines() {
        let toml = "Problems (1)\n1. Configuration is not valid TOML:\nTOML parse error at line 23, column 13\n   |\n23 | block = \"net\n   |             ^\ninvalid basic string\n\n   Fix: Fix the syntax error above.\n";
        let problems = read_report(toml.as_bytes(), Some(1)).unwrap();
        assert_eq!(problems[0].summary(), "Configuration is not valid TOML:");
        assert_eq!(problems[0].kind(), Diagnosis::File);
        assert_eq!(problems[0].line(), Some(23));
        assert!(problems[0].diagnosis.ends_with("invalid basic string\n"));
        // What 0.40.0 prints for `icons = "…"` at the top level.
        let top = "Problems (2)\n1. `icons = \"awesome4\"` at the top level is not valid.\n   Fix: Use a section:\n        [icons]\n        icons = \"awesome4\"\n2. Configuration does not validate: Failed to deserialize TOML file /t.toml at line 1: invalid type\n   (no fix suggestion)\n";
        let problems = read_report(top.as_bytes(), Some(1)).unwrap();
        assert_eq!(problems[0].kind(), Diagnosis::IconSet);
        assert_eq!(
            problems[0].fix.as_deref(),
            Some("Use a section:\n        [icons]\n        icons = \"awesome4\"")
        );
        assert_eq!(problems[1].line(), Some(1));
        let unindented = "Problems (1)\n1. a\n   Fix: b\nc\n";
        assert_eq!(read_report(unindented.as_bytes(), Some(1)), None);
    }

    #[test]
    fn diagnoses_are_told_apart_by_how_they_start() {
        let refused = |regolith_only, feature| Diagnosis::Refused {
            regolith_only,
            feature,
        };
        for (text, kind) in [
            (
                "Configuration does not validate: Failed to deserialize TOML file /c.toml: unknown field `regolith_look`, expected `theme` or `overrides`",
                refused(true, None),
            ),
            (
                "Configuration does not validate: Failed to deserialize TOML file /c.toml at line 9: block speedtest is behind a feature gate 'speedtest' which must be enabled at compile time",
                refused(false, Some("speedtest")),
            ),
            (
                "Configuration does not validate: Failed to deserialize TOML file /c.toml at line 101: unknown block 'x'",
                refused(false, None),
            ),
            (
                "Icon set \"awesome9\" not found. Searched:\n   x",
                Diagnosis::IconSet,
            ),
            (
                "Icon set \"a\" cannot be resolved: loop.",
                Diagnosis::IconSet,
            ),
            (
                "Icon set file /i.toml cannot be parsed: bad",
                Diagnosis::IconSet,
            ),
            (
                "`icons = \"awesome4\"` at the top level is not valid.",
                Diagnosis::IconSet,
            ),
            (
                "[icons.overrides] is not a valid icon table: x",
                Diagnosis::IconSet,
            ),
            (
                "cpu: icons_overrides is not a valid icon table: x",
                Diagnosis::IconSet,
            ),
            (
                "Icon(s) declared by a block but not defined in your icon set or overrides: no_such_icon (load).",
                Diagnosis::UndefinedIcons,
            ),
            (
                "6 icon glyph(s) have no provider at all († rows above).",
                Diagnosis::NoProvider,
            ),
            (
                "Configuration file \"/c.toml\" not found. Searched:",
                Diagnosis::File,
            ),
            (
                "Cannot read /c.toml: Is a directory (os error 21)",
                Diagnosis::File,
            ),
            (
                "Font \"FontAwesome\" is in the bar's font list but not installed (fontconfig silently uses \"DejaVu Sans\" in its place).",
                Diagnosis::MissingFont,
            ),
            (
                "A program the `x` block runs is not installed.",
                Diagnosis::Other,
            ),
            ("icon glyph(s) have no provider at all", Diagnosis::Other),
        ] {
            assert_eq!(Diagnosis::of(text), kind, "{text}");
        }
        let problem = Problem {
            diagnosis: "Configuration does not validate: Failed to deserialize TOML file /c.toml at line 1: invalid type".into(),
            fix: None,
        };
        assert_eq!(problem.line(), Some(1));
    }

    #[test]
    fn the_version_is_asked_with_one_argument() {
        assert_eq!(version_args(), ["--version"]);
    }

    #[test]
    fn a_section_without_problems_holds_nothing_else() {
        assert_eq!(
            read_report(b"Problems: none found\n\n\n", Some(0)),
            Some(vec![])
        );
        assert_eq!(read_report(b"Problems: none found\nstray\n", Some(0)), None);
        // A count of glyphs that is neither kind of glyph problem.
        assert_eq!(
            Diagnosis::of("3 icon glyph(s) look odd"),
            Diagnosis::of("Something else entirely")
        );
    }
}
