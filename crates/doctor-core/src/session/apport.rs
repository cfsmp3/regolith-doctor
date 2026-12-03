//! Apport's crash reports in `/var/crash`.
//!
//! A report is named after its executable path with `/` replaced by `_`,
//! plus `.<uid>.crash` (after the package when there is no executable
//! path). Its body is `Key: value` lines; a value continues on lines that
//! start with one space, and a binary value is `Key: base64` followed by
//! space-indented base64 lines. `.upload` and `.uploaded` files next to a
//! report mark it as queued for and done with uploading.

use std::io::ErrorKind;

use crate::rootfs::{FileKind, FsError, RootFs};

/// Where reports live.
pub const CRASH_DIR: &str = "/var/crash";

/// What the doctor reads of a report.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// The report file.
    pub path: String,
    /// `ProblemType`.
    pub problem_type: Option<String>,
    /// `Date`.
    pub date: Option<String>,
    /// `ExecutablePath`.
    pub executable: Option<String>,
    /// `Package`: name and version.
    pub package: Option<String>,
    /// `Signal`.
    pub signal: Option<String>,
    /// Whether a `.upload` file sits next to it.
    pub upload: bool,
    /// Whether a `.uploaded` file sits next to it.
    pub uploaded: bool,
}

impl Report {
    /// The package name `Package` records.
    pub fn package_name(&self) -> Option<&str> {
        self.package
            .as_deref()
            .and_then(|p| p.split_whitespace().next())
    }

    /// The package version `Package` records.
    pub fn package_version(&self) -> Option<&str> {
        self.package
            .as_deref()
            .and_then(|p| p.split_whitespace().nth(1))
    }
}

/// Reads the keys the doctor needs from a report's text.
pub fn parse(path: &str, bytes: &[u8]) -> Report {
    let text = String::from_utf8_lossy(bytes);
    let mut report = Report {
        path: path.to_owned(),
        ..Report::default()
    };
    let mut current: Option<(String, String)> = None;
    let finish = |entry: Option<(String, String)>, report: &mut Report| {
        let Some((key, value)) = entry else {
            return;
        };
        let slot = match key.as_str() {
            "ProblemType" => &mut report.problem_type,
            "Date" => &mut report.date,
            "ExecutablePath" => &mut report.executable,
            "Package" => &mut report.package,
            "Signal" => &mut report.signal,
            _ => return,
        };
        *slot = Some(value);
    };
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix(' ') {
            if let Some((_, value)) = current.as_mut() {
                if value != "base64" {
                    value.push('\n');
                    value.push_str(rest);
                }
            }
            continue;
        }
        finish(current.take(), &mut report);
        if let Some((key, value)) = line.split_once(':') {
            current = Some((
                key.to_owned(),
                value.strip_prefix(' ').unwrap_or(value).to_owned(),
            ));
        }
    }
    finish(current.take(), &mut report);
    report
}

/// Every `*.crash` report, sorted by path.
pub fn reports(fs: &RootFs) -> Result<Vec<Report>, FsError> {
    let names = fs.read_dir(CRASH_DIR)?;
    let mut out = Vec::new();
    for name in &names {
        let Some(stem) = name.strip_suffix(".crash") else {
            continue;
        };
        let path = format!("{CRASH_DIR}/{name}");
        // Apport makes a report readable by its user and the whoopsie group
        // only, so another user's report is passed over.
        let bytes = match fs.read(&path) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => continue,
            Err(FsError::Io { source, .. }) if source.kind() == ErrorKind::PermissionDenied => {
                continue;
            }
            Err(e) => return Err(e),
        };
        let mut report = parse(&path, &bytes);
        let sibling = |suffix: &str| -> Result<bool, FsError> {
            Ok(fs.kind(format!("{CRASH_DIR}/{stem}.{suffix}"))? == FileKind::File)
        };
        report.upload = sibling("upload")?;
        report.uploaded = sibling("uploaded")?;
        out.push(report);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_continuations_and_base64() {
        let text = "ProblemType: Crash\nDate: Tue Dec  1 10:38:19 2026\nCoreDump: base64\n H4sICAAAAAAC/0NvcmVEdW1wAA==\n AAAA\nExecutablePath: /usr/bin/i3\nPackage: i3-wm 4.25.1-1\nProcCmdline: i3\n -c x\nSignal: 11\n";
        let r = parse("/var/crash/_usr_bin_i3.1000.crash", text.as_bytes());
        assert_eq!(r.problem_type.as_deref(), Some("Crash"));
        assert_eq!(r.date.as_deref(), Some("Tue Dec  1 10:38:19 2026"));
        assert_eq!(r.executable.as_deref(), Some("/usr/bin/i3"));
        assert_eq!(r.package_name(), Some("i3-wm"));
        assert_eq!(r.package_version(), Some("4.25.1-1"));
        assert_eq!(r.signal.as_deref(), Some("11"));
    }
}
