//! Deleting statements from apt configuration files.

use std::ops::Range;

use super::{Lines, Splice, is_blank};

/// The splices that delete `statements` (byte spans as in
/// [`Assignment::span`](crate::apt_conf::Assignment::span)) from a
/// configuration file. Each goes from the start of its name through its
/// `;`, together with the blanks before it on its line; a line left
/// holding nothing but blanks goes as well. Comments, and scopes left
/// empty, stay.
pub fn delete_statements(bytes: &[u8], statements: &[Range<usize>]) -> Vec<Splice> {
    let mut deleted = vec![false; bytes.len()];
    for span in statements {
        let line_start = bytes[..span.start]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |i| i + 1);
        let mut start = span.start;
        while start > line_start && is_blank(bytes[start - 1]) {
            start -= 1;
        }
        deleted[start..span.end].fill(true);
    }
    let lines = Lines::new(bytes);
    for number in 1..=lines.count() {
        let range = lines.range(number);
        let touched = deleted[range.clone()].iter().any(|&d| d);
        if touched && range.clone().all(|i| deleted[i] || is_blank(bytes[i])) {
            deleted[lines.deletion(number)].fill(true);
        }
    }
    let mut splices = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if !deleted[at] {
            at += 1;
            continue;
        }
        let start = at;
        while at < bytes.len() && deleted[at] {
            at += 1;
        }
        splices.push(Splice::delete(start..at));
    }
    splices
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apt_conf::parse_bytes;
    use crate::edit::apply;

    /// Deletes every assignment whose value is "false".
    fn delete_false(text: &str) -> String {
        let spans: Vec<Range<usize>> = parse_bytes("/x", text.as_bytes())
            .into_iter()
            .filter(|a| a.value == "false")
            .map(|a| a.span)
            .collect();
        let out = apply(text.as_bytes(), delete_statements(text.as_bytes(), &spans)).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn flat_statements_and_their_lines() {
        assert_eq!(
            delete_false(
                "// outage\nAcquire::https::Verify-Peer \"false\";\nAcquire::Retries \"3\";\n"
            ),
            "// outage\nAcquire::Retries \"3\";\n"
        );
        assert_eq!(
            delete_false("A \"1\";\tB \"false\"; // why\n  C \"false\";"),
            "A \"1\"; // why"
        );
        assert_eq!(delete_false("B \"false\";\n"), "");
    }

    #[test]
    fn statements_inside_scopes_leave_the_scopes() {
        let text = "Acquire {\n  https {\n    \"archive.regolith-desktop.com\" { Verify-Peer \"false\"; };\n    Verify-Host \"false\";\n  };\n};\n";
        assert_eq!(
            delete_false(text),
            "Acquire {\n  https {\n    \"archive.regolith-desktop.com\" { };\n  };\n};\n"
        );
        assert_eq!(
            delete_false("Acquire::https {\n Verify-Peer\n  \"false\" ;\n};\n"),
            "Acquire::https {\n};\n"
        );
    }

    #[test]
    fn bytes_outside_utf8_survive() {
        let text = b"# caf\xe9\nA::B \"false\";\nC \"1\"; # \xff\n";
        let spans: Vec<Range<usize>> = parse_bytes("/x", text)
            .into_iter()
            .filter(|a| a.value == "false")
            .map(|a| a.span)
            .collect();
        assert_eq!(
            apply(text, delete_statements(text, &spans)).unwrap(),
            b"# caf\xe9\nC \"1\"; # \xff\n"
        );
    }
}
