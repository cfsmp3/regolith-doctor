//! What the bar, display and keyboard checks read about a system: the
//! sessions, the resources, the installed set with the files it owns, and
//! each session's window manager configuration, loaded once per check run.

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};

use doctor_core::dpkg::Package;
use doctor_core::gsettings::{SessionInfo, Settings, sessions};
use doctor_core::installed::InstalledSet;
use doctor_core::relation;
use doctor_core::resources::Resources;
use doctor_core::wm::{Config, World};
use doctor_core::{CheckError, Context, Evidence, Finding, FixClass, Session, Severity};

use crate::wm_view::WmConfig;

/// Declares checks evaluated over a [`Desktop`]: name, area and number, fix
/// class, sessions, whether it proposes file edits, whether it proposes
/// commands or resource lines, title and the function computing its
/// proposals; optionally, after `unjudged:`, the function naming the
/// sessions the check leaves unjudged, with the reason; optionally, after
/// `keeps_order:`, whether its findings keep the order it reports them in.
macro_rules! desktop_checks {
    ($($(#[$doc:meta])* $name:ident = $area:ident $number:literal, $class:ident, $sessions:expr, files: $files:literal, commands: $commands:literal, $title:literal, $eval:path $(, unjudged: $unjudged:path)? $(, keeps_order: $keeps:literal)?;)*) => {
        $(
            $(#[$doc])*
            #[derive(Debug, Clone, Copy, Default)]
            pub struct $name;

            impl $name {
                /// The check's id.
                pub const ID: doctor_core::CheckId = doctor_core::CheckId::new(doctor_core::Area::$area, $number);
            }

            impl doctor_core::Check for $name {
                fn info(&self) -> doctor_core::CheckInfo {
                    doctor_core::CheckInfo {
                        id: Self::ID,
                        title: $title,
                        sessions: $sessions,
                        fix_class: doctor_core::FixClass::$class,
                    }
                }

                fn run(&self, cx: &doctor_core::Context) -> Result<Vec<doctor_core::Finding>, doctor_core::CheckError> {
                    Ok(self.fixes(cx)?.into_iter().map(|p| p.finding).collect())
                }

                fn has_file_fixes(&self) -> bool {
                    $files
                }

                fn has_commands(&self) -> bool {
                    $commands
                }

                $(
                fn keeps_order(&self) -> bool {
                    $keeps
                }
                )?

                fn fixes(&self, cx: &doctor_core::Context) -> Result<Vec<doctor_core::fix::Proposal>, doctor_core::CheckError> {
                    let mut desktop = $crate::desktop::Desktop::load(cx)?;
                    $eval(&mut desktop)
                }

                $(
                fn judge(&self, cx: &doctor_core::Context) -> Result<doctor_core::Judged, doctor_core::CheckError> {
                    let mut desktop = $crate::desktop::Desktop::load(cx)?;
                    let findings = $eval(&mut desktop)?.into_iter().map(|p| p.finding).collect();
                    Ok(doctor_core::Judged {
                        findings,
                        unjudged: $unjudged(&desktop),
                    })
                }
                )?
            }
        )*

        /// Every check of this module, boxed for the registry.
        pub fn checks() -> Vec<Box<dyn doctor_core::Check>> {
            vec![$(Box::new($name)),*]
        }
    };
}

pub(crate) use desktop_checks;

/// A finding with its evidence, sessions and fix text.
pub(crate) fn finding(
    id: doctor_core::CheckId,
    severity: Severity,
    class: FixClass,
    sessions: &[Session],
    message: String,
    evidence: Vec<Evidence>,
    fix: impl Into<String>,
) -> Finding {
    evidence
        .into_iter()
        .fold(Finding::new(id, severity, message), Finding::with_evidence)
        .with_sessions(sessions)
        .with_fix(class, fix)
}

/// Evidence for a file, at a line when there is one.
pub(crate) fn at(path: &str, line: Option<u32>, note: impl Into<String>) -> Evidence {
    let evidence = Evidence::file(path).with_note(note);
    match line {
        Some(line) => evidence.at_line(line),
        None => evidence,
    }
}

/// Everything one run of a check reads, loaded as it is needed.
pub(crate) struct Desktop<'a> {
    pub cx: &'a Context,
    /// The home directory inside the root, if there is one.
    pub home: Option<String>,
    /// Literal resource values of each session.
    resources: [Resources; 2],
    /// Both sessions, i3 first.
    pub sessions: Vec<SessionInfo>,
    /// dpkg's status, read when first needed, so that a system without a
    /// Regolith session never depends on it.
    status: OnceCell<Vec<Package>>,
    owners: Option<BTreeMap<String, usize>>,
    world: OnceCell<World>,
    wm: BTreeMap<&'static str, WmConfig>,
    settings: Option<Settings>,
}

impl<'a> Desktop<'a> {
    pub(crate) fn load(cx: &'a Context) -> Result<Desktop<'a>, CheckError> {
        let home = cx
            .home
            .as_ref()
            .map(|h| h.to_string_lossy().trim_end_matches('/').to_owned());
        Ok(Desktop {
            cx,
            resources: [
                Resources::load_layers(
                    &cx.fs,
                    &doctor_core::session::settings::Layers::for_context(cx, Session::I3),
                )?,
                Resources::load_layers(
                    &cx.fs,
                    &doctor_core::session::settings::Layers::for_context(cx, Session::Sway),
                )?,
            ],
            sessions: sessions(&cx.fs)?,
            status: OnceCell::new(),
            owners: None,
            world: OnceCell::new(),
            wm: BTreeMap::new(),
            settings: None,
            home,
        })
    }

    /// The GSettings model, read once.
    pub(crate) fn settings(&mut self) -> Result<&Settings, CheckError> {
        if self.settings.is_none() {
            self.settings = Some(Settings::load(&self.cx.fs, self.home.as_deref())?);
        }
        Ok(self.settings.as_ref().expect("just loaded"))
    }

    pub(crate) fn home(&self) -> Option<&str> {
        self.home.as_deref()
    }

    pub(crate) fn take_settings(&mut self) -> Result<Settings, CheckError> {
        self.settings()?;
        Ok(self.settings.take().expect("just loaded"))
    }

    pub(crate) fn resources(&self, session: Session) -> &Resources {
        &self.resources[usize::from(session == Session::Sway)]
    }

    /// Whether a session is installed.
    pub(crate) fn installed(&self, session: Session) -> bool {
        self.sessions
            .iter()
            .any(|s| s.session == session && s.installed)
    }

    /// The session's information.
    pub(crate) fn session(&self, session: Session) -> Option<&SessionInfo> {
        self.sessions.iter().find(|s| s.session == session)
    }

    /// The root's package records.
    pub(crate) fn packages(&self) -> Result<&[Package], CheckError> {
        let status = match self.status.get() {
            Some(status) => status,
            None => {
                let read = doctor_core::installed::read_database(&self.cx.fs)?.unwrap_or_default();
                self.status.get_or_init(|| read)
            }
        };
        Ok(status)
    }

    /// The installed set.
    pub(crate) fn set(&self) -> Result<InstalledSet<'_>, CheckError> {
        Ok(InstalledSet::new(self.packages()?))
    }

    /// Whether a (native) package is installed.
    pub(crate) fn has_package(&self, name: &str) -> Result<bool, CheckError> {
        Ok(self
            .set()?
            .packages()
            .iter()
            .any(|p| !p.foreign && p.name() == name))
    }

    /// The window manager configuration of a session, as
    /// [`doctor_core::wm`] reads it, read once.
    pub(crate) fn wm(&mut self, session: Session) -> Result<&WmConfig, CheckError> {
        let key = crate::wm_view::wm_name(session);
        if !self.wm.contains_key(key) {
            let config = WmConfig::new(&self.wm_config(session));
            self.wm.insert(key, config);
        }
        Ok(&self.wm[key])
    }

    /// The underlying WM configuration, including directives outside the keyboard view.
    pub(crate) fn wm_config(&self, session: Session) -> Config {
        self.world().config(&self.cx.fs, session)
    }

    /// The window manager model's view of the root, read once.
    pub(crate) fn world(&self) -> &World {
        self.world
            .get_or_init(|| World::read(&self.cx.fs, self.home.as_deref()))
    }

    /// The installed package owning a file, by the path on disk (after
    /// diversions), as given or once links are resolved.
    pub(crate) fn owner(&mut self, path: &str) -> Result<Option<String>, CheckError> {
        if self.owners.is_none() {
            let set = self.set()?;
            let files = set.files(&self.cx.fs, |_| true)?;
            let mut owners = BTreeMap::new();
            for (index, package) in set.packages().iter().enumerate() {
                for listed in files.of(index) {
                    let on_disk = files.diversions().locate(listed, package.name());
                    owners.entry(on_disk.to_owned()).or_insert(index);
                }
            }
            self.owners = Some(owners);
        }
        let owners = self.owners.as_ref().expect("just built");
        let canonical = self
            .cx
            .fs
            .canonical(path)?
            .map(|p| p.to_string_lossy().into_owned());
        let index = owners
            .get(path)
            .or_else(|| canonical.as_ref().and_then(|c| owners.get(c)));
        let Some(&index) = index else {
            return Ok(None);
        };
        Ok(Some(self.set()?.packages()[index].name().to_owned()))
    }

    /// Whether the installed set ships a file.
    pub(crate) fn shipped(&mut self, path: &str) -> Result<bool, CheckError> {
        Ok(self.owner(path)?.is_some())
    }

    /// The `Depends` of an installed package that the installed set does
    /// not satisfy: the first alternative of each such group.
    pub(crate) fn unmet_depends(&self, package: &str) -> Result<Vec<String>, CheckError> {
        let set = self.set()?;
        let Some(installed) = set.packages().iter().find(|p| p.name() == package) else {
            return Ok(Vec::new());
        };
        let Some(depends) = installed.stanza.field("Depends") else {
            return Ok(Vec::new());
        };
        let mut missing = BTreeSet::new();
        let mut out = Vec::new();
        for group in relation::parse(depends) {
            let unmet = group
                .first()
                .filter(|_| group.iter().all(|alt| set.satisfiers(alt).is_empty()));
            if let Some(first) = unmet {
                if missing.insert(first.name.clone()) {
                    out.push(first.name.clone());
                }
            }
        }
        Ok(out)
    }

    /// `~/` at the start of a path expanded to the home.
    pub(crate) fn expand_home(&self, path: &str) -> String {
        expand_home(self.home(), path)
    }

    /// Whether a path inside the root lies in the home.
    pub(crate) fn in_home(&self, path: &str) -> bool {
        self.home().is_some_and(|home| {
            path.strip_prefix(home)
                .is_some_and(|rest| rest.starts_with('/'))
        })
    }
}

/// Expand a leading `~/` when the home directory is known.
pub(crate) fn expand_home(home: Option<&str>, path: &str) -> String {
    match (path.strip_prefix("~/"), home) {
        (Some(rest), Some(home)) => format!("{home}/{rest}"),
        _ => path.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use doctor_core::testutil::TempTree;
    use doctor_core::{Context, RootFs};

    use super::*;

    #[test]
    fn only_a_leading_home_prefix_is_expanded() {
        assert_eq!(expand_home(Some("/home/u"), "~/screen"), "/home/u/screen");
        assert_eq!(expand_home(None, "~/screen"), "~/screen");
        assert_eq!(
            expand_home(Some("/home/u"), "~another/screen"),
            "~another/screen"
        );
        assert_eq!(
            expand_home(Some("/home/u"), "/tmp/~/screen"),
            "/tmp/~/screen"
        );
    }

    /// A tree with an installed `bar` that depends on `a | b`, `c` and `a`,
    /// of which only `c` is installed; `bar` ships `/usr/bin/bar`, which
    /// `/usr/local/bin/bar` links to.
    fn tree() -> TempTree {
        let tree = TempTree::new();
        tree.file(
            "/var/lib/dpkg/status",
            "Package: bar\nStatus: install ok installed\nVersion: 1\nArchitecture: all\nDepends: a | b, c, a (>= 2)\n\n\
             Package: c\nStatus: install ok installed\nVersion: 1\nArchitecture: all\n\n\
             Package: plain\nStatus: install ok installed\nVersion: 1\nArchitecture: all\n\n",
        )
        .file("/var/lib/dpkg/info/bar.list", "/usr/bin/bar\n")
        .file("/usr/bin/bar", "")
        .link("/usr/local/bin/bar", "/usr/bin/bar");
        tree
    }

    #[test]
    fn unmet_dependencies_owners_through_links_and_home_paths() {
        let tree = tree();
        let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
        cx.home = Some(PathBuf::from("/home/u/"));
        let mut desktop = Desktop::load(&cx).unwrap();
        // The first alternative of each group nothing satisfies, once.
        assert_eq!(desktop.unmet_depends("bar").unwrap(), ["a"]);
        assert!(desktop.unmet_depends("plain").unwrap().is_empty());
        assert!(desktop.unmet_depends("missing").unwrap().is_empty());
        // A file is owned by its path, or by where a link leads.
        assert_eq!(
            desktop.owner("/usr/local/bin/bar").unwrap().as_deref(),
            Some("bar")
        );
        assert_eq!(desktop.owner("/usr/bin/other").unwrap(), None);
        assert_eq!(desktop.expand_home("~/x/y"), "/home/u/x/y");
        assert_eq!(desktop.expand_home("/etc/x"), "/etc/x");
        assert!(desktop.in_home("/home/u/x"));
        assert!(!desktop.in_home("/home/user/x"));
        assert!(!desktop.in_home("/home/u"));
        let bare = Context::new(RootFs::new(tree.root()).unwrap());
        let homeless = Desktop::load(&bare).unwrap();
        assert_eq!(homeless.expand_home("~/x"), "~/x");
        assert!(!homeless.in_home("/home/u/x"));
    }
}
