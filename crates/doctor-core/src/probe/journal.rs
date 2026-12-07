//! The user journal, as `journalctl` prints it in its JSON form.
//!
//! This is the one program the doctor starts, and only while it probes a
//! live session: `/usr/bin/journalctl` with a fixed argument list, an
//! environment holding only `HOME` and `XDG_RUNTIME_DIR`, standard input
//! from `/dev/null`, killed when it runs longer than the timeout.

use std::ffi::OsString;
use std::io::{self, Read};
use std::path::Path;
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

/// Runs `program` ([`PROGRAM`], or a stand-in in tests) with only `home`
/// and `runtime_dir` in its environment, waiting at most `timeout`.
pub fn read(
    program: &Path,
    home: Option<&OsString>,
    runtime_dir: Option<&OsString>,
    timeout: Duration,
) -> Outcome {
    let mut command = Command::new(program);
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
    // Standard output is piped, so it is there; without it the read fails
    // and the journal is unavailable.
    let stdout = child
        .stdout
        .take()
        .ok_or(io::Error::from(io::ErrorKind::BrokenPipe));
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = stdout.and_then(|mut stdout| {
            let mut out = Vec::new();
            stdout.read_to_end(&mut out).map(|_| out)
        });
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
pub(crate) mod tests {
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
        let entry = json!({
            "SYSLOG_RAW": [104, 300],
            "FLAG": true,
            "OBJECT": { "a": 1 },
            "EMPTY": [],
        });
        // A byte above 255 is no byte sequence; an object and an empty
        // array are no text.
        assert_eq!(field(&entry, "SYSLOG_RAW"), None);
        assert_eq!(field(&entry, "FLAG").as_deref(), Some("true"));
        assert_eq!(field(&entry, "OBJECT"), None);
        assert_eq!(field(&entry, "EMPTY"), None);
    }

    /// An executable shell script standing in for `journalctl`.
    pub(crate) fn program(dir: &crate::testutil::TempTree, script: &str) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.path("journalctl");
        dir.file("journalctl", format!("#!/bin/sh\n{script}\n"));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn the_program_runs_with_its_arguments_and_two_variables() {
        let dir = crate::testutil::TempTree::new();
        let journalctl = program(
            &dir,
            r#"printf '{"HOME":"%s","XDG_RUNTIME_DIR":"%s","ARGS":"%s"}\n' "$HOME" "$XDG_RUNTIME_DIR" "$*""#,
        );
        let home = OsString::from("/home/user");
        let runtime = OsString::from("/run/user/1000");
        assert_eq!(
            read(
                &journalctl,
                Some(&home),
                Some(&runtime),
                Duration::from_secs(5)
            ),
            Outcome::Entries(vec![json!({
                "HOME": "/home/user",
                "XDG_RUNTIME_DIR": "/run/user/1000",
                "ARGS": ARGS.join(" "),
            })])
        );
        assert_eq!(
            read(&journalctl, None, None, Duration::from_secs(5)),
            Outcome::Entries(vec![json!({
                "HOME": "",
                "XDG_RUNTIME_DIR": "",
                "ARGS": ARGS.join(" "),
            })])
        );
    }

    #[test]
    fn a_program_that_is_missing_fails_runs_too_long_or_prints_no_json() {
        let dir = crate::testutil::TempTree::new();
        let timeout = Duration::from_secs(5);
        assert_eq!(
            read(&dir.path("missing"), None, None, timeout),
            Outcome::Unavailable
        );
        let failing = program(&dir, r#"printf '{"MESSAGE":"a"}\n'; exit 1"#);
        assert_eq!(read(&failing, None, None, timeout), Outcome::Unavailable);
        let dir = crate::testutil::TempTree::new();
        let slow = program(&dir, "exec sleep 10");
        let started = std::time::Instant::now();
        assert_eq!(
            read(&slow, None, None, Duration::from_millis(300)),
            Outcome::Unavailable
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        let dir = crate::testutil::TempTree::new();
        let text = program(&dir, "echo not json");
        assert_eq!(
            read(&text, None, None, timeout),
            Outcome::Malformed("line 1 is not a JSON object".to_owned())
        );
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
