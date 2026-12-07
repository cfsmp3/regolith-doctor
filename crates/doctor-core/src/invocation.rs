//! What the doctor's programs share about how they are invoked: which
//! home a run inspects, and the commands they print for the user to run.
//!
//! `regolith-doctor` and `regolith-doctor-gtk` take the same `--root` and
//! `--home` options; these functions make them mean the same thing in
//! both, and make both print the same `sudo` command for a fix that needs
//! root's rights.

use std::path::{Component, Path, PathBuf};

use crate::id::CheckId;

/// Whether `root` is the running system's root `/`, the only root whose
/// session can be asked and whose `$HOME` applies.
pub fn is_live_root(root: &Path) -> bool {
    std::fs::canonicalize(root).is_ok_and(|r| r == Path::new("/"))
}

/// The user's home directory as a path inside the root: `given` (the
/// `--home` option), or the process's own `$HOME` when the root is the
/// running system's (`live`); otherwise there is none. `.` and `..` are
/// resolved lexically, and a relative `given` is taken from the root.
pub fn home(given: Option<&Path>, live: bool) -> Option<PathBuf> {
    let env_home = std::env::var_os("HOME").filter(|_| live);
    resolve_home(given, env_home.map(PathBuf::from))
}

/// [`home`], with `env_home` standing for the process's `$HOME` on a live
/// root.
fn resolve_home(given: Option<&Path>, env_home: Option<PathBuf>) -> Option<PathBuf> {
    let given = match given {
        Some(home) => home.to_owned(),
        None => {
            let home = env_home?;
            if !home.is_absolute() {
                return None;
            }
            home
        }
    };
    let mut normal = PathBuf::from("/");
    for component in Path::new("/").join(given).components() {
        match component {
            Component::Normal(part) => normal.push(part),
            Component::ParentDir => {
                normal.pop();
            }
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    Some(normal)
}

/// The `--root` option of a printed `regolith-doctor` command, with its
/// leading space: empty for the root `/`, otherwise ` --root DIR` with the
/// directory quoted for a POSIX shell.
pub fn root_option(root: &str) -> String {
    if root == "/" {
        String::new()
    } else {
        format!(" --root {}", shell_quote(root))
    }
}

/// The command that applies a check's fixes with root's rights, printed
/// for each fix skipped for want of rights.
pub fn sudo_fix_command(root: &str, id: CheckId) -> String {
    format!("sudo regolith-doctor{} fix --id {id}", root_option(root))
}

/// A word for a POSIX shell: as it is when it holds only characters that
/// need no quoting, otherwise in single quotes.
pub fn shell_quote(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+=:@,".contains(c);
    if !text.is_empty() && text.chars().all(plain) {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::Area;

    #[test]
    fn the_home_is_resolved_lexically_inside_the_root() {
        assert_eq!(
            home(Some(Path::new("home/./user/../user/")), false),
            Some(PathBuf::from("/home/user"))
        );
        assert_eq!(
            home(Some(Path::new("/../../home/user")), true),
            Some(PathBuf::from("/home/user"))
        );
        assert_eq!(home(None, false), None);
        // On the running system the process's own `$HOME`, which must be
        // absolute.
        let process = std::env::var_os("HOME").map(PathBuf::from);
        assert_eq!(home(None, true), resolve_home(None, process));
        assert_eq!(
            resolve_home(None, Some(PathBuf::from("/home/u/../v"))),
            Some(PathBuf::from("/home/v"))
        );
        assert_eq!(resolve_home(None, Some(PathBuf::from("home/u"))), None);
        assert_eq!(resolve_home(None, None), None);
    }

    #[test]
    fn only_the_running_system_is_a_live_root() {
        assert!(is_live_root(Path::new("/")));
        assert!(is_live_root(Path::new("/usr/..")));
        assert!(!is_live_root(Path::new(env!("CARGO_MANIFEST_DIR"))));
        assert!(!is_live_root(Path::new("/nonexistent/root")));
    }

    #[test]
    fn the_sudo_command_names_another_root_quoted() {
        let id = CheckId::new(Area::Apt, 2);
        assert_eq!(
            sudo_fix_command("/", id),
            "sudo regolith-doctor fix --id APT-002"
        );
        assert_eq!(
            sudo_fix_command("/srv/tree", id),
            "sudo regolith-doctor --root /srv/tree fix --id APT-002"
        );
        assert_eq!(
            sudo_fix_command("/srv/it's here", id),
            "sudo regolith-doctor --root '/srv/it'\\''s here' fix --id APT-002"
        );
    }

    #[test]
    fn shell_words_are_quoted_only_when_needed() {
        assert_eq!(shell_quote("/srv/a-b_c.d"), "/srv/a-b_c.d");
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("$HOME"), "'$HOME'");
    }
}
