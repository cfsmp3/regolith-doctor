//! Marking packages as manually installed in apt's `extended_states`, the
//! way `apt-mark manual` does, without touching the rest of the file.

use std::ops::Range;

use super::{Lines, Splice, is_blank};

/// One field line of a stanza.
struct FieldLine {
    /// Lower-cased name.
    name: String,
    /// The value on the field's own line, without surrounding blanks.
    value: Range<usize>,
}

/// One stanza: its first and last line and its fields.
struct Stanza {
    first: usize,
    last: usize,
    fields: Vec<FieldLine>,
}

impl Stanza {
    fn first_value<'a>(&self, bytes: &'a [u8], name: &str) -> Option<&'a [u8]> {
        self.fields
            .iter()
            .find(|f| f.name == name)
            .map(|f| &bytes[f.value.clone()])
    }

    fn last_value<'a>(&self, bytes: &'a [u8], name: &str) -> Option<&'a [u8]> {
        self.fields
            .iter()
            .rev()
            .find(|f| f.name == name)
            .map(|f| &bytes[f.value.clone()])
    }
}

/// The stanzas of a file in dpkg's control syntax, as
/// [`dpkg::stanzas`](crate::dpkg::stanzas) reads them.
fn stanzas(bytes: &[u8], lines: &Lines<'_>) -> Vec<Stanza> {
    let mut stanzas = Vec::new();
    let mut current: Option<Stanza> = None;
    for number in 1..=lines.count() {
        let range = lines.range(number);
        let raw = &bytes[range.clone()];
        if raw.iter().all(|&b| is_blank(b)) {
            stanzas.extend(current.take());
            continue;
        }
        let stanza = current.get_or_insert(Stanza {
            first: number,
            last: number,
            fields: Vec::new(),
        });
        stanza.last = number;
        if matches!(raw.first(), Some(b' ' | b'\t')) {
            continue;
        }
        let Some(colon) = raw.iter().position(|&b| b == b':') else {
            continue;
        };
        let mut start = range.start + colon + 1;
        let mut end = range.end;
        while start < end && is_blank(bytes[start]) {
            start += 1;
        }
        while end > start && is_blank(bytes[end - 1]) {
            end -= 1;
        }
        stanza.fields.push(FieldLine {
            name: String::from_utf8_lossy(&raw[..colon])
                .trim()
                .to_ascii_lowercase(),
            value: start..end,
        });
    }
    stanzas.extend(current);
    stanzas
}

/// The splices that mark `package` as manually installed. Every stanza of
/// it that marks it automatic (`Auto-Installed: 1`) for `native`, for
/// `all`, or for any architecture when `native` is unknown, as the
/// autoremove check reads the file, changes: a stanza holding nothing but
/// `Package`, `Architecture` and `Auto-Installed` goes with the blank
/// lines after it; any other keeps its fields, in order, with
/// `Auto-Installed: 0`.
pub fn mark_manual(bytes: &[u8], package: &str, native: Option<&str>) -> Vec<Splice> {
    let lines = Lines::new(bytes);
    let trimmed = |value: &[u8]| String::from_utf8_lossy(value).trim().to_owned();
    let mut splices = Vec::new();
    for stanza in stanzas(bytes, &lines) {
        if stanza.first_value(bytes, "package").map(trimmed).as_deref() != Some(package) {
            continue;
        }
        let architecture = stanza.last_value(bytes, "architecture").map(trimmed);
        let ours = match (architecture.as_deref(), native) {
            (Some(arch), Some(native)) => arch == native || arch == "all",
            _ => true,
        };
        let automatic = stanza.last_value(bytes, "auto-installed").map(trimmed);
        if !ours || automatic.as_deref() != Some("1") {
            continue;
        }
        let only_marks = stanza.fields.iter().all(|f| {
            matches!(
                f.name.as_str(),
                "package" | "architecture" | "auto-installed"
            )
        });
        if only_marks {
            let start = lines.range(stanza.first).start;
            let mut next = stanza.last + 1;
            while next <= lines.count() && lines.get(next).iter().all(|&b| is_blank(b)) {
                next += 1;
            }
            let end = if next <= lines.count() {
                lines.range(next).start
            } else {
                bytes.len()
            };
            splices.push(Splice::delete(start..end));
        } else {
            for field in stanza.fields.iter().filter(|f| f.name == "auto-installed") {
                splices.push(Splice::replace(field.value.clone(), "0"));
            }
        }
    }
    splices
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::apply;

    fn manual(text: &str, package: &str) -> String {
        let splices = mark_manual(text.as_bytes(), package, Some("amd64"));
        String::from_utf8(apply(text.as_bytes(), splices).unwrap()).unwrap()
    }

    const BASH: &str = "Package: bash\nArchitecture: amd64\nAuto-Installed: 1\n\n";
    const GREP: &str = "Package: grep\nArchitecture: amd64\nAuto-Installed: 1\n\n";

    #[test]
    fn plain_stanzas_go_like_apt_mark_manual() {
        // As measured with apt-mark 3.2.1.
        let text = format!("{BASH}{GREP}");
        assert_eq!(manual(&text, "bash"), GREP);
        assert_eq!(manual(&text, "grep"), BASH);
        assert_eq!(
            manual(
                &format!("{BASH}Package: grep\nArchitecture: amd64\nAuto-Installed: 1"),
                "grep"
            ),
            BASH
        );
        assert_eq!(manual(GREP, "grep"), "");
        assert_eq!(manual(&text, "sed"), text);
    }

    #[test]
    fn stanzas_with_more_fields_keep_them() {
        let text = format!(
            "{BASH}Package: sed\nArchitecture: amd64\nX-Extra: keep\nAuto-Installed:  1\n\n{GREP}"
        );
        assert_eq!(
            manual(&text, "sed"),
            format!(
                "{BASH}Package: sed\nArchitecture: amd64\nX-Extra: keep\nAuto-Installed:  0\n\n{GREP}"
            )
        );
    }

    #[test]
    fn other_architectures_and_manual_stanzas_stay() {
        let text = "Package: bash\nArchitecture: i386\nAuto-Installed: 1\n\nPackage: bash\nArchitecture: all\nAuto-Installed: 0\n\n";
        assert_eq!(manual(text, "bash"), text);
        let splices = mark_manual(text.as_bytes(), "bash", None);
        assert_eq!(
            apply(text.as_bytes(), splices).unwrap(),
            b"Package: bash\nArchitecture: all\nAuto-Installed: 0\n\n"
        );
    }

    #[test]
    fn continuation_lines_lines_without_a_colon_and_trailing_blanks() {
        // A folded description line, a line that is no field and a value
        // with blanks after it: the stanza still holds more than the marks,
        // so it keeps its fields.
        let text = "Package: sed\nDescription: x\n more\nnot a field\nAuto-Installed: 1  \n\n";
        assert_eq!(
            manual(text, "sed"),
            "Package: sed\nDescription: x\n more\nnot a field\nAuto-Installed: 0  \n\n"
        );
    }
}
