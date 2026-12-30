//! DISP-001 and DISP-007: kanshi's monitor profiles, judged by
//! [`doctor_core::kanshi`] the way the installed kanshi reads them (sway,
//! when kanshi or regolith-displayd is installed).
//!
//! The installed kanshi is the `kanshi` package of the package database
//! (dpkg's status, or rpm's database): the upstream part of its version
//! (epoch, Debian revision or rpm release dropped), compared with each
//! release line's first version by the platform's order. A kanshi that is
//! not installed, a version that does not parse and one older than 1.2.0
//! are unknown, read as kanshi 1.9.
//!
//! DISP-001:
//! - error: the configuration, or a file it includes, is refused; a
//!   profile file directly under the profile folder's `profiles/` moves to
//!   `invalid-profiles/` there, where regolith-displayd keeps the profiles
//!   kanshi refuses;
//! - warning: an output criterion holding `<Unknown>`;
//! - warning (kanshi before 1.6): a criterion that kanshi 1.6 and later
//!   read otherwise;
//! - warning: an include reaching outside the home, or into another home
//!   below `/home`;
//! - warning: `kanshi.path` names another folder while the configuration
//!   includes nothing from it.
//!
//! DISP-007 (kanshi 1.8 and later, or unknown, on a configuration kanshi
//! accepts): warning, an output criterion that `fnmatch(3)` reads as a
//! pattern.
//!
//! A missing configuration is not reported: regolith-displayd writes it at
//! login. A configuration that is exactly the line regolith-displayd's
//! init script writes for the home is read the way it was written for, and
//! nothing is reported against it: the script rewrites it at login.
//!
//! The layout sources that compete with the session's own are judged in
//! submodules: DISP-008 to DISP-010 ([`layouts`]: a second kanshi, kanshi's
//! own file, shadowed profiles, sway `output` lines kanshi overrides),
//! DISP-011 ([`monitors`]: a `monitors.xml` GNOME Flashback refuses) and
//! DISP-012 ([`commands`]: xrandr layout commands). All five are
//! report-only.
//!
//! DISP-013 to DISP-016, which read the window manager configuration's
//! workspace and output lines, are registered here and judged in
//! [`crate::wm::outputs`] and [`crate::wm::memory`]; all four are
//! report-only.
//!
//! DISP-017 to DISP-020 ([`split`]) judge how each session divides one
//! monitor into areas: the i3 session's `xrandr --setmonitor` areas
//! against the sway session's `output … split` parts, the split lines
//! sway refuses or never applies, and the tools that cannot see the parts.
//! All four are report-only.
//!
//! DISP-021 to DISP-024 ([`scaling`]) judge display scaling chosen for one
//! session that reaches the other: a text factor derived for the X11
//! session, an `Xft.dpi` XWayland inherits, toolkit scale variables both
//! sessions read, and display scales only one session applies. All four
//! are report-only.

pub(crate) mod commands;
pub(crate) mod layouts;
pub(crate) mod monitors;
pub(crate) mod scaling;
pub(crate) mod split;

use doctor_core::dpkg::filter::has_wildcard;
use doctor_core::fix::{Edit, FileEdit, Proposal, Repair};
use doctor_core::installed::{InstalledSet, PackageSystem};
use doctor_core::kanshi::{Form, Kanshi, KanshiVersion, Reading, displayd_form, quote_words};
use doctor_core::resources::Resources;
use doctor_core::{CheckError, FileKind, FixClass, FsError, RootFs, Session, Severity};

use crate::desktop::{Desktop, at, desktop_checks, finding};

/// The configuration the session's kanshi unit reads, inside the home.
pub const CONFIG: &str = ".config/regolith3/kanshi/config";

/// The default profile folder, inside the home.
const PROFILE_FOLDER: &str = ".config/regolith3/kanshi";

const SWAY: &[Session] = &[Session::Sway];
const I3: &[Session] = &[Session::I3];
const BOTH: &[Session] = &[Session::I3, Session::Sway];

desktop_checks! {
    /// DISP-001: kanshi profiles kanshi refuses or cannot match. See
    /// `docs/checks/DISP-001.md`.
    KanshiProfiles = Disp 1, Guided, SWAY, files: true, commands: false, "Stale or broken kanshi profiles", evaluate;
    /// DISP-007: kanshi output criteria that are wildcard patterns. See
    /// `docs/checks/DISP-007.md`.
    KanshiWildcards = Disp 7, ReportOnly, SWAY, files: false, commands: false, "kanshi output criteria that are wildcard patterns", wildcards;
    /// DISP-008: a second kanshi, or kanshi's own configuration file that
    /// Regolith's kanshi never reads. See `docs/checks/DISP-008.md`.
    KanshiLaunches = Disp 8, ReportOnly, SWAY, files: false, commands: false, "A second kanshi next to Regolith's, or a kanshi configuration it never reads", layouts::launches;
    /// DISP-009: kanshi profiles an earlier profile shadows. See
    /// `docs/checks/DISP-009.md`.
    KanshiShadowed = Disp 9, ReportOnly, SWAY, files: false, commands: false, "kanshi profiles that an earlier profile shadows", layouts::shadowed;
    /// DISP-010: user sway output lines a kanshi profile overrides. See
    /// `docs/checks/DISP-010.md`.
    SwayOutputOverridden = Disp 10, ReportOnly, SWAY, files: false, commands: false, "sway output lines that a kanshi profile overrides", layouts::overridden;
    /// DISP-011: a monitors.xml GNOME Flashback refuses as a whole. See
    /// `docs/checks/DISP-011.md`.
    MonitorsRefused = Disp 11, ReportOnly, I3, files: false, commands: false, "A monitors.xml that GNOME Flashback refuses as a whole", monitors::refused;
    /// DISP-012: xrandr layout commands the session undoes or ignores. See
    /// `docs/checks/DISP-012.md`.
    XrandrLayouts = Disp 12, ReportOnly, BOTH, files: false, commands: false, "xrandr layout commands that the session undoes or ignores", commands::xrandr;
    /// DISP-013: output names only the other session's naming scheme
    /// produces. See `docs/checks/DISP-013.md`.
    ForeignOutputNames = Disp 13, ReportOnly, BOTH, files: false, commands: false, "Output names that only the other session's naming scheme produces", crate::wm::outputs::foreign_names;
    /// DISP-014: the words `primary` and `nonprimary` in output position.
    /// See `docs/checks/DISP-014.md`.
    PrimaryOutputWords = Disp 14, ReportOnly, BOTH, files: false, commands: false, "The output words primary and nonprimary resolve to no output", crate::wm::outputs::primary_words;
    /// DISP-015: the i3 workspace-return helper missing, replaced or never
    /// started. See `docs/checks/DISP-015.md`.
    WorkspaceMemory = Disp 15, ReportOnly, I3, files: false, commands: false, "The i3 helper that returns workspaces to their monitor is missing, replaced or never started", crate::wm::memory::workspace_memory;
    /// DISP-016: two assignment lines for one workspace. See
    /// `docs/checks/DISP-016.md`.
    RepeatedAssignments = Disp 16, ReportOnly, BOTH, files: false, commands: false, "Two workspace-to-output lines for one workspace", crate::wm::outputs::repeated_assignments;
    /// DISP-017: a monitor divided in one session only, or under settings
    /// that defeat the division. See `docs/checks/DISP-017.md`.
    DivisionParity = Disp 17, ReportOnly, BOTH, files: false, commands: false, "A monitor is divided in one session only, or the division is defeated", split::parity;
    /// DISP-018: `output … split` lines the installed sway refuses. See
    /// `docs/checks/DISP-018.md`.
    SplitRefused = Disp 18, ReportOnly, SWAY, files: false, commands: false, "Output split lines the installed sway refuses", split::refused;
    /// DISP-019: a split sway accepts that never takes effect. See
    /// `docs/checks/DISP-019.md`.
    SplitDormant = Disp 19, ReportOnly, SWAY, files: false, commands: false, "An accepted output split never takes effect", split::dormant;
    /// DISP-020: display tools and commands that cannot see split parts.
    /// See `docs/checks/DISP-020.md`.
    SplitClients = Disp 20, ReportOnly, SWAY, files: false, commands: false, "Display tools and commands cannot see the parts of a split output", split::clients;
    /// DISP-021: a text factor tuned for i3 enlarges sway too. See
    /// `docs/checks/DISP-021.md`.
    ScalingTextFactor = Disp 21, ReportOnly, SWAY, files: false, commands: false, "A text scaling factor derived for the X11 session enlarges sway too", scaling::text_factor;
    /// DISP-022: X11 applications in sway inherit a DPI pinned for i3. See
    /// `docs/checks/DISP-022.md`.
    ScalingDoubled = Disp 22, ReportOnly, SWAY, files: false, commands: false, "X11 applications in sway inherit an Xft.dpi pinned for the X11 session", scaling::doubled, keeps_order: true;
    /// DISP-023: toolkit scale variables both sessions read. See
    /// `docs/checks/DISP-023.md`.
    ScalingToolkit = Disp 23, ReportOnly, BOTH, files: false, commands: false, "Toolkit scale variables set where both sessions read them", scaling::toolkit;
    /// DISP-024: a display scale only one session applies. See
    /// `docs/checks/DISP-024.md`.
    ScalingOneSession = Disp 24, ReportOnly, BOTH, files: false, commands: false, "A display scale that only one session applies", scaling::one_session, keeps_order: true;
}

/// The installed kanshi, as the package database records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InstalledKanshi {
    /// The version as recorded; `None` when kanshi is not installed.
    pub recorded: Option<String>,
    /// Its release line; `None` when it is unknown.
    pub level: Option<KanshiVersion>,
}

impl InstalledKanshi {
    /// The installed `kanshi` package of `desktop`'s package database.
    pub(crate) fn of(desktop: &Desktop<'_>) -> Result<InstalledKanshi, CheckError> {
        let system = PackageSystem::of(&desktop.cx.fs)?;
        Ok(Self::in_set(system, &desktop.set()?))
    }

    pub(crate) fn in_set(system: PackageSystem, set: &InstalledSet<'_>) -> Self {
        let recorded = set
            .packages()
            .iter()
            .find(|p| !p.foreign && p.name() == "kanshi" && p.stanza.is_installed())
            .and_then(|p| p.stanza.version.clone());
        let level = recorded.as_deref().and_then(|version| match system {
            PackageSystem::Dpkg => KanshiVersion::from_debian(version),
            PackageSystem::Rpm => KanshiVersion::from_rpm(version),
        });
        InstalledKanshi { recorded, level }
    }

    /// How the installed kanshi reads: its line (1.9 when unknown) and the
    /// upstream version messages name.
    pub(crate) fn reading(&self) -> (KanshiVersion, String) {
        match (self.level, self.recorded.as_deref()) {
            (Some(level), Some(recorded)) => (level, KanshiVersion::upstream(recorded).to_owned()),
            _ => (KanshiVersion::V1_9, "unknown".to_owned()),
        }
    }
}

/// What judging the session's kanshi configuration needs, once DISP-001's
/// run gate is met: a sway session, kanshi or regolith-displayd, a home.
pub(crate) struct Setup {
    /// The home.
    pub home: String,
    /// The configuration file.
    pub config: String,
    /// The profile folder (`kanshi.path`, normalized).
    pub folder: String,
    /// The default profile folder.
    pub default_folder: String,
    /// The installed kanshi.
    pub installed: InstalledKanshi,
    /// The form of the regolith-displayd line the configuration is, when
    /// regolith-displayd is installed and it is exactly one.
    pub generated: Option<Form>,
}

impl Setup {
    /// The setup of `desktop`; `None` when the run gate is not met.
    pub(crate) fn of(desktop: &Desktop<'_>) -> Result<Option<Setup>, CheckError> {
        let Some(home) = desktop.home().map(str::to_owned) else {
            return Ok(None);
        };
        let displayd = desktop.has_package("regolith-displayd")?;
        if !desktop.installed(Session::Sway) || !(desktop.has_package("kanshi")? || displayd) {
            return Ok(None);
        }
        let config = format!("{home}/{CONFIG}");
        let (folder, default_folder) =
            kanshi_folders(&home, desktop.resources(Session::Sway), |path| {
                desktop.expand_home(path)
            });
        let generated = if displayd {
            generated_kanshi_config(&desktop.cx.fs, &config, &folder)
        } else {
            None
        };
        Ok(Some(Setup {
            installed: InstalledKanshi::of(desktop)?,
            home,
            config,
            folder,
            default_folder,
            generated,
        }))
    }

    /// The configuration read by kanshi of `version`, named `shown`;
    /// `None` when there is none.
    pub(crate) fn read(
        &self,
        fs: &RootFs,
        version: KanshiVersion,
        shown: &str,
    ) -> Result<Option<Kanshi>, FsError> {
        let reading = Reading {
            version,
            shown: shown.to_owned(),
            generated: self.generated,
        };
        Kanshi::read(fs, &self.config, Some(&self.home), &reading)
    }

    /// The configuration read by the installed kanshi.
    pub(crate) fn read_installed(&self, fs: &RootFs) -> Result<Option<Kanshi>, FsError> {
        let (version, shown) = self.installed.reading();
        self.read(fs, version, &shown)
    }
}

/// The selected and default profile folders of Regolith's kanshi unit.
pub(crate) fn kanshi_folders(
    home: &str,
    resources: &Resources,
    expand: impl FnOnce(&str) -> String,
) -> (String, String) {
    let default = format!("{home}/{PROFILE_FOLDER}");
    let configured = resources.value_or("kanshi.path", &default);
    (normalize(&expand(configured)), default)
}

/// Recognize the include line displayd generated for this folder.
pub(crate) fn generated_kanshi_config(fs: &RootFs, config: &str, folder: &str) -> Option<Form> {
    let bytes = fs.read(config).ok()??;
    displayd_form(&bytes, format!("{folder}/profiles").as_bytes())
}

/// A path with `.` and `..` components and repeated slashes removed.
fn normalize(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    format!("/{}", parts.join("/"))
}

fn within(path: &str, folder: &str) -> bool {
    let folder = folder.trim_end_matches('/');
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.starts_with('/'))
}

fn evaluate(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    let Some(setup) = Setup::of(desktop)? else {
        return Ok(Vec::new());
    };
    let fs = &desktop.cx.fs;
    let Some(kanshi) = setup.read_installed(fs)? else {
        return Ok(Vec::new());
    };
    let Setup {
        home,
        folder,
        default_folder,
        ..
    } = &setup;
    let (home, folder, default_folder) = (home.as_str(), folder.as_str(), default_folder.as_str());
    let profiles = format!("{folder}/profiles");
    let mut out = Vec::new();

    for refusal in &kanshi.refusals {
        let name = refusal
            .path
            .strip_prefix(&format!("{profiles}/"))
            .filter(|name| !name.contains('/'));
        let movable = name.is_some()
            && fs.kind(&refusal.path)? == FileKind::File
            && desktop.in_home(&refusal.path)
            && desktop.in_home(folder);
        let (repair, fix) = match name.filter(|_| movable) {
            Some(name) => {
                let to = format!("{folder}/invalid-profiles/{name}");
                (
                    Repair::Edits(vec![FileEdit {
                        path: refusal.path.clone(),
                        edit: Edit::Move { to: to.clone() },
                    }]),
                    format!(
                        "Move the profile to {to}, where regolith-displayd keeps refused profiles, and correct it there."
                    ),
                )
            }
            None => (
                Repair::None,
                "Correct the line; kanshi reads nothing until every file is accepted.".to_owned(),
            ),
        };
        let mut evidence = vec![at(&refusal.path, refusal.line, refusal.message.clone())];
        if refusal.path != kanshi.config {
            evidence.push(at(&kanshi.config, None, "the configuration kanshi reads"));
        }
        out.push(Proposal {
            finding: finding(
                KanshiProfiles::ID,
                Severity::Error,
                FixClass::Guided,
                SWAY,
                format!(
                    "kanshi refuses {}: {}; no monitor is arranged until it is corrected",
                    refusal.path, refusal.message
                ),
                evidence,
                fix,
            ),
            repair,
        });
    }

    for criterion in kanshi
        .criteria
        .iter()
        .filter(|c| c.name.contains("<Unknown>"))
    {
        let scope = match &criterion.profile {
            Some(profile) => format!("profile {profile}"),
            None => "a global output".to_owned(),
        };
        out.push(Proposal::manual(finding(
            KanshiProfiles::ID,
            Severity::Warning,
            FixClass::Guided,
            SWAY,
            format!(
                "The output \"{}\" of {scope} names an unidentified monitor, which never matches a connected screen",
                criterion.name
            ),
            vec![at(&criterion.path, Some(criterion.line), format!("output \"{}\"", criterion.name))],
            "Use the connector name (such as eDP-1) or the make, model and serial the compositor reports.",
        )));
    }

    let (_, shown) = setup.installed.reading();
    for differing in &kanshi.differing {
        let message = format!(
            "The output {} of profile '{}' is what the installed kanshi {shown} looks for; kanshi 1.6 and later read the criterion as {}",
            quote_words(&[&differing.legacy]),
            differing.profile,
            quote_words(&[&differing.scfg])
        );
        out.push(Proposal::manual(finding(
            KanshiProfiles::ID,
            Severity::Warning,
            FixClass::Guided,
            SWAY,
            message.clone(),
            vec![at(&differing.path, Some(differing.line), message)],
            "Write the criterion without backslashes and quote marks inside it, in double quotes when it holds a blank, so that every kanshi reads the same monitor.",
        )));
    }

    for include in &kanshi.includes {
        let outside: Vec<&String> = include
            .targets
            .iter()
            .filter(|t| t.starts_with('/') && !within(&normalize(t), home))
            .collect();
        if outside.is_empty() {
            continue;
        }
        let other_home = outside.iter().any(|t| within(&normalize(t), "/home"));
        let what = if other_home {
            "into another user's home"
        } else {
            "outside the home"
        };
        let mut evidence = vec![at(
            &include.path,
            Some(include.line),
            format!("include {}", include.written),
        )];
        evidence.extend(outside.iter().map(|t| at(t, None, "included")));
        out.push(Proposal::manual(finding(
            KanshiProfiles::ID,
            Severity::Warning,
            FixClass::Guided,
            SWAY,
            format!("The kanshi include {} reaches {what}", include.written),
            evidence,
            "Keep the profiles you use in your own kanshi folder and include them from there.",
        )));
    }

    if normalize(folder) != normalize(default_folder)
        && !kanshi.files.iter().any(|f| within(&normalize(f), folder))
    {
        // The folder differs from the default only when kanshi.path is set.
        let mut evidence: Vec<_> = desktop
            .resources(Session::Sway)
            .get("kanshi.path")
            .map(|assignment| {
                at(
                    &assignment.path,
                    Some(assignment.line),
                    format!("kanshi.path: {}", assignment.value),
                )
            })
            .into_iter()
            .collect();
        evidence.push(at(&kanshi.config, None, "the configuration kanshi reads"));
        out.push(Proposal::manual(finding(
            KanshiProfiles::ID,
            Severity::Warning,
            FixClass::Guided,
            SWAY,
            format!(
                "kanshi.path points at {folder}, where regolith-displayd saves profiles, but {} includes nothing from there",
                kanshi.config
            ),
            evidence,
            format!("Add `include {folder}/profiles/*` to {}.", kanshi.config),
        )));
    }
    Ok(out)
}

/// DISP-007: the criteria kanshi 1.8 and later match as `fnmatch(3)`
/// patterns, on a configuration kanshi accepts.
fn wildcards(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    let Some(setup) = Setup::of(desktop)? else {
        return Ok(Vec::new());
    };
    if setup
        .installed
        .level
        .is_some_and(|level| level < KanshiVersion::V1_8)
    {
        return Ok(Vec::new());
    }
    let Some(kanshi) = setup.read_installed(&desktop.cx.fs)? else {
        return Ok(Vec::new());
    };
    if kanshi.refused() {
        return Ok(Vec::new());
    }
    Ok(kanshi
        .criteria
        .iter()
        // A lone `*` matches any output on purpose; `$name` is an alias,
        // judged where it is defined.
        .filter(|c| c.name != "*" && !c.name.starts_with('$') && has_wildcard(&c.name))
        .map(|criterion| {
            let scope = match &criterion.profile {
                Some(profile) => format!("profile '{profile}'"),
                None => "a global output".to_owned(),
            };
            let note = format!("output \"{}\"", criterion.name);
            Proposal::manual(finding(
                KanshiWildcards::ID,
                Severity::Warning,
                FixClass::ReportOnly,
                SWAY,
                format!(
                    "The {note} of {scope} is a wildcard pattern: kanshi 1.8 and later match criteria with fnmatch(3), so it may match no monitor or more than one"
                ),
                vec![at(&criterion.path, Some(criterion.line), note)],
                "Name one monitor exactly — its connector name or its make, model and serial — or escape the pattern bytes with a backslash.",
            ))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    use doctor_core::testutil::TempTree;
    use doctor_core::{Check, Context, RootFs};

    const HOME: &str = "/home/user";
    const KANSHI: &str = "/home/user/.config/regolith3/kanshi";

    #[test]
    fn generated_include_uses_the_resolved_kanshi_profile_directory() {
        let tree = TempTree::new();
        let home = "/home/u";
        let default = "/home/u/.config/regolith3/kanshi";
        let config = "/home/u/.config/regolith3/kanshi/config";
        let fs = RootFs::new(tree.root()).unwrap();
        let expand = |path: &str| crate::desktop::expand_home(Some(home), path);
        let folders = |resources: &Resources| kanshi_folders(home, resources, expand);
        assert_eq!(
            folders(&Resources::default()),
            (default.into(), default.into())
        );
        assert_eq!(generated_kanshi_config(&fs, config, default), None);

        tree.file(
            "/home/u/.config/regolith3/Xresources",
            "kanshi.path: ~/layouts//draft/../saved\n",
        );
        let resources = Resources::load(&fs, Some(home)).unwrap();
        let (selected, fallback) = folders(&resources);
        assert_eq!(fallback, default);
        assert_eq!(selected, "/home/u/layouts/saved");
        tree.file(config, "include /home/u/layouts/saved/profiles/*\n");
        assert_eq!(
            generated_kanshi_config(&fs, config, &selected),
            Some(Form::Plain)
        );
        assert_eq!(generated_kanshi_config(&fs, config, default), None);
        tree.file(
            config,
            "include /home/u/layouts/saved/profiles/*\n# local addition\n",
        );
        assert_eq!(generated_kanshi_config(&fs, config, &selected), None);
    }

    #[test]
    fn installed_kanshi_uses_the_packages_upstream_release_line() {
        use doctor_core::installed::read_database;
        use doctor_core::testutil::{Rpm, rpm_database};

        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        let recorded = |system| {
            let packages = read_database(&fs).unwrap().unwrap();
            InstalledKanshi::in_set(system, &InstalledSet::new(&packages))
        };
        tree.file(
            "/var/lib/dpkg/status",
            "Package: kanshi\nStatus: deinstall ok config-files\nVersion: 1.7.1-3\n",
        );
        let absent = recorded(PackageSystem::Dpkg);
        assert_eq!(absent.recorded, None);
        assert_eq!(absent.reading(), (KanshiVersion::V1_9, "unknown".into()));
        tree.file(
            "/var/lib/dpkg/status",
            "Package: kanshi\nStatus: install ok installed\nVersion: 1:1.7.1-3\n",
        );
        let debian = recorded(PackageSystem::Dpkg);
        assert_eq!(debian.recorded.as_deref(), Some("1:1.7.1-3"));
        assert_eq!(debian.reading(), (KanshiVersion::V1_7, "1.7.1".into()));

        let mut rpm = Rpm::new("kanshi");
        rpm.version = "1.8.0".into();
        tree.file("/etc/os-release", "ID=fedora\n")
            .file(doctor_core::rpmdb::PATHS[0], rpm_database(&[rpm]));
        assert_eq!(
            recorded(PackageSystem::Rpm).reading(),
            (KanshiVersion::V1_8, "1.8.0".into())
        );
    }

    /// A sway system with `packages` installed and the user's home.
    fn tree(packages: &[&str]) -> TempTree {
        let t = TempTree::new();
        let status: String = packages
            .iter()
            .map(|p| {
                format!(
                    "Package: {p}\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n"
                )
            })
            .collect();
        t.file("/var/lib/dpkg/status", status)
            .file(
                "/usr/share/wayland-sessions/regolith-wayland.desktop",
                "[Desktop Entry]\nName=Regolith on Wayland\n",
            )
            .dir(HOME);
        t
    }

    fn proposals(t: &TempTree) -> Vec<Proposal> {
        let mut cx = Context::new(RootFs::new(t.root()).unwrap());
        cx.home = Some(HOME.into());
        KanshiProfiles.fixes(&cx).unwrap()
    }

    fn shown(t: &TempTree) -> Vec<String> {
        crate::shown::proposals(&proposals(t))
    }

    const FIX_LINE: &str = "Correct the line; kanshi reads nothing until every file is accepted.";

    #[test]
    fn a_refused_profile_moves_to_invalid_profiles_and_a_refused_configuration_is_corrected() {
        let t = tree(&["kanshi"]);
        t.file(
            &format!("{KANSHI}/config"),
            "include ~/.config/regolith3/kanshi/profiles/*\n",
        )
        .file(
            &format!("{KANSHI}/profiles/good"),
            "profile g {\n  output eDP-1 enable\n}\n",
        )
        .file(
            &format!("{KANSHI}/profiles/bad"),
            "profile q {\n  frobnicate\n}\n",
        );
        assert_eq!(
            shown(&t),
            [format!(
                "Error kanshi refuses {KANSHI}/profiles/bad: unknown directive 'frobnicate' in profile 'q'; no monitor is arranged until it is corrected\n  at {KANSHI}/profiles/bad:2 unknown directive 'frobnicate' in profile 'q'\n  at {KANSHI}/config the configuration kanshi reads\n  fix Guided: Move the profile to {KANSHI}/invalid-profiles/bad, where regolith-displayd keeps refused profiles, and correct it there.\n  repair Edits([FileEdit {{ path: \"{KANSHI}/profiles/bad\", edit: Move {{ to: \"{KANSHI}/invalid-profiles/bad\" }} }}])"
            )]
        );
        // The configuration itself: corrected where it is, no second place.
        let t = tree(&["kanshi"]);
        t.file(&format!("{KANSHI}/config"), "output eDP-1 scale\n");
        assert_eq!(
            shown(&t),
            [format!(
                "Error kanshi refuses {KANSHI}/config: the output parameter 'scale' needs a value; no monitor is arranged until it is corrected\n  at {KANSHI}/config:1 the output parameter 'scale' needs a value\n  fix Guided: {FIX_LINE}\n  repair None"
            )]
        );
    }

    #[test]
    fn unknown_monitors_includes_out_of_the_home_and_an_unused_profile_folder() {
        let t = tree(&["regolith-displayd"]);
        t.file(
            &format!("{KANSHI}/config"),
            "include ~/.config/regolith3/kanshi/profiles/*\ninclude /etc/kanshi/shared\ninclude /home/other/kanshi\noutput '<Unknown> X 1' enable\nprofile p {\n  output '<Unknown> Y 2' enable\n}\n",
        )
        .file(&format!("{KANSHI}/profiles/bad"), "profile q {\n  frobnicate\n}\n")
        .file("/etc/kanshi/shared", "profile s {\n output eDP-1 enable\n}\n")
        .file("/home/other/kanshi", "profile o {\n output eDP-1 enable\n}\n")
        .file("/home/user/.config/regolith3/Xresources", "kanshi.path: ~/screens\n");
        let keep = "fix Guided: Keep the profiles you use in your own kanshi folder and include them from there.\n  repair None";
        let unknown = "fix Guided: Use the connector name (such as eDP-1) or the make, model and serial the compositor reports.\n  repair None";
        // The refused profile is not in kanshi.path's folder, so it is not
        // moved.
        assert_eq!(
            shown(&t),
            [
                format!(
                    "Error kanshi refuses {KANSHI}/profiles/bad: unknown directive 'frobnicate' in profile 'q'; no monitor is arranged until it is corrected\n  at {KANSHI}/profiles/bad:2 unknown directive 'frobnicate' in profile 'q'\n  at {KANSHI}/config the configuration kanshi reads\n  fix Guided: {FIX_LINE}\n  repair None"
                ),
                format!(
                    "Warning The output \"<Unknown> X 1\" of a global output names an unidentified monitor, which never matches a connected screen\n  at {KANSHI}/config:4 output \"<Unknown> X 1\"\n  {unknown}"
                ),
                format!(
                    "Warning The output \"<Unknown> Y 2\" of profile p names an unidentified monitor, which never matches a connected screen\n  at {KANSHI}/config:6 output \"<Unknown> Y 2\"\n  {unknown}"
                ),
                format!(
                    "Warning The kanshi include /etc/kanshi/shared reaches outside the home\n  at {KANSHI}/config:2 include /etc/kanshi/shared\n  at /etc/kanshi/shared included\n  {keep}"
                ),
                format!(
                    "Warning The kanshi include /home/other/kanshi reaches into another user's home\n  at {KANSHI}/config:3 include /home/other/kanshi\n  at /home/other/kanshi included\n  {keep}"
                ),
                format!(
                    "Warning kanshi.path points at /home/user/screens, where regolith-displayd saves profiles, but {KANSHI}/config includes nothing from there\n  at /home/user/.config/regolith3/Xresources:1 kanshi.path: ~/screens\n  at {KANSHI}/config the configuration kanshi reads\n  fix Guided: Add `include /home/user/screens/profiles/*` to {KANSHI}/config.\n  repair None"
                ),
            ]
        );
        // A kanshi.path folder the configuration includes from is fine.
        t.file(
            &format!("{KANSHI}/config"),
            "include ~/screens/profiles/*\n",
        )
        .file(
            "/home/user/screens/profiles/a",
            "profile a {\n output eDP-1 enable\n}\n",
        );
        assert!(proposals(&t).is_empty());
    }

    #[test]
    fn nothing_is_judged_without_sway_kanshi_a_configuration_or_a_home() {
        let broken = "output eDP-1 scale\n";
        // Healthy, and with the configuration missing.
        let t = tree(&["kanshi"]);
        assert!(proposals(&t).is_empty());
        t.file(
            &format!("{KANSHI}/config"),
            "profile a {\n  output eDP-1 enable\n}\n",
        );
        assert!(proposals(&t).is_empty());
        // Neither kanshi nor regolith-displayd installed.
        let t = tree(&["sway"]);
        t.file(&format!("{KANSHI}/config"), broken);
        assert!(proposals(&t).is_empty());
        // No sway session.
        let t = tree(&["kanshi"]);
        t.file(&format!("{KANSHI}/config"), broken);
        std::fs::remove_file(t.path("/usr/share/wayland-sessions/regolith-wayland.desktop"))
            .unwrap();
        assert!(proposals(&t).is_empty());
        // No home.
        let t = tree(&["kanshi"]);
        t.file(&format!("{KANSHI}/config"), broken);
        let cx = Context::new(RootFs::new(t.root()).unwrap());
        assert!(KanshiProfiles.fixes(&cx).unwrap().is_empty());
    }

    #[test]
    fn paths_normalize() {
        assert_eq!(normalize("/home/u/./a//b/../c"), "/home/u/a/c");
        assert!(within("/home/u/a", "/home/u"));
        assert!(!within("/home/user2/a", "/home/u"));
    }

    /// A sway system with kanshi at `version` (no stanza when `None`) and,
    /// when asked, regolith-displayd, for the home `home`.
    fn versioned(version: Option<&str>, displayd: bool, home: &str) -> TempTree {
        let t = TempTree::new();
        let mut status = String::from(
            "Package: dpkg\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.22\n\n",
        );
        if let Some(version) = version {
            status += &format!(
                "Package: kanshi\nStatus: install ok installed\nArchitecture: amd64\nVersion: {version}\n\n"
            );
        }
        if displayd {
            status += "Package: regolith-displayd\nStatus: install ok installed\nArchitecture: amd64\nVersion: 0.6.0-1\n\n";
        }
        t.file("/var/lib/dpkg/status", status)
            .file(
                "/usr/share/wayland-sessions/regolith-wayland.desktop",
                "[Desktop Entry]\nName=Regolith on Wayland\n",
            )
            .dir(home);
        t
    }

    fn run(check: &dyn Check, t: &TempTree, home: &str) -> Vec<String> {
        let mut cx = Context::new(RootFs::new(t.root()).unwrap());
        cx.home = Some(home.into());
        crate::shown::proposals(&check.fixes(&cx).unwrap())
    }

    const DUP: &str = "profile p {\n output eDP-1 enable\n output eDP-1 disable\n}\n";

    #[test]
    fn the_installed_kanshi_decides_the_reading() {
        for (version, refused) in [
            (Some("1.5.1-1"), false),
            (Some("1:1.5.1-2+b1"), false),
            (Some("1.7.0-1"), true),
            (Some("1.9.0-1"), true),
            (Some("1.1.0-1"), true),
            (Some("1"), true),
            (Some("abc"), true),
            (None, true),
        ] {
            let t = versioned(version, true, HOME);
            t.file(&format!("{KANSHI}/config"), DUP);
            let shown = run(&KanshiProfiles, &t, HOME);
            assert_eq!(shown.len(), usize::from(refused), "{version:?}: {shown:?}");
        }
        // A kanshi stanza that is not installed is unknown, read as 1.9.
        let t = versioned(None, true, HOME);
        t.file(
            "/var/lib/dpkg/status",
            "Package: kanshi\nStatus: deinstall ok config-files\nArchitecture: amd64\nVersion: 1.5.1-1\n\nPackage: regolith-displayd\nStatus: install ok installed\nArchitecture: amd64\nVersion: 0.6.0-1\n\n",
        )
        .file(&format!("{KANSHI}/config"), DUP);
        assert_eq!(run(&KanshiProfiles, &t, HOME).len(), 1);
    }

    #[test]
    fn an_rpm_system_reads_the_version_from_rpms_database() {
        use doctor_core::testutil::{Rpm, rpm_database};
        let t = TempTree::new();
        let rpm = |name: &str, version: &str, release: &str| Rpm {
            version: version.into(),
            release: release.into(),
            ..Rpm::new(name)
        };
        t.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n")
            .file(
                doctor_core::rpmdb::PATHS[0],
                rpm_database(&[rpm("kanshi", "1.9.0~rc1", "1.fc44")]),
            )
            .file(
                "/usr/share/wayland-sessions/regolith-wayland.desktop",
                "[Desktop Entry]\nName=Regolith on Wayland\n",
            )
            .file(
                &format!("{KANSHI}/config"),
                "profile p {\n output eDP-1 mode preferred\n}\n",
            );
        let shown = run(&KanshiProfiles, &t, HOME);
        assert_eq!(shown.len(), 1);
        assert!(
            shown[0].contains(
                "the output parameter 'mode preferred' needs kanshi 1.9.0 or newer; the installed kanshi is 1.9.0~rc1"
            ),
            "{shown:?}"
        );
        let fs = RootFs::new(t.root()).unwrap();
        let mut cx = Context::new(fs);
        cx.home = Some(HOME.into());
        let desktop = Desktop::load(&cx).unwrap();
        let installed = InstalledKanshi::of(&desktop).unwrap();
        assert_eq!(installed.level, Some(KanshiVersion::V1_8));
        assert_eq!(installed.recorded.as_deref(), Some("1.9.0~rc1-1.fc44"));
        assert_eq!(installed.reading().1, "1.9.0~rc1");
    }

    #[test]
    fn criteria_older_kanshi_reads_otherwise_are_named() {
        let t = versioned(Some("1.2.0-1"), false, HOME);
        t.file(
            &format!("{KANSHI}/config"),
            "profile p {\n output A\\*B enable\n}\n",
        );
        let message = r#"The output "A\\*B" of profile 'p' is what the installed kanshi 1.2.0 looks for; kanshi 1.6 and later read the criterion as "A*B""#;
        assert_eq!(
            run(&KanshiProfiles, &t, HOME),
            [format!(
                "Warning {message}\n  at {KANSHI}/config:2 {message}\n  fix Guided: Write the criterion without backslashes and quote marks inside it, in double quotes when it holds a blank, so that every kanshi reads the same monitor.\n  repair None"
            )]
        );
    }

    #[test]
    fn the_line_regolith_displayd_writes_is_left_to_it() {
        let home = "/srv/a b";
        let kanshi = format!("{home}/.config/regolith3/kanshi");
        let legacy = "include /srv/a\\ b/.config/regolith3/kanshi/profiles/*\n";
        let t = versioned(Some("1.9.0-1"), true, home);
        t.file(&format!("{kanshi}/config"), legacy)
            .file(&format!("{kanshi}/profiles/dummy"), "profile {}\n");
        assert!(run(&KanshiProfiles, &t, home).is_empty());
        // Without regolith-displayd, or with another line beside it, kanshi
        // 1.9 reads it as it is and refuses it.
        let t = versioned(Some("1.9.0-1"), false, home);
        t.file(&format!("{kanshi}/config"), legacy)
            .file(&format!("{kanshi}/profiles/dummy"), "profile {}\n");
        assert!(
            run(&KanshiProfiles, &t, home)[0]
                .contains("kanshi refuses /srv/a b/.config/regolith3/kanshi/config")
        );
        let t = versioned(Some("1.9.0-1"), true, home);
        t.file(
            &format!("{kanshi}/config"),
            format!("{legacy}profile {{}}\n"),
        )
        .file(&format!("{kanshi}/profiles/dummy"), "profile {}\n");
        assert!(!run(&KanshiProfiles, &t, home).is_empty());
    }

    #[test]
    fn wildcard_criteria_are_reported_from_18() {
        let config = "output \"Foo*\" alias $f\nprofile p {\n output $f enable\n output \"Dell U272?Q\" enable\n output \"Dell [\" enable\n output \"Dell\\\\*\" enable\n ...output * disable\n}\n";
        let t = versioned(Some("1.9.0-1"), false, HOME);
        t.file(&format!("{KANSHI}/config"), config);
        let advice = "fix ReportOnly: Name one monitor exactly — its connector name or its make, model and serial — or escape the pattern bytes with a backslash.\n  repair None";
        assert_eq!(
            run(&KanshiWildcards, &t, HOME),
            [
                format!(
                    "Warning The output \"Foo*\" of a global output is a wildcard pattern: kanshi 1.8 and later match criteria with fnmatch(3), so it may match no monitor or more than one\n  at {KANSHI}/config:1 output \"Foo*\"\n  {advice}"
                ),
                format!(
                    "Warning The output \"Dell U272?Q\" of profile 'p' is a wildcard pattern: kanshi 1.8 and later match criteria with fnmatch(3), so it may match no monitor or more than one\n  at {KANSHI}/config:4 output \"Dell U272?Q\"\n  {advice}"
                ),
            ]
        );
        let profile = "profile p {\n output \"Dell*\" enable\n}\n";
        for (version, count) in [
            (Some("1.5.1-1"), 0),
            (Some("1.7.0-1"), 0),
            (Some("1.8.0-1"), 1),
            (Some("1"), 1),
            (None, 1),
        ] {
            let t = versioned(version, true, HOME);
            t.file(&format!("{KANSHI}/config"), profile);
            assert_eq!(run(&KanshiWildcards, &t, HOME).len(), count, "{version:?}");
        }
        // Nothing while kanshi refuses the configuration, without a
        // configuration, a home or the packages.
        let t = versioned(Some("1.9.0-1"), false, HOME);
        t.file(
            &format!("{KANSHI}/config"),
            "profile p {\n output \"Dell*\" enable\n bogus\n}\n",
        );
        assert!(run(&KanshiWildcards, &t, HOME).is_empty());
        assert!(
            run(
                &KanshiWildcards,
                &versioned(Some("1.9.0-1"), false, HOME),
                HOME
            )
            .is_empty()
        );
        let t = tree(&["sway"]);
        t.file(&format!("{KANSHI}/config"), profile);
        assert!(run(&KanshiWildcards, &t, HOME).is_empty());
        let cx = Context::new(RootFs::new(t.root()).unwrap());
        assert!(KanshiWildcards.fixes(&cx).unwrap().is_empty());
    }
}
