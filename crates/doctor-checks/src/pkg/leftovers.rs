//! PKG-006: Regolith packages removed without being purged whose conffiles
//! are still on disk.
//!
//! A conffile marked `obsolete` is left out: dpkg marks it so when the
//! package stopped shipping it or another package took it over, and a purge
//! leaves it in place.

use doctor_core::{CheckError, Context, Evidence, FileKind, Finding, Severity};

use super::{LeftoverConfig, at_stanza, finding, is_regolith, of_package, read_status};

pub(super) fn run(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    let packages = read_status(cx)?;
    let mut findings = Vec::new();
    for package in packages
        .iter()
        .filter(|p| p.is_config_files() && is_regolith(p))
    {
        let mut remaining: Vec<String> = Vec::new();
        for conffile in package.conffiles() {
            if !conffile.obsolete
                && !remaining.contains(&conffile.path)
                && cx.fs.recorded_kind(&conffile.path)? != FileKind::Missing
            {
                remaining.push(conffile.path);
            }
        }
        if remaining.is_empty() {
            continue;
        }
        let loaded = remaining.iter().any(|path| loaded_by_regolith(path));
        let severity = if loaded {
            Severity::Warning
        } else {
            Severity::Info
        };
        let name = &package.name;
        let message = if loaded {
            format!(
                "{name} was removed but not purged, and its leftover configuration is still loaded by the session"
            )
        } else {
            format!("{name} was removed but not purged, and its configuration files remain")
        };
        let mut evidence = vec![at_stanza(package)];
        evidence.extend(
            remaining
                .iter()
                .map(|path| of_package(Evidence::file(path), name)),
        );
        findings.push(finding(
            LeftoverConfig::ID,
            LeftoverConfig::FIX_CLASS,
            severity,
            message,
            evidence,
            format!("Purge the leftover configuration of {name} with `apt purge {name}`."),
        ));
    }
    Ok(findings)
}

/// Whether Regolith loads a file by itself: anything below
/// `/etc/regolith/`, or an entry of an `autostart` directory below
/// `/etc/xdg/`.
fn loaded_by_regolith(path: &str) -> bool {
    if path.starts_with("/etc/regolith/") {
        return true;
    }
    path.strip_prefix("/etc/xdg/")
        .and_then(|rest| rest.rsplit_once('/'))
        .is_some_and(|(dir, _)| dir == "autostart" || dir.ends_with("/autostart"))
}

#[cfg(test)]
mod tests {
    use doctor_core::Severity::{Info, Warning};

    use super::super::testing::{dpkg, installed, stanza, tuples};
    use super::*;
    use crate::apt::testing::Tree;

    const STATUS: &str = "/var/lib/dpkg/status";
    const MD5: &str = "0123456789abcdef0123456789abcdef";

    fn removed(name: &str, version: &str, conffiles: &[&str]) -> String {
        let mut extra = vec![
            format!("Config-Version: {version}"),
            "Conffiles:".to_owned(),
        ];
        extra.extend(conffiles.iter().map(|c| format!(" {c} {MD5}")));
        let extra: Vec<&str> = extra.iter().map(String::as_str).collect();
        stanza(name, "deinstall ok config-files", "", &extra)
    }

    #[test]
    fn leftover_conffiles_by_place() {
        let tree = Tree::new();
        tree.file(
            STATUS,
            [
                dpkg(),
                removed(
                    "regolith-session-flashback",
                    "1.3.1-1-1regolith-resolute",
                    &[
                        "/etc/xdg/xdg-regolith-x11/gtk-3.0/settings.ini",
                        "/etc/xdg/xdg-regolith-x11/autostart/picom.desktop",
                    ],
                ),
                removed(
                    "regolith-other",
                    "1.0-1regolith-resolute",
                    &["/etc/other/conf"],
                ),
                removed(
                    "regolith-gone",
                    "1.0-1regolith-resolute",
                    &["/etc/regolith/gone"],
                ),
                removed("not-regolith", "1.0-1", &["/etc/regolith/x"]),
                installed(
                    "regolith-live",
                    "1.0-1regolith-resolute",
                    &["Conffiles:", " /etc/regolith/live 0"],
                ),
            ]
            .concat(),
        )
        .file("/etc/xdg/xdg-regolith-x11/gtk-3.0/settings.ini", "")
        .file("/etc/xdg/xdg-regolith-x11/autostart/picom.desktop", "")
        .file("/etc/other/conf", "")
        .file("/etc/regolith/x", "")
        .file("/etc/regolith/live", "")
        .link("/etc/regolith/gone", "/nowhere");
        let findings = tree.run(LeftoverConfig);
        assert_eq!(
            tuples(&findings),
            [
                (Info, STATUS.into(), Some(16), None, None),
                (Warning, STATUS.into(), Some(7), None, None),
            ]
        );
        let paths: Vec<(Option<&str>, Option<&str>)> = findings[0].evidence[1..]
            .iter()
            .map(|e| (e.path.as_deref(), e.package.as_deref()))
            .collect();
        assert_eq!(
            paths,
            [
                (
                    Some("/etc/xdg/xdg-regolith-x11/gtk-3.0/settings.ini"),
                    Some("regolith-session-flashback")
                ),
                (
                    Some("/etc/xdg/xdg-regolith-x11/autostart/picom.desktop"),
                    Some("regolith-session-flashback")
                ),
            ]
        );
    }

    #[test]
    fn odd_conffile_paths() {
        // A path with `..` names no packaged file; a path may hold spaces.
        let tree = Tree::new();
        tree.file(
            STATUS,
            [
                dpkg(),
                removed(
                    "regolith-climbs",
                    "1.0-1regolith-resolute",
                    &["/etc/regolith/../regolith/x"],
                ),
                removed(
                    "regolith-spaced",
                    "1.0-1regolith-resolute",
                    &["/etc/regolith/a b"],
                ),
            ]
            .concat(),
        )
        .file("/etc/regolith/x", "")
        .file("/etc/regolith/a b", "");
        let findings = tree.run(LeftoverConfig);
        assert_eq!(
            tuples(&findings),
            [(Warning, STATUS.into(), Some(15), None, None)]
        );
        assert_eq!(
            findings[0].evidence[1].path.as_deref(),
            Some("/etc/regolith/a b")
        );
    }

    #[test]
    fn obsolete_conffiles_are_not_leftovers() {
        // Another package took /etc/regolith/taken.conf over; a purge
        // leaves it alone, so only own.conf is left behind.
        let tree = Tree::new();
        let conffiles = [
            "Config-Version: 1.0-1regolith-resolute".to_owned(),
            "Conffiles:".to_owned(),
            format!(" /etc/regolith/taken.conf {MD5} obsolete"),
            format!(" /etc/other/own.conf {MD5}"),
        ];
        let conffiles: Vec<&str> = conffiles.iter().map(String::as_str).collect();
        tree.file(
            STATUS,
            [
                dpkg(),
                stanza("regolith-old", "deinstall ok config-files", "", &conffiles),
            ]
            .concat(),
        )
        .file("/etc/regolith/taken.conf", "")
        .file("/etc/other/own.conf", "");
        let findings = tree.run(LeftoverConfig);
        assert_eq!(
            tuples(&findings),
            [(Info, STATUS.into(), Some(7), None, None)]
        );
        assert_eq!(findings[0].evidence.len(), 2);
        std::fs::remove_file(tree.host("/etc/other/own.conf")).unwrap();
        assert!(tree.run(LeftoverConfig).is_empty());
    }

    #[test]
    fn places_regolith_loads() {
        assert!(loaded_by_regolith("/etc/regolith/i3/config.d/x"));
        assert!(loaded_by_regolith("/etc/xdg/autostart/a.desktop"));
        assert!(loaded_by_regolith(
            "/etc/xdg/xdg-regolith-wayland/autostart/picom.desktop"
        ));
        assert!(!loaded_by_regolith("/etc/xdg/autostart"));
        assert!(!loaded_by_regolith("/etc/xdg/autostart-x/a.desktop"));
        assert!(!loaded_by_regolith("/etc/autostart/a.desktop"));
        assert!(!loaded_by_regolith("/etc/regolith"));
    }
}
