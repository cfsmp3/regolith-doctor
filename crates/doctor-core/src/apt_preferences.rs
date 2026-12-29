//! Preferences files and the locations apt uses when rejecting a record.

use crate::rootfs::{FileKind, FsError, RootFs};

const MAIN: &str = "/etc/apt/preferences";
const DIRECTORY: &str = "/etc/apt/preferences.d";

/// The attribute a pin matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Release header and index attributes.
    Release,
    /// Hostname from a source URI.
    Origin,
    /// The package version string.
    Version,
}

/// A normal signed priority or the special overriding default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priority {
    /// A nonzero integer, including the lowest signed priority.
    Number(i16),
    /// apt's overriding negative default.
    Never,
}

impl Priority {
    /// Effective numeric priority.
    pub fn number(self) -> i16 {
        match self {
            Self::Number(value) => value,
            Self::Never => i16::MIN,
        }
    }
}

/// One recognized and valid record.
#[derive(Debug, PartialEq, Eq)]
pub struct Record {
    /// Preferences file inside the root.
    pub path: String,
    /// Line of the last Pin field.
    pub line: u32,
    /// Package selectors, as written.
    pub packages: String,
    /// How to interpret the selector.
    pub kind: Kind,
    /// Pin field after its type.
    pub selector: String,
    /// Parsed priority.
    pub priority: Priority,
}

/// The first rejected record in a preferences file.
#[derive(Debug, PartialEq, Eq)]
pub struct Rejected {
    /// Preferences file inside the root.
    pub path: String,
    /// The priority field or the opening line.
    pub line: u32,
    /// The first applicable rejection reason.
    pub reason: &'static str,
}

/// Valid, rejected and ignored inputs to apt priority policy.
#[derive(Debug, Default)]
pub struct Preferences {
    /// Effective records in file and record order.
    pub records: Vec<Record>,
    /// The first error encountered in each failing file.
    pub rejected: Vec<Rejected>,
    /// Paths of skipped files other than deliberately disabled ones.
    pub ignored: Vec<String>,
}

fn readable_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b':' | b'.'))
        && name
            .rsplit_once('.')
            .is_none_or(|(_, extension)| extension == "pref")
}

fn intentionally_disabled(name: &str) -> bool {
    name.starts_with('.')
        || ["~", ".disabled", ".bak", ".save", ".orig", ".distUpgrade"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
        || name.rsplit_once('.').is_some_and(|(_, extension)| {
            extension
                .strip_prefix("dpkg-")
                .or_else(|| extension.strip_prefix("ucf-"))
                .is_some_and(|suffix| {
                    !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_alphabetic())
                })
        })
}

fn priority(text: Option<&str>, general: bool) -> Result<Priority, &'static str> {
    let value = text.ok_or("missing")?;
    if value.is_empty() {
        return Err("empty");
    }
    if value == "never" {
        return general.then_some(Priority::Never).ok_or("never-named");
    }
    let unsigned = value.strip_prefix(['+', '-']).unwrap_or(value);
    let digits = unsigned.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return Err("not-a-number");
    }
    let magnitude = unsigned[..digits].trim_start_matches('0');
    if magnitude.is_empty() {
        return Err("zero");
    }
    let magnitude = magnitude.parse::<i32>().map_err(|_| "out-of-range")?;
    let number = if value.starts_with('-') {
        -magnitude
    } else {
        magnitude
    };
    i16::try_from(number)
        .map(Priority::Number)
        .map_err(|_| "out-of-range")
}

#[derive(Default)]
struct Fields<'a> {
    opening: u32,
    packages: Option<&'a str>,
    pin: Option<(u32, &'a str)>,
    priority: Option<(u32, &'a str)>,
}

impl Fields<'_> {
    fn record(self, path: &str) -> Result<Option<Record>, Rejected> {
        let Some((line, pin)) = self.pin else {
            return Ok(None);
        };
        let (pin_type, selector) = pin.split_once(char::is_whitespace).unwrap_or((pin, ""));
        let kind = match pin_type {
            "release" => Kind::Release,
            "origin" => Kind::Origin,
            "version" if self.packages != Some("*") => Kind::Version,
            _ => return Ok(None),
        };
        let rejected = |reason| Rejected {
            path: path.to_owned(),
            line: self.priority.map_or(self.opening, |(line, _)| line),
            reason,
        };
        let packages = self.packages.ok_or_else(|| rejected("no-package"))?;
        let priority =
            priority(self.priority.map(|(_, value)| value), packages == "*").map_err(rejected)?;
        Ok(Some(Record {
            path: path.to_owned(),
            line,
            packages: packages.to_owned(),
            kind,
            selector: selector.trim().to_owned(),
            priority,
        }))
    }
}

impl Preferences {
    /// Extends the policy with one file. A rejected record ends that file.
    pub fn add_file(&mut self, path: &str, text: &str) {
        let mut fields = Fields::default();
        for (index, raw) in text.lines().chain(std::iter::once("")).enumerate() {
            let value = raw.trim();
            if value.is_empty() {
                match std::mem::take(&mut fields).record(path) {
                    Ok(record) => self.records.extend(record),
                    Err(rejected) => {
                        self.rejected.push(rejected);
                        break;
                    }
                }
                continue;
            }
            if value.starts_with('#') {
                continue;
            }
            let line = u32::try_from(index + 1).unwrap_or(u32::MAX);
            if fields.opening == 0 {
                fields.opening = line;
            }
            if let Some((name, value)) = value.split_once(':') {
                let value = value.trim();
                match name.trim().to_ascii_lowercase().as_str() {
                    "package" => fields.packages = Some(value),
                    "pin" => fields.pin = Some((line, value)),
                    "pin-priority" => fields.priority = Some((line, value)),
                    _ => {}
                }
            }
        }
    }
}

/// Loads the main file first and then the accepted fragments in byte order.
pub fn read(fs: &RootFs) -> Result<Preferences, FsError> {
    let mut result = Preferences::default();
    if let Some(text) = fs.read_to_string(MAIN)? {
        result.add_file(MAIN, &text);
    }
    for entry in fs.entries(DIRECTORY)?.into_iter().flatten() {
        let name = entry.name;
        let path = format!("{DIRECTORY}/{name}");
        if readable_name(&name) {
            if fs.kind(&path)? == FileKind::File {
                if let Some(text) = fs.read_to_string(&path)? {
                    result.add_file(&path, &text);
                }
            }
        } else if !intentionally_disabled(&name) && entry.mode & 0o170_000 == 0o100_000 {
            result.ignored.push(path);
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_the_last_pin_and_reads_the_leading_integer() {
        let mut prefs = Preferences::default();
        prefs.add_file(
            MAIN,
            "Package: *\nExplanation: Archive policy\n Continued explanation\nPin: release o=First\nPin: origin archive.example\nPin-Priority: +1001x\n",
        );
        let pin = &prefs.records[0];
        assert_eq!(pin.line, 5);
        assert_eq!(pin.kind, Kind::Origin);
        assert_eq!(pin.priority, Priority::Number(1001));
        assert_eq!(priority(Some("1e3"), true), Ok(Priority::Number(1)));
    }

    #[test]
    fn rejects_the_first_reason_and_stops_at_the_first_bad_record() {
        for (text, reason, line) in [
            ("Pin: release x\nPin-Priority: 0", "no-package", 2),
            ("Package: p\nPin: release x\nPin-Priority: 0", "zero", 3),
            ("Package: p\nPin: release x\nPin-Priority: ", "empty", 3),
            ("Explanation: x\nPackage: p\nPin: release x", "missing", 1),
            (
                "Package: p\nPin: release x\nPin-Priority: x",
                "not-a-number",
                3,
            ),
            (
                "Package: p\nPin: release x\nPin-Priority: -32769",
                "out-of-range",
                3,
            ),
            (
                "Package: p\nPin: release x\nPin-Priority: never",
                "never-named",
                3,
            ),
        ] {
            let mut prefs = Preferences::default();
            prefs.add_file(
                MAIN,
                &format!("{text}\n\nPackage: *\nPin: release x\nPin-Priority: 99"),
            );
            assert_eq!(
                (prefs.rejected[0].reason, prefs.rejected[0].line),
                (reason, line)
            );
            assert!(prefs.records.is_empty());
        }
    }

    #[test]
    fn fragment_names() {
        for name in ["A:0", "b.pref", "a-b_1"] {
            assert!(readable_name(name));
        }
        for name in [
            ".hidden",
            "b.PREF",
            "has space.pref",
            "b.",
            "b.pref.disabled",
        ] {
            assert!(!readable_name(name));
        }
        assert!(intentionally_disabled("file.dpkg-dist"));
        assert!(!intentionally_disabled("file.dpkg-2"));
    }

    #[test]
    fn reads_main_before_fragments_in_name_order_and_skips_directories() {
        let tree = crate::testutil::TempTree::new();
        tree.file(
            MAIN,
            "Package: *\nPin: version 1\nPin-Priority: 0\n\nPackage: p\nPin: origin main.example\nPin-Priority: 600\n",
        )
        .file("/etc/apt/preferences.d/20-last.pref", "Package: p\nPin: version 2\nPin-Priority: 800\n")
        .file("/etc/apt/preferences.d/10-first", "Package: p\nPin: version 1\nPin-Priority: 700\n")
        .dir("/etc/apt/preferences.d/directory.pref")
        .dir("/etc/apt/preferences.d/directory.conf");
        let prefs = read(&RootFs::new(tree.root()).unwrap()).unwrap();
        assert_eq!(
            prefs
                .records
                .iter()
                .map(|record| (record.path.as_str(), record.priority.number()))
                .collect::<Vec<_>>(),
            [
                (MAIN, 600),
                ("/etc/apt/preferences.d/10-first", 700),
                ("/etc/apt/preferences.d/20-last.pref", 800),
            ],
        );
        assert!(prefs.rejected.is_empty());
        assert!(prefs.ignored.is_empty());
    }
}
