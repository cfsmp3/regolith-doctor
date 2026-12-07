//! What pam_env puts into a login: `/etc/environment` (`NAME=VALUE`
//! lines) and the `NAME DEFAULT=value OVERRIDE=value` lines of
//! `/etc/security/pam_env.conf` and `~/.pam_environment`.

/// One variable a pam_env file sets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setting {
    /// The variable.
    pub name: String,
    /// Its value; `None` when the value uses an expansion the doctor does
    /// not follow.
    pub value: Option<String>,
    /// 1-based line.
    pub line: u32,
}

/// The `NAME=VALUE` lines of an `/etc/environment` file, read as pam_env
/// reads them: blanks before the name and a leading `export ` are
/// skipped, a `#` ends the value, the name must be letters, digits and
/// `_`, and quotes around the value are removed.
pub fn parse_environment(text: &str) -> Vec<Setting> {
    let mut out = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim_start_matches([' ', '\t']);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let line = line.split('#').next().unwrap_or_default();
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            continue;
        }
        out.push(Setting {
            name: name.to_owned(),
            value: Some(strip_quotes(value)),
            line: index as u32 + 1,
        });
    }
    out
}

/// pam_env's quote handling: when the value starts with a quote, every
/// quote character is dropped, except one that ends the value.
fn strip_quotes(value: &str) -> String {
    if !value.starts_with(['"', '\'']) {
        return value.to_owned();
    }
    let chars: Vec<char> = value.chars().collect();
    let mut out = String::new();
    for (i, &c) in chars.iter().enumerate().skip(1) {
        let last = i + 1 == chars.len();
        if !(last && matches!(c, '"' | '\'')) {
            out.push(c);
        }
    }
    out
}

/// The variables a `pam_env.conf`-style file sets: for each
/// `NAME [DEFAULT=value] [OVERRIDE=value]` line, the `OVERRIDE` value when
/// it is not empty, else the `DEFAULT` value when it is not empty. A value
/// may be quoted; one holding `$` or `@{` is not followed.
pub fn parse_conf(text: &str) -> Vec<Setting> {
    let mut out = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut words = split_words(line).into_iter();
        // A line with something on it has a first word.
        let name = words.next().unwrap_or_default();
        if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') || name.is_empty() {
            continue;
        }
        let mut default = None;
        let mut over = None;
        for word in words {
            if let Some(v) = word.strip_prefix("DEFAULT=") {
                default = Some(unquote(v));
            } else if let Some(v) = word.strip_prefix("OVERRIDE=") {
                over = Some(unquote(v));
            }
        }
        let chosen = over
            .filter(|v| !v.is_empty())
            .or(default.filter(|v| !v.is_empty()));
        if let Some(value) = chosen {
            let followed = !value.contains('$') && !value.contains("@{");
            out.push(Setting {
                name,
                value: followed.then_some(value),
                line: index as u32 + 1,
            });
        }
    }
    out
}

/// Words separated by blanks, with `"…"` keeping blanks inside.
fn split_words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    for c in line.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                word.push(c);
            }
            ' ' | '\t' if !quoted => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            _ => word.push(c),
        }
    }
    // A trimmed line ends in a word.
    words.extend((!word.is_empty()).then_some(word));
    words
}

fn unquote(value: &str) -> String {
    value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(value)
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_lines() {
        let text = "PATH=\"/usr/bin:/bin\"\n  # comment\nexport A=1\nB=x # c\nPAMSTYLE DEFAULT=x\nBAD-NAME=1\nNOEQ\nQ='a b'\n";
        let got: Vec<(String, Option<String>, u32)> = parse_environment(text)
            .into_iter()
            .map(|s| (s.name, s.value, s.line))
            .collect();
        assert_eq!(
            got,
            [
                ("PATH".into(), Some("/usr/bin:/bin".into()), 1),
                ("A".into(), Some("1".into()), 3),
                ("B".into(), Some("x ".into()), 4),
                ("Q".into(), Some("a b".into()), 8),
            ]
        );
    }

    #[test]
    fn conf_lines() {
        let text = "# x\nQT_QPA_PLATFORM DEFAULT=wayland\nA DEFAULT=1 OVERRIDE=2\nB OVERRIDE=\"\" DEFAULT=\"b c\"\nC DEFAULT=${HOME}/x\nD\n";
        let got: Vec<(String, Option<String>)> = parse_conf(text)
            .into_iter()
            .map(|s| (s.name, s.value))
            .collect();
        assert_eq!(
            got,
            [
                ("QT_QPA_PLATFORM".into(), Some("wayland".into())),
                ("A".into(), Some("2".into())),
                ("B".into(), Some("b c".into())),
                ("C".into(), None),
            ]
        );
    }

    #[test]
    fn conf_lines_with_odd_names_and_words() {
        assert_eq!(
            parse_conf("BAD-NAME DEFAULT=x\nA  JUNK DEFAULT=\"a b\"\n"),
            [Setting {
                name: "A".into(),
                value: Some("a b".into()),
                line: 2
            }]
        );
    }
}
