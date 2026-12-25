//! DISP-015: the i3 workspace-return helper.
//!
//! sway puts a workspace back on its monitor when the monitor comes back;
//! i3 does not, unless `regolith-i3-workspace-memory` runs. A shipped i3
//! partial (`40_workspace-memory`) starts it, and the i3 root configuration
//! package only Recommends it. The check applies when the i3 session is
//! installed and the installed `regolith-i3-root-config` Recommends the
//! helper: its dpkg status stanza's `Recommends:` names it in an
//! alternative, or its rpm header's RECOMMENDNAME tag does. The first that
//! holds of:
//!
//! 1. `not-installed`: the helper package is not installed. On rpm, an
//!    `install_weak_deps` that the dnf main configuration turns off is
//!    named with the file and line that set it;
//! 2. `replaced` (replacement partials model only): a user i3 partial
//!    `40_workspace-memory` takes the shipped one's place, as CFG-002 finds
//!    it, and has no `exec` or `exec_always` line starting the helper;
//! 3. `not-loaded`: a user root configuration leaves shipped partials out,
//!    as CFG-004 finds it, and nothing it loads starts the helper.

use doctor_core::dpkg;
use doctor_core::fix::Proposal;
use doctor_core::installed::{PackageSystem, rpm_packages};
use doctor_core::wm::partials::Folder;
use doctor_core::wm::{Model, Role};
use doctor_core::{CheckError, Evidence, FixClass, RootFs, Session, Severity};

use super::is_home;
use crate::desktop::{Desktop, at, finding};
use crate::display::WorkspaceMemory;

/// The helper.
const HELPER: &str = "regolith-i3-workspace-memory";

/// The package whose Recommends names it.
const ROOT_CONFIG: &str = "regolith-i3-root-config";

/// The name of the shipped partial that starts it.
const SLOT: &str = "40_workspace-memory";

/// dpkg's status file.
const STATUS: &str = "/var/lib/dpkg/status";

/// rpm's database when [`doctor_core::rpmdb::locate`] names none.
const RPMDB: &str = "/usr/lib/sysimage/rpm/rpmdb.sqlite";

/// The packaged i3 root configuration.
const PACKAGED_ROOT: &str = "/etc/regolith/i3/config";

/// Where the Recommends was read.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Listed {
    /// dpkg's status, at the `Recommends:` line when it is found.
    Dpkg(Option<u32>),
    /// rpm's database.
    Rpm(String),
}

impl Listed {
    fn evidence(&self, note: &str) -> Evidence {
        match self {
            Self::Dpkg(line) => at(STATUS, *line, note),
            Self::Rpm(database) => at(database, None, note),
        }
    }
}

/// The 1-based line of a field of the stanza that starts at `start`.
fn field_line(text: &str, start: u32, field: &str) -> Option<u32> {
    let skip = usize::try_from(start.checked_sub(1)?).ok()?;
    for (number, line) in (start..).zip(text.lines().skip(skip)) {
        if number > start && line.trim().is_empty() {
            return None;
        }
        if line
            .split_once(':')
            .is_some_and(|(name, _)| name.eq_ignore_ascii_case(field))
        {
            return Some(number);
        }
    }
    None
}

/// Where the installed root configuration package Recommends the helper,
/// if it does.
fn listed(fs: &RootFs) -> Result<Option<Listed>, CheckError> {
    match PackageSystem::of(fs)? {
        PackageSystem::Dpkg => {
            let Some(text) = fs.read_to_string(STATUS)? else {
                return Ok(None);
            };
            let packages = dpkg::parse_status(&text);
            let found = packages.iter().find(|p| {
                p.name == ROOT_CONFIG
                    && p.is_installed()
                    && p.relations("Recommends")
                        .iter()
                        .any(|group| group.iter().any(|alt| alt.name == HELPER))
            });
            Ok(found.map(|p| Listed::Dpkg(field_line(&text, p.line, "Recommends"))))
        }
        PackageSystem::Rpm => {
            let Some(packages) = rpm_packages(fs)? else {
                return Ok(None);
            };
            let recommends = packages.iter().any(|p| {
                p.name == ROOT_CONFIG
                    && p.recommends
                        .iter()
                        .any(|r| crate::pkg::features::recommends_package(r, HELPER))
            });
            if !recommends {
                return Ok(None);
            }
            let database = doctor_core::rpmdb::locate(fs)?.unwrap_or(RPMDB);
            Ok(Some(Listed::Rpm(database.to_owned())))
        }
    }
}

/// DISP-015.
pub(crate) fn workspace_memory(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    if !desktop.installed(Session::I3) {
        return Ok(Vec::new());
    }
    let fs = &desktop.cx.fs;
    let Some(listed) = listed(fs)? else {
        return Ok(Vec::new());
    };
    let sessions = [Session::I3];
    if !desktop.has_package(HELPER)? {
        let command = match &listed {
            Listed::Dpkg(_) => "apt",
            Listed::Rpm(_) => "dnf",
        };
        let install = format!("{command} install {HELPER}");
        let mut evidence = vec![listed.evidence("not-installed")];
        let mut weak = String::new();
        if matches!(listed, Listed::Rpm(_)) {
            if let Some((false, line)) = crate::dnf::model::install_weak_deps(fs)? {
                weak = format!(
                    "; install_weak_deps=False ({}:{}) keeps dnf from installing Recommended packages on its own, so the helper is installed only by name",
                    line.path, line.line
                );
                evidence.push(at(
                    &line.path,
                    Some(line.line),
                    "install_weak_deps=False: dnf leaves Recommended packages out",
                ));
            }
        }
        let message = format!(
            "{ROOT_CONFIG} recommends {HELPER}, which is not installed: i3 does not put a workspace back on its monitor when the monitor comes back (sway does by itself){weak} (not-installed)"
        );
        return Ok(vec![Proposal::manual(finding(
            WorkspaceMemory::ID,
            Severity::Warning,
            FixClass::ReportOnly,
            &sessions,
            message,
            evidence,
            format!("Install the helper: `{install}`, then log in to the i3 session again."),
        ))]);
    }
    let config = desktop.wm_config(Session::I3);
    if config.root.is_none() {
        return Ok(Vec::new());
    }
    if config.model == Some(Model::Replacement) {
        // A user partial in the slot that loads and starts no helper, or
        // an empty file or `/dev/null` link there, which switches the
        // shipped partial off.
        let loaded = config.files.iter().enumerate().find_map(|(index, f)| {
            let in_slot = f.kind == Role::User
                && f.folder == Some(Folder::UserSession)
                && f.name() == SLOT
                && !f.replaces.is_empty()
                && is_home(&config, f);
            let starts = config
                .execs
                .iter()
                .any(|e| e.file == index && e.program == HELPER);
            (in_slot && !starts).then_some((&f.path, &f.replaces))
        });
        let switched_off = config
            .switch_offs
            .iter()
            .find(|s| {
                s.folder == Folder::UserSession
                    && s.path.rsplit('/').next() == Some(SLOT)
                    && !s.replaces.is_empty()
            })
            .map(|s| (&s.path, &s.replaces));
        if let Some((path, replaces)) = loaded.or(switched_off) {
            let mut evidence = vec![at(path, None, "replaced")];
            evidence.extend(replaces.iter().map(|shipped| {
                Evidence::file(shipped.clone())
                    .with_note("the shipped partial that starts the helper")
            }));
            evidence.push(listed.evidence("the root configuration package recommends the helper"));
            let message = format!(
                "{path} takes the place of the shipped partial {} (as CFG-002 finds it) and starts no {HELPER}, so i3 does not put a workspace back on its monitor when the monitor comes back (replaced)",
                replaces.join(" and ")
            );
            return Ok(vec![Proposal::manual(finding(
                WorkspaceMemory::ID,
                Severity::Warning,
                FixClass::ReportOnly,
                &sessions,
                message,
                evidence,
                format!(
                    "Add `exec --no-startup-id {HELPER}` to {path}, or remove the file so that the shipped partial loads again."
                ),
            ))]);
        }
    }
    if let Some(root) = config
        .root
        .as_ref()
        .filter(|r| r.user && r.path != PACKAGED_ROOT)
    {
        let packaged = desktop.world().config_from(fs, Session::I3, PACKAGED_ROOT);
        let dropped = packaged.files.iter().any(|f| {
            f.kind == Role::Shipped && !config.files.iter().any(|read| read.path == f.path)
        });
        let starts = config.execs.iter().any(|e| e.program == HELPER);
        if dropped && !starts {
            let message = format!(
                "the user root configuration {} leaves out shipped partials (as CFG-004 finds it) and nothing it loads starts {HELPER}, so i3 does not put a workspace back on its monitor when the monitor comes back (not-loaded)",
                root.path
            );
            return Ok(vec![Proposal::manual(finding(
                WorkspaceMemory::ID,
                Severity::Warning,
                FixClass::ReportOnly,
                &sessions,
                message,
                vec![
                    at(&root.path, None, "not-loaded"),
                    listed.evidence("the root configuration package recommends the helper"),
                ],
                format!(
                    "Add `exec --no-startup-id {HELPER}` to {}, or include the shipped partial folders from it.",
                    root.path
                ),
            ))]);
        }
    }
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recommendation_evidence_stays_inside_its_package_stanza() {
        let text = "Package: status-panel\nRecommends: icon-theme\n\nPackage: regolith-i3-root-config\nVersion: 1\nrecommends: workspace-restorer\n\nPackage: output-layout\n";
        assert_eq!(field_line(text, 4, "Recommends"), Some(6));
        assert_eq!(field_line(text, 8, "Recommends"), None);
        assert_eq!(field_line(text, 1, "Recommends"), Some(2));
        assert_eq!(field_line(text, 1, "Version"), None);
        assert_eq!(field_line(text, 0, "Recommends"), None);
    }

    mod check {
        use doctor_core::testutil::TempTree;
        use doctor_core::{Check, Context, RootFs};

        use crate::display::WorkspaceMemory;

        const HOME: &str = "/home/user";
        const PARTIAL: &str = "/home/user/.config/regolith3/i3/config.d/40_workspace-memory";

        fn tree(helper: bool, replacement: bool) -> TempTree {
            let t = TempTree::new();
            let mut packages = vec!["regolith-session-flashback"];
            if helper {
                packages.push("regolith-i3-workspace-memory");
            }
            let mut status: String = packages
                .iter()
                .map(|p| format!("Package: {p}\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n"))
                .collect();
            status.push_str("Package: regolith-i3-root-config\nStatus: install ok installed\nVersion: 1\nRecommends: other | regolith-i3-workspace-memory\n\n");
            let root = if replacement {
                "include $(/usr/bin/regolith-wm-partials i3)\n"
            } else {
                "include /usr/share/regolith/i3/config.d/*\ninclude ~/.config/regolith3/i3/config.d/*\n"
            };
            t.file("/var/lib/dpkg/status", status)
                .file(
                    "/usr/share/xsessions/regolith-x11.desktop",
                    "[Desktop Entry]\nName=Regolith (i3)\n",
                )
                .file(
                    "/usr/share/wayland-sessions/regolith-wayland.desktop",
                    "[Desktop Entry]\nName=Regolith (sway)\n",
                )
                .file("/etc/regolith/i3/config", root)
                .file(
                    "/usr/share/regolith/i3/config.d/40_workspace-memory",
                    "exec --no-startup-id regolith-i3-workspace-memory\n",
                )
                .dir(HOME);
            t
        }

        fn kinds(t: &TempTree) -> Vec<String> {
            let mut cx = Context::new(RootFs::new(t.root()).unwrap());
            cx.home = Some(HOME.into());
            WorkspaceMemory
                .run(&cx)
                .unwrap()
                .into_iter()
                .map(|f| {
                    let first = &f.evidence[0];
                    format!(
                        "{}:{} {}",
                        first.path.clone().unwrap_or_default(),
                        first.line.unwrap_or_default(),
                        first.note.clone().unwrap_or_default()
                    )
                })
                .collect()
        }

        #[test]
        fn absent_workspace_memory_cites_its_debian_recommendation() {
            assert_eq!(
                kinds(&tree(false, false)),
                ["/var/lib/dpkg/status:9 not-installed"]
            );
            assert!(kinds(&tree(true, false)).is_empty());
        }

        #[test]
        fn missing_rpm_database_or_i3_configuration_leaves_workspace_memory_quiet() {
            let t = tree(true, false);
            std::fs::remove_file(t.path("/etc/regolith/i3/config")).unwrap();
            assert!(kinds(&t).is_empty());
            t.file("/etc/os-release", "ID=fedora\n");
            assert!(kinds(&t).is_empty());
        }

        #[test]
        fn the_replacement_slot_must_start_workspace_memory_itself() {
            let t = tree(true, true);
            t.file(PARTIAL, "");
            assert_eq!(kinds(&t), [format!("{PARTIAL}:0 replaced")]);
            t.file(PARTIAL, " # Local workspace setup\n");
            assert_eq!(kinds(&t), [format!("{PARTIAL}:0 replaced")]);
            t.file(
                PARTIAL,
                "exec_always --no-startup-id regolith-i3-workspace-memory\n",
            );
            assert!(kinds(&t).is_empty());
            let t = tree(true, true);
            t.link(PARTIAL, "/dev/null");
            assert_eq!(kinds(&t), [format!("{PARTIAL}:0 replaced")]);
            // Both files run when the root includes the two directories separately.
            let t = tree(true, false);
            t.file(PARTIAL, " # Local workspace setup\n");
            assert!(kinds(&t).is_empty());
        }

        #[test]
        fn a_user_root_can_start_workspace_memory_directly() {
            let t = tree(true, false);
            t.file(
                "/home/user/.config/regolith3/i3/config",
                "floating_modifier Mod4\n",
            );
            assert_eq!(
                kinds(&t),
                ["/home/user/.config/regolith3/i3/config:0 not-loaded"]
            );
            t.file(
                "/home/user/.config/regolith3/i3/config",
                "exec --no-startup-id regolith-i3-workspace-memory\n",
            );
            assert!(kinds(&t).is_empty());
        }
    }
}
