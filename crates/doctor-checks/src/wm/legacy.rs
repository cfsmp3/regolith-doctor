//! CFG-003: configuration of an older Regolith major that nothing reads.
//!
//! Regolith 2 read the user's i3 partials from
//! `~/.config/regolith2/i3/config.d`, and a user root configuration from
//! `~/.config/regolith2/i3/config`; Regolith 1.x read
//! `~/.config/regolith/i3/config`, and the 2019 packages
//! `~/.config/i3-regolith/config` and a versioned `config-<version>` next to
//! it. Regolith 3 reads none of them. Every older major was X11 only, so the
//! check judges the i3 session. Older resource files are XRES-003's.
//!
//! A Regolith 2 partial can be carried over as it is: the fix creates a
//! partial of the same name in `~/.config/regolith3/i3/config.d` with the
//! old bytes, `i3-wm.` renamed to `wm.` on the lines CFG-007's rename
//! changes, and leaves the old file where it is. A whole root
//! configuration copied into 3.x would hide the shipped partials (CFG-004),
//! so those are left to the user.

use doctor_core::fix::{Edit, FileEdit, Proposal};
use doctor_core::wm::partials::leftover_name;
use doctor_core::wm::{Config, Wm};
use doctor_core::{Context, Evidence, FileKind, Finding, FixClass, RootFs, Session, Severity};

use super::{Facts, OldMajor, names, proposal};

/// The folder of the user's Regolith 2 i3 partials, relative to the home.
const PARTIALS_2: &str = ".config/regolith2/i3/config.d";

/// The root configurations of older majors, relative to the home, with the
/// release that read each.
const ROOTS: [(&str, &str); 3] = [
    (".config/regolith2/i3/config", "Regolith 2"),
    (".config/regolith/i3/config", "Regolith 1.x"),
    (".config/i3-regolith/config", "the 2019 Regolith packages"),
];

/// The folder holding the 2019 packages' versioned root configurations
/// (`config-<version>`), relative to the home.
const VERSIONED: &str = ".config/i3-regolith";

/// Whether a path is a regular file itself, not a link.
fn plain_file(fs: &RootFs, path: &str) -> bool {
    !fs.is_link(path).unwrap_or(true) && fs.kind(path).ok() == Some(FileKind::File)
}

/// Whether a path is a regular file, or a link to one.
fn file_or_link_to_one(fs: &RootFs, path: &str) -> bool {
    fs.kind(path).ok() == Some(FileKind::File)
}

/// One leftover of an older major.
struct Leftover {
    /// The file, as a path inside the root.
    path: String,
    /// Its name, for a Regolith 2 partial; `None` for a root
    /// configuration.
    partial: Option<String>,
    /// The release that read it.
    release: &'static str,
}

/// The leftovers of a home, in path order.
fn leftovers(fs: &RootFs, home: &str) -> Vec<Leftover> {
    let base = home.trim_end_matches('/');
    let at = |rel: &str| format!("{base}/{rel}");
    let mut found = Vec::new();
    let folder = at(PARTIALS_2);
    let mut names = fs.read_dir(&folder).unwrap_or_default();
    names.sort();
    for name in names {
        let path = format!("{folder}/{name}");
        if name.starts_with('.') || leftover_name(&name) || !plain_file(fs, &path) {
            continue;
        }
        // A partial of the same name in a Regolith 3 folder: carried over.
        let carried = [
            ".config/regolith3/i3/config.d",
            ".config/regolith3/common-wm/config.d",
        ]
        .iter()
        .any(|dir| file_or_link_to_one(fs, &format!("{}/{name}", at(dir))));
        if !carried {
            found.push(Leftover {
                path,
                partial: Some(name),
                release: "Regolith 2",
            });
        }
    }
    for (rel, release) in ROOTS {
        let path = at(rel);
        if plain_file(fs, &path) {
            found.push(Leftover {
                path,
                partial: None,
                release,
            });
        }
    }
    let versioned = at(VERSIONED);
    let mut names = fs.read_dir(&versioned).unwrap_or_default();
    names.sort();
    for name in names {
        let path = format!("{versioned}/{name}");
        if name.starts_with("config-") && plain_file(fs, &path) {
            found.push(Leftover {
                path,
                partial: None,
                release: "the 2019 Regolith packages",
            });
        }
    }
    found.sort_by(|a, b| a.path.cmp(&b.path));
    found
}

/// The user's i3 root configuration, when the session loads one: the
/// migrated partials reach i3 only through its include lines.
fn user_root(config: &Config) -> Option<&str> {
    config
        .root
        .as_ref()
        .filter(|r| r.user)
        .map(|r| r.path.as_str())
}

pub(super) fn old_major(cx: &Context, facts: &Facts) -> Vec<Proposal> {
    let (Some(config), Some(home)) = (facts.config(Session::I3), facts.world.home()) else {
        return Vec::new();
    };
    let mut proposals = Vec::new();
    for item in leftovers(&cx.fs, &home.home) {
        let shown = home.tilde(&item.path);
        let Some(name) = &item.partial else {
            let finding = Finding::new(
                OldMajor::ID,
                Severity::Warning,
                format!(
                    "{shown} is the root configuration {} read, and Regolith 3 never reads it: the i3 session loads /etc/regolith/i3/config, or ~/.config/regolith3/i3/config when it exists, with the partials of ~/.config/regolith3/i3/config.d and ~/.config/regolith3/common-wm/config.d; the lines of this file that are still wanted belong in partials there",
                    item.release
                ),
            )
            .with_sessions(&[Session::I3])
            .with_evidence(Evidence::file(item.path.clone()))
            .with_fix(
                FixClass::ReportOnly,
                "Move the lines you still want into partials in ~/.config/regolith3/i3/config.d (or ~/.config/regolith3/common-wm/config.d for both sessions), renaming i3-wm. to wm., rather than copying the whole file: a full root configuration in Regolith 3 leaves out the shipped partials. Then remove the old file.",
            );
            proposals.push(Proposal::manual(finding));
            continue;
        };
        let Some(to) = facts.world.user_path(&format!("i3/config.d/{name}")) else {
            continue;
        };
        let through = match user_root(config) {
            Some(root) => format!(
                "; your own root configuration {} must include that folder for it to load",
                home.tilde(root)
            ),
            None => String::new(),
        };
        let finding = Finding::new(
            OldMajor::ID,
            Severity::Warning,
            format!(
                "{shown} is a Regolith 2 partial, and Regolith 3 never reads it: the i3 session loads the user's partials from ~/.config/regolith3/i3/config.d, and those for both sessions from ~/.config/regolith3/common-wm/config.d{through}"
            ),
        )
        .with_sessions(&[Session::I3])
        .with_evidence(Evidence::file(item.path.clone()));
        let bytes = cx.fs.read(&item.path).ok().flatten();
        let Some(bytes) = bytes else {
            proposals.push(Proposal::manual(finding.with_fix(
                FixClass::ReportOnly,
                format!("Copy it to {}, renaming i3-wm. to wm.", home.tilde(&to)),
            )));
            continue;
        };
        let finding = finding.with_fix(
            FixClass::Guided,
            format!(
                "Copy it to {}, with i3-wm. renamed to wm. on the lines that use the Regolith 2 names; the old file stays where it is.",
                home.tilde(&to)
            ),
        );
        let edit = FileEdit {
            path: to,
            edit: Edit::Create {
                bytes: names::renamed_copy(&bytes, Wm::I3),
            },
        };
        proposals.push(proposal(finding, Some(vec![edit])));
    }
    proposals
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use doctor_core::Check;
    use doctor_core::fix::Repair;
    use doctor_core::testutil::TempTree;

    use super::*;

    const HOME: &str = "/home/user";

    /// A 3.x-like tree: the sessions in `sessions` installed, each with a
    /// root configuration that includes the user folders.
    fn tree(sessions: &[&str]) -> TempTree {
        let t = TempTree::new();
        let status: String = sessions
            .iter()
            .map(|p| {
                format!(
                    "Package: {p}\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n"
                )
            })
            .collect();
        t.file("/var/lib/dpkg/status", status);
        for wm in ["i3", "sway"] {
            t.file(
                &format!("/etc/regolith/{wm}/config"),
                format!(
                    "set_from_resource $mod wm.mod Mod4\ninclude ~/.config/regolith3/common-wm/config.d/*\ninclude ~/.config/regolith3/{wm}/config.d/*\n"
                ),
            );
        }
        t.dir(HOME);
        t
    }

    const BOTH: &[&str] = &["regolith-session-flashback", "regolith-session-sway"];

    fn proposals(t: &TempTree) -> Vec<Proposal> {
        let mut cx = Context::new(RootFs::new(t.root()).unwrap());
        cx.home = Some(HOME.into());
        super::super::OldMajor.fixes(&cx).unwrap()
    }

    fn paths(found: &[Proposal]) -> Vec<String> {
        found
            .iter()
            .map(|p| p.finding.evidence[0].path.clone().unwrap())
            .collect()
    }

    const OLD: &str = "set_from_resource $i3-wm.bar.position i3-wm.bar.position top\n# i3-wm.comment stays\nbar {\n  position $i3-wm.bar.position\n  font pango:i3-wm.literal\n}\n";

    #[test]
    fn older_majors_leave_partials_and_root_configurations() {
        let t = tree(BOTH);
        let old = format!("{HOME}/.config/regolith2/i3/config.d");
        t.file(&format!("{old}/70_bar"), OLD)
            .file(&format!("{old}/.hidden"), "x\n")
            .file(&format!("{old}/keys~"), "x\n")
            .file(&format!("{old}/#keys#"), "x\n")
            .file(&format!("{old}/30_keys"), "bindsym $mod+x nop\n")
            .file(
                &format!("{HOME}/.config/regolith3/common-wm/config.d/30_keys"),
                "bindsym $mod+x nop\n",
            )
            .file(&format!("{old}/sub/inner"), "x\n")
            .link(&format!("{old}/linked"), "70_bar")
            .file(&format!("{HOME}/.config/regolith2/i3/config"), "x\n")
            .file(&format!("{HOME}/.config/regolith2/Xresources"), "x\n")
            .file(&format!("{HOME}/.config/regolith/i3/config"), "x\n")
            .file(&format!("{HOME}/.config/i3-regolith/config"), "x\n")
            .file(&format!("{HOME}/.config/i3-regolith/config-4.16-1"), "x\n")
            .file(&format!("{HOME}/.config/i3-regolith/notes"), "x\n");
        let found = proposals(&t);
        assert_eq!(
            paths(&found),
            [
                format!("{HOME}/.config/i3-regolith/config"),
                format!("{HOME}/.config/i3-regolith/config-4.16-1"),
                format!("{HOME}/.config/regolith/i3/config"),
                format!("{HOME}/.config/regolith2/i3/config"),
                format!("{old}/70_bar"),
            ]
        );
        for p in &found {
            assert_eq!(p.finding.severity, Severity::Warning);
            assert_eq!(p.finding.sessions, [Session::I3]);
            assert_eq!(p.finding.evidence.len(), 1);
            assert_eq!(p.finding.evidence[0].line, None);
        }
        // Root configurations are left to the user.
        assert!(found[..4].iter().all(|p| p.repair == Repair::None));
        // The partial is created in the Regolith 3 folder, renamed.
        let Repair::Edits(edits) = &found[4].repair else {
            panic!("{:?}", found[4].repair);
        };
        assert_eq!(
            edits[0].path,
            format!("{HOME}/.config/regolith3/i3/config.d/70_bar")
        );
        let Edit::Create { bytes } = &edits[0].edit else {
            panic!("{:?}", edits[0].edit);
        };
        assert_eq!(
            String::from_utf8_lossy(bytes),
            "set_from_resource $wm.bar.position wm.bar.position top\n# i3-wm.comment stays\nbar {\n  position $wm.bar.position\n  font pango:i3-wm.literal\n}\n"
        );
    }

    #[test]
    fn a_partial_carried_over_or_a_system_without_i3_draws_nothing() {
        let t = tree(&["regolith-session-sway"]);
        t.file(&format!("{HOME}/.config/regolith2/i3/config.d/70_bar"), OLD);
        assert!(proposals(&t).is_empty());
        let t = tree(BOTH);
        t.file(&format!("{HOME}/.config/regolith2/i3/config.d/70_bar"), OLD)
            .file(&format!("{HOME}/dots/70_bar"), "x\n")
            .link(
                &format!("{HOME}/.config/regolith3/i3/config.d/70_bar"),
                format!("{HOME}/dots/70_bar"),
            );
        assert!(proposals(&t).is_empty());
        // Without a home there is nothing to read.
        let mut cx = Context::new(RootFs::new(t.root()).unwrap());
        cx.home = None;
        assert!(super::super::OldMajor.run(&cx).unwrap().is_empty());
    }

    #[test]
    fn a_custom_root_and_unreadable_partial_get_manual_instructions() {
        let t = tree(BOTH);
        let old = format!("{HOME}/.config/regolith2/i3/config.d/70_bar");
        t.file(&old, OLD).file(
            &format!("{HOME}/.config/regolith3/i3/config"),
            "bindsym Mod4+F9 nop\n",
        );
        std::fs::set_permissions(t.path(&old), std::fs::Permissions::from_mode(0o000)).unwrap();
        let found = proposals(&t);
        assert_eq!(paths(&found), [old]);
        let partial = &found[0];
        assert!(partial.finding.message.contains(
            "your own root configuration ~/.config/regolith3/i3/config must include that folder"
        ));
        assert_eq!(partial.repair, Repair::None);
        let fix = &partial.finding.fixes[0];
        assert_eq!(fix.class, FixClass::ReportOnly);
        assert!(
            fix.summary
                .contains("Copy it to ~/.config/regolith3/i3/config.d/70_bar")
        );
    }
}
