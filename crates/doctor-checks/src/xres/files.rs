//! XRES-003: resource files that nothing loads because of their name or
//! place.
//!
//! - in `~/.config/regolith3/`, a name that differs from `Xresources` only
//!   in letter case or in leading dots (`.Xresources`, `xresources`);
//! - in the home, a name that differs from `.Xresources` in letter case or
//!   by at most two edits (`.xresources`, `.Xresource`, `Xresources`),
//!   backups ending in `~` aside;
//! - `~/.Xdefaults` and `~/.Xresources-regolith` (a Regolith 1.x file);
//! - `Xresources` in `~/.config/regolith/` and `~/.config/regolith2/`.
//!
//! Only regular files count.

use doctor_core::{CheckError, Context, FileKind, Finding, FixClass, Severity};

use super::{Facts, NeverLoaded, SESSIONS, finding};
use doctor_core::Evidence;

/// Edit distance between two names, ignoring letter case.
fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.to_lowercase().chars().collect();
    let b: Vec<char> = b.to_lowercase().chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut previous = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let substitution = previous + usize::from(ca != cb);
            previous = row[j + 1];
            row[j + 1] = substitution.min(row[j] + 1).min(row[j + 1] + 1);
        }
    }
    row[b.len()]
}

pub(super) fn run(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    let Some(facts) = Facts::gather(cx)? else {
        return Ok(Vec::new());
    };
    let Some(home) = &facts.home else {
        return Ok(Vec::new());
    };
    let is_file = |path: &str| cx.fs.kind(path).ok() == Some(FileKind::File);
    let base = home.home.trim_end_matches('/');
    let user = home.user_file();
    let xresources = home.xresources();
    // (file, where its settings belong)
    let mut misplaced: Vec<(String, String)> = Vec::new();

    let regolith3 = format!("{base}/.config/regolith3");
    for name in cx.fs.read_dir(&regolith3)? {
        let path = format!("{regolith3}/{name}");
        if name != "Xresources"
            && name
                .trim_start_matches('.')
                .eq_ignore_ascii_case("Xresources")
            && is_file(&path)
        {
            misplaced.push((path, user.clone()));
        }
    }
    for name in cx.fs.read_dir(&home.home)? {
        let path = format!("{base}/{name}");
        let near =
            name != ".Xresources" && !name.ends_with('~') && distance(&name, ".Xresources") <= 2;
        let legacy = name == ".Xdefaults";
        let regolith1 = name == ".Xresources-regolith";
        if (near || legacy || regolith1) && is_file(&path) {
            let target = if regolith1 { &user } else { &xresources };
            misplaced.push((path, target.clone()));
        }
    }
    for dir in ["regolith", "regolith2"] {
        let path = format!("{base}/.config/{dir}/Xresources");
        if is_file(&path) {
            misplaced.push((path, user.clone()));
        }
    }

    let mut findings = Vec::new();
    for (path, target) in misplaced {
        let shown = home.tilde(&path);
        let to = home.tilde(&target);
        let fix = if is_file(&target) {
            format!(
                "Move the settings you want from {shown} into {to}, which exists already, and delete {shown}."
            )
        } else {
            format!("Rename {shown} to {to}.")
        };
        findings.push(finding(
            NeverLoaded::ID,
            Severity::Warning,
            SESSIONS,
            format!("{shown} is never loaded: neither session reads a file of that name"),
            Evidence::file(&path),
            FixClass::ReportOnly,
            fix,
        ));
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn near_names() {
        assert_eq!(distance(".Xresource", ".Xresources"), 1);
        assert_eq!(distance("Xresources", ".Xresources"), 1);
        assert_eq!(distance(".XRESOURCES", ".Xresources"), 0);
        assert!(distance(".Xauthority", ".Xresources") > 2);
        assert!(distance(".Xresources.d", ".Xresources") == 2);
    }
}
