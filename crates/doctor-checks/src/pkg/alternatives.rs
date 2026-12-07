//! PKG-011: the `x-terminal-emulator` or `x-www-browser` alternative leads
//! nowhere, to something that is not a program (a folder, or a file nobody
//! may execute), or to a path that is not one of its registered
//! alternatives. Which terminal or browser is chosen is never a finding.
//! Runs only when a Regolith package is installed.

use std::path::{Component, Path};

use doctor_core::dpkg::{self, ALTERNATIVES_LINKS};
use doctor_core::session::programs;
use doctor_core::{CheckError, Context, Evidence, Finding, RootFs, Severity};

use super::{BrokenAlternative, finding, is_regolith, read_status};

/// The link groups looked at, and how bad a broken one is.
const GROUPS: [(&str, Severity, &str); 2] = [
    (
        "x-terminal-emulator",
        Severity::Error,
        "Super+Enter opens no terminal",
    ),
    ("x-www-browser", Severity::Warning, "links open no browser"),
];

pub(super) fn run(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    let packages = read_status(cx)?;
    if !packages.iter().any(|p| p.is_present() && is_regolith(p)) {
        return Ok(Vec::new());
    }
    let mut findings = Vec::new();
    for (name, severity, effect) in GROUPS {
        let link = format!("{ALTERNATIVES_LINKS}/{name}");
        if !cx.fs.entry_exists(&link)? {
            continue;
        }
        let mut fix = format!(
            "Point {name} at an installed alternative with `update-alternatives --config {name}`."
        );
        let (note, message) = match cx.fs.canonical(&link)? {
            None => (
                "dangling",
                format!(
                    "the {name} alternative leads nowhere: {link} points at nothing, so {effect}"
                ),
            ),
            // A folder, or a file nobody may execute, cannot be started,
            // whether it is registered or not. (When the doctor may not
            // look, it judges nothing here.)
            Some(target)
                if programs::executable(&cx.fs, &target.to_string_lossy())? == Some(false) =>
            {
                fix = format!(
                    "Point {name} at an installed program with `update-alternatives --config {name}`; an alternative must be the program itself, not the folder it is installed in."
                );
                (
                    "not-executable",
                    format!(
                        "the {name} alternative leads to {}, which is not a program anyone may run (a folder, or a file without execute permission), so {effect}",
                        target.display()
                    ),
                )
            }
            Some(target) => {
                let Some(admin) = dpkg::read_alternatives(&cx.fs, name)? else {
                    continue;
                };
                if registered(&cx.fs, &admin, &target)? {
                    continue;
                }
                (
                    "unregistered",
                    format!(
                        "the {name} alternative leads to {}, which is not one of its registered alternatives",
                        target.display()
                    ),
                )
            }
        };
        findings.push(finding(
            BrokenAlternative::ID,
            BrokenAlternative::FIX_CLASS,
            severity,
            message,
            vec![Evidence::file(&link).with_note(note)],
            fix,
        ));
    }
    Ok(findings)
}

/// Whether `target` (where the link resolves) is where one of the
/// registered alternatives resolves, or is literally one of them.
fn registered(fs: &RootFs, admin: &dpkg::Alternatives, target: &Path) -> Result<bool, CheckError> {
    for choice in &admin.choices {
        let path = Path::new(&choice.path);
        if path == target {
            return Ok(true);
        }
        let checkable = path.is_absolute() && !path.components().any(|c| c == Component::ParentDir);
        if checkable && fs.canonical(path)?.as_deref() == Some(target) {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use doctor_core::Severity::{Error, Warning};

    use super::super::testing::{dpkg, installed, tuples};
    use super::*;
    use crate::apt::testing::Tree;

    const ADMIN: &str = "auto\n/usr/bin/x-terminal-emulator\nx-terminal-emulator.1.gz\n/usr/share/man/man1/x-terminal-emulator.1.gz\n\n/usr/bin/ptyxis\n40\n/usr/share/man/man1/ptyxis.1.gz\n/usr/bin/foot\n20\n\n\n";

    fn tree(regolith: bool) -> Tree {
        let version = if regolith {
            "4.11.0-1regolith-resolute"
        } else {
            "1.0"
        };
        let tree = Tree::new();
        tree.file(
            "/var/lib/dpkg/status",
            [dpkg(), installed("regolith-desktop", version, &[])].concat(),
        )
        .file("/var/lib/dpkg/alternatives/x-terminal-emulator", ADMIN)
        .file("/usr/bin/ptyxis", "")
        .file("/usr/bin/foot", "")
        .file("/usr/bin/other-term", "");
        for program in ["/usr/bin/ptyxis", "/usr/bin/foot", "/usr/bin/other-term"] {
            runnable(&tree, program);
        }
        tree
    }

    fn runnable(tree: &Tree, path: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(tree.host(path), std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn notes(tree: &Tree) -> Vec<(Severity, String, Option<String>)> {
        tuples(&tree.run(BrokenAlternative))
            .into_iter()
            .map(|(severity, path, _, _, note)| (severity, path, note))
            .collect()
    }

    #[test]
    fn any_registered_choice_is_fine() {
        let tree = tree(true);
        tree.link("/etc/alternatives/x-terminal-emulator", "/usr/bin/foot")
            .link("/bin", "usr/bin")
            .link("/etc/alternatives/x-www-browser", "/bin/foot");
        assert!(notes(&tree).is_empty());
        let tree = self::tree(true);
        tree.link("/etc/alternatives/x-terminal-emulator", "/bin/ptyxis")
            .link("/bin", "usr/bin");
        assert!(notes(&tree).is_empty());
    }

    #[test]
    fn dangling_and_unregistered_links() {
        let tree = tree(true);
        tree.link(
            "/etc/alternatives/x-terminal-emulator",
            "/usr/bin/other-term",
        )
        .link("/etc/alternatives/x-www-browser", "/usr/bin/firefox");
        let terminal = "/etc/alternatives/x-terminal-emulator".to_owned();
        let browser = "/etc/alternatives/x-www-browser".to_owned();
        assert_eq!(
            notes(&tree),
            [
                (Warning, browser, Some("dangling".into())),
                (Error, terminal, Some("unregistered".into())),
            ]
        );
    }

    #[test]
    fn a_registered_folder_or_a_file_nobody_may_run() {
        // A terminal installed in the home with its own installer, its
        // folder registered by hand as an alternative.
        let admin = "manual\n/usr/bin/x-terminal-emulator\n\n/usr/bin/foot\n20\n/home/u/.local/kitty.app\n50\n\n";
        let tree = tree(true);
        tree.file("/var/lib/dpkg/alternatives/x-terminal-emulator", admin)
            .file("/home/u/.local/kitty.app/bin/kitty", "")
            .link(
                "/etc/alternatives/x-terminal-emulator",
                "/home/u/.local/kitty.app",
            );
        runnable(&tree, "/home/u/.local/kitty.app/bin/kitty");
        let terminal = "/etc/alternatives/x-terminal-emulator".to_owned();
        assert_eq!(
            notes(&tree),
            [(Error, terminal.clone(), Some("not-executable".into()))]
        );
        let found = tree.run(BrokenAlternative);
        assert!(
            found[0].message.contains("/home/u/.local/kitty.app"),
            "{found:?}"
        );
        assert!(
            found[0].fixes[0].summary.contains("not the folder"),
            "{found:?}"
        );

        // A registered file nobody may execute.
        let tree = self::tree(true);
        tree.file("/usr/bin/ptyxis", "#!/bin/sh\n")
            .link("/etc/alternatives/x-terminal-emulator", "/usr/bin/ptyxis");
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o644);
        std::fs::set_permissions(tree.host("/usr/bin/ptyxis"), mode).unwrap();
        assert_eq!(
            notes(&tree),
            [(Error, terminal.clone(), Some("not-executable".into()))]
        );

        // A folder that is not registered either: one finding, about the folder.
        let tree = self::tree(true);
        tree.file("/opt/term/bin/term", "")
            .link("/etc/alternatives/x-terminal-emulator", "/opt/term");
        assert_eq!(
            notes(&tree),
            [(Error, terminal, Some("not-executable".into()))]
        );
    }

    #[test]
    fn nothing_without_a_regolith_package_or_a_link() {
        let tree = tree(false);
        tree.link("/etc/alternatives/x-terminal-emulator", "/nowhere");
        assert!(notes(&tree).is_empty());
        let tree = self::tree(true);
        assert!(notes(&tree).is_empty());
    }

    #[test]
    fn a_registered_path_matches_as_written_or_where_it_leads() {
        let tree = tree(true);
        tree.link("/bin", "usr/bin");
        let cx = tree.context();
        let admin = dpkg::Alternatives::parse(ADMIN).unwrap();
        assert!(registered(&cx.fs, &admin, Path::new("/usr/bin/foot")).unwrap());
        assert!(!registered(&cx.fs, &admin, Path::new("/usr/bin/other-term")).unwrap());
        // A choice registered through a link matches where the link leads.
        let linked = ADMIN.replace("/usr/bin/foot\n", "/bin/foot\n");
        let admin = dpkg::Alternatives::parse(&linked).unwrap();
        assert!(registered(&cx.fs, &admin, Path::new("/usr/bin/foot")).unwrap());
    }
}
