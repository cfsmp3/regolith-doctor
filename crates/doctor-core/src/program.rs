//! Finding the program a command line starts, inside the root.
//!
//! The program is the command's first shell word. Shell builtins and
//! keywords are not programs. An absolute path must lead to a regular file
//! with an execute bit; a plain name is looked up in a fixed `PATH`: the
//! home's `.local/bin` (when there is a home), then `/usr/local/sbin`,
//! `/usr/local/bin`, `/usr/sbin`, `/usr/bin`, `/sbin` and `/bin`. A word
//! that is neither (a relative path, or one still holding `$` or a
//! backquote) cannot be judged from files.

use std::os::unix::fs::PermissionsExt;

use crate::rootfs::{FileKind, FsError, RootFs};

/// Splits a line into words at blanks, honouring `"` and `'` quotes (which
/// are removed) and backslash escapes inside double quotes.
pub fn split_words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_word = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' => {
                if in_word {
                    words.push(std::mem::take(&mut current));
                    in_word = false;
                }
            }
            '"' | '\'' => {
                in_word = true;
                while let Some(d) = chars.next() {
                    if d == c {
                        break;
                    }
                    if d == '\\' && c == '"' {
                        if let Some(&next) = chars.peek() {
                            if next == '"' || next == '\\' {
                                current.push(next);
                                chars.next();
                                continue;
                            }
                        }
                    }
                    current.push(d);
                }
            }
            _ => {
                in_word = true;
                current.push(c);
            }
        }
    }
    if in_word {
        words.push(current);
    }
    words
}

/// The shell builtins and keywords a command may start with.
const BUILTINS: [&str; 57] = [
    ".", ":", "[", "alias", "bg", "break", "cd", "command", "continue", "echo", "eval", "exec",
    "exit", "export", "false", "fc", "fg", "getopts", "hash", "jobs", "kill", "let", "local",
    "printf", "pwd", "read", "readonly", "return", "set", "shift", "test", "times", "trap", "true",
    "type", "ulimit", "umask", "unalias", "unset", "wait", "!", "{", "}", "case", "do", "done",
    "elif", "else", "esac", "fi", "for", "if", "in", "select", "then", "until", "while",
];

/// The fixed search path after the home's `.local/bin`.
const PATH: [&str; 6] = [
    "/usr/local/sbin",
    "/usr/local/bin",
    "/usr/sbin",
    "/usr/bin",
    "/sbin",
    "/bin",
];

/// What a command's first word leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Program {
    /// The command is empty or starts with a builtin or keyword.
    Builtin,
    /// The first word cannot be judged from files.
    Unknown,
    /// The program was found at this path (inside the root, as searched).
    Found(String),
    /// Nothing executable answers to the word.
    Missing(String),
}

/// Whether a word is one of the shell builtins and keywords a command line
/// is judged with.
pub fn is_builtin(word: &str) -> bool {
    BUILTINS.contains(&word)
}

/// Resolves the program `command` starts.
pub fn resolve(fs: &RootFs, command: &str, home: Option<&str>) -> Result<Program, FsError> {
    let Some(word) = split_words(command).into_iter().next() else {
        return Ok(Program::Builtin);
    };
    resolve_word(fs, word, home)
}

/// Resolves a program word, quotes already removed.
pub fn resolve_word(fs: &RootFs, word: String, home: Option<&str>) -> Result<Program, FsError> {
    if BUILTINS.contains(&word.as_str()) {
        return Ok(Program::Builtin);
    }
    let word = match (word.strip_prefix("~/"), home) {
        (Some(rest), Some(home)) => format!("{}/{rest}", home.trim_end_matches('/')),
        _ => word,
    };
    if word.contains(['$', '`']) || word.starts_with('~') {
        return Ok(Program::Unknown);
    }
    if word.starts_with('/') {
        return Ok(if is_executable(fs, &word)? {
            Program::Found(word)
        } else {
            Program::Missing(word)
        });
    }
    if word.contains('/') {
        return Ok(Program::Unknown);
    }
    let local = home.map(|h| format!("{}/.local/bin", h.trim_end_matches('/')));
    for dir in local.iter().map(String::as_str).chain(PATH) {
        let path = format!("{dir}/{word}");
        if is_executable(fs, &path)? {
            return Ok(Program::Found(path));
        }
    }
    Ok(Program::Missing(word))
}

/// Whether `path` leads to a regular file with an execute bit.
pub fn is_executable(fs: &RootFs, path: &str) -> Result<bool, FsError> {
    let Some(real) = fs.canonical(path)? else {
        return Ok(false);
    };
    if fs.kind(&real)? != FileKind::File {
        return Ok(false);
    }
    let host = fs.host_path(&real)?;
    Ok(std::fs::metadata(host).is_ok_and(|m| m.permissions().mode() & 0o111 != 0))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::testutil::TempTree;

    #[test]
    fn words_split_with_quotes() {
        assert_eq!(split_words("a \"b c\" 'd' e\\f"), ["a", "b c", "d", "e\\f"]);
        assert_eq!(split_words("xkb_variant ''"), ["xkb_variant", ""]);
        // Blanks around words; inside double quotes a backslash quotes `"`
        // and itself, and stays before anything else; inside single quotes
        // it is a plain character.
        assert_eq!(split_words("  a\t\tb  "), ["a", "b"]);
        assert_eq!(
            split_words(r#""a\"b" "c\\d" "e\f" 'g\'"#),
            ["a\"b", "c\\d", "e\\f", "g\\"]
        );
        assert_eq!(split_words(r#""end\"#), ["end\\"]);
    }

    #[test]
    fn programs_resolve_like_a_shell_would_find_them() {
        let tree = TempTree::new();
        tree.file("/usr/bin/tool", "")
            .file("/usr/bin/plain", "")
            .file("/home/u/.local/bin/mine", "");
        for path in ["/usr/bin/tool", "/home/u/.local/bin/mine"] {
            std::fs::set_permissions(tree.path(path), std::fs::Permissions::from_mode(0o755))
                .unwrap();
        }
        tree.link("/bin", "usr/bin");
        let fs = RootFs::new(tree.root()).unwrap();
        let home = Some("/home/u");
        let resolve = |c: &str| resolve(&fs, c, home).unwrap();
        assert_eq!(resolve("tool --x"), Program::Found("/usr/bin/tool".into()));
        assert_eq!(
            resolve("mine"),
            Program::Found("/home/u/.local/bin/mine".into())
        );
        assert_eq!(
            resolve("~/.local/bin/mine"),
            Program::Found("/home/u/.local/bin/mine".into())
        );
        assert_eq!(resolve("/bin/tool"), Program::Found("/bin/tool".into()));
        assert_eq!(resolve("plain"), Program::Missing("plain".into()));
        assert!(!is_executable(&fs, "/usr/bin").unwrap());
        assert!(!is_executable(&fs, "/usr/bin/none").unwrap());
        assert_eq!(
            resolve("/usr/bin/plain"),
            Program::Missing("/usr/bin/plain".into())
        );
        assert_eq!(resolve("command -v x"), Program::Builtin);
        assert_eq!(resolve(""), Program::Builtin);
        assert_eq!(resolve("$HOME/x"), Program::Unknown);
        assert_eq!(resolve("./x"), Program::Unknown);
        assert_eq!(
            resolve("'/usr/bin/tool' a"),
            Program::Found("/usr/bin/tool".into())
        );
    }
}
