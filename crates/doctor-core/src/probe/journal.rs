//! The user journal, as `journalctl` prints it in its JSON form.
//!
//! This is the one program the doctor starts, and only while it probes a
//! live session: `/usr/bin/journalctl` with a fixed argument list, an
//! environment holding only `HOME` and `XDG_RUNTIME_DIR`, standard input
//! from `/dev/null`, killed when it runs longer than the timeout.

use std::ffi::OsString;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::Value;

/// The program.
pub const PROGRAM: &str = "/usr/bin/journalctl";

/// Its arguments.
pub const ARGS: [&str; 7] = [
    "--user",
    "--boot",
    "--output=json",
    "--no-pager",
    "--quiet",
    "--lines=200",
    "--user-unit=regolith-compositor-picom.service",
];

/// What reading the journal gave.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// The entries, oldest first.
    Entries(Vec<Value>),
    /// `journalctl` is missing, failed or ran too long.
    Unavailable,
    /// It printed a line that is not a JSON object.
    Malformed(String),
}

/// Runs `journalctl` with only `home` and `runtime_dir` in its
/// environment, waiting at most `timeout`.
pub fn read(home: Option<&OsString>, runtime_dir: Option<&OsString>, timeout: Duration) -> Outcome {
    let mut command = Command::new(PROGRAM);
    command
        .args(ARGS)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(home) = home {
        command.env("HOME", home);
    }
    if let Some(dir) = runtime_dir {
        command.env("XDG_RUNTIME_DIR", dir);
    }
    let Ok(mut child) = command.spawn() else {
        return Outcome::Unavailable;
    };
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Outcome::Unavailable;
    };
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let result = stdout.read_to_end(&mut out).map(|_| out);
        let _ = tx.send(result);
    });
    let output = match rx.recv_timeout(timeout) {
        Ok(Ok(output)) => output,
        Ok(Err(_)) | Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            return Outcome::Unavailable;
        }
    };
    match child.wait() {
        Ok(status) if status.success() => parse(&output),
        _ => Outcome::Unavailable,
    }
}

/// The entries of `journalctl --output=json`: one object per line.
pub fn parse(output: &[u8]) -> Outcome {
    let mut entries = Vec::new();
    for (index, line) in output.split(|&b| b == b'\n').enumerate() {
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        match serde_json::from_slice::<Value>(line) {
            Ok(entry @ Value::Object(_)) => entries.push(entry),
            _ => return Outcome::Malformed(format!("line {} is not a JSON object", index + 1)),
        }
    }
    Outcome::Entries(entries)
}

/// A field of an entry as text: `null` is absent, an array of numbers is
/// that byte sequence, any other array stands for its first element.
pub fn field(entry: &Value, name: &str) -> Option<String> {
    text(entry.get(name)?)
}

fn text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Array(items) => {
            if !items.is_empty() && items.iter().all(Value::is_number) {
                let bytes: Vec<u8> = items
                    .iter()
                    .map(|n| n.as_u64().and_then(|n| u8::try_from(n).ok()))
                    .collect::<Option<_>>()?;
                Some(String::from_utf8_lossy(&bytes).into_owned())
            } else {
                text(items.first()?)
            }
        }
        Value::Object(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fields_follow_journalctls_json_rules() {
        let entry = json!({
            "MESSAGE": [104, 105, 10],
            "PRIORITY": "3",
            "UNIT": ["a.service", "b.service"],
            "_SYSTEMD_USER_UNIT": null,
            "CODE_LINE": 12,
            "NESTED": [[104, 105]],
        });
        assert_eq!(field(&entry, "MESSAGE").as_deref(), Some("hi\n"));
        assert_eq!(field(&entry, "PRIORITY").as_deref(), Some("3"));
        assert_eq!(field(&entry, "UNIT").as_deref(), Some("a.service"));
        assert_eq!(field(&entry, "_SYSTEMD_USER_UNIT"), None);
        assert_eq!(field(&entry, "MISSING"), None);
        assert_eq!(field(&entry, "CODE_LINE").as_deref(), Some("12"));
        assert_eq!(field(&entry, "NESTED").as_deref(), Some("hi"));
    }

    #[test]
    fn output_is_one_object_per_line() {
        let out = b"{\"MESSAGE\":\"a\"}\n\n{\"MESSAGE\":\"b\"}\n";
        assert_eq!(
            parse(out),
            Outcome::Entries(vec![json!({"MESSAGE": "a"}), json!({"MESSAGE": "b"})])
        );
        assert!(matches!(parse(b"{\"a\":1}\n[1]\n"), Outcome::Malformed(_)));
        assert_eq!(parse(b""), Outcome::Entries(Vec::new()));
    }
}
