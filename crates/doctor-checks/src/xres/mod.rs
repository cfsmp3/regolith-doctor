//! XRES: the X resources of the Regolith sessions.
//!
//! The checks run only on a system whose dpkg status says
//! `regolith-session-common` is installed, and they judge only the home
//! directory's resource files (`~/.Xresources`, the Regolith user file and
//! what those include from inside the home) and the look selection. Both
//! sessions are resolved separately (see `doctor_core::xres::session`), and
//! every finding names the sessions it affects.

mod files;
mod keys;
mod look;

pub(crate) fn other_home(home: &str, path: &str) -> Option<String> {
    look::other_home(home, path)
}
mod mangled;
mod workspaces;

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

use doctor_core::fix::{Edit, FileEdit, Proposal, Repair};
use doctor_core::registry::installed_sessions;
use doctor_core::session::settings::{Layer, Layers};
use doctor_core::xres::catalogue::{self, Reader};
use doctor_core::xres::db::Definition;
use doctor_core::xres::lex::Source;
use doctor_core::xres::session::{self, HomeFiles, Merge, Resolved};
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Evidence, Finding, FixClass, Session,
    Severity,
};

/// Sessions every XRES check is about.
const SESSIONS: &[Session] = &[Session::I3, Session::Sway];

/// The package whose presence says the system has a Regolith session.
const SESSION_PACKAGE: &str = "regolith-session-common";

macro_rules! xres_checks {
    ($($(#[$doc:meta])* $name:ident = $number:literal, $class:ident, $title:literal, $run:path $(, fixes: $fixes:path)?;)*) => {
        $(
            $(#[$doc])*
            #[derive(Debug, Clone, Copy, Default)]
            pub struct $name;

            impl $name {
                /// The check's id.
                pub const ID: CheckId = CheckId::new(Area::Xres, $number);
                /// The most the doctor may do to fix its findings.
                pub const FIX_CLASS: FixClass = FixClass::$class;
            }

            impl Check for $name {
                fn info(&self) -> CheckInfo {
                    CheckInfo {
                        id: Self::ID,
                        title: $title,
                        sessions: SESSIONS,
                        fix_class: Self::FIX_CLASS,
                    }
                }

                fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
                    let installed = installed_sessions(&cx.fs);
                    Ok($run(cx)?
                        .into_iter()
                        .filter_map(|f| only_installed(f, &installed))
                        .collect())
                }

                $(
                    fn has_file_fixes(&self) -> bool {
                        true
                    }

                    fn fixes(&self, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
                        let installed = installed_sessions(&cx.fs);
                        Ok($fixes(cx)?
                            .into_iter()
                            .filter_map(|p| {
                                let finding = only_installed(p.finding, &installed)?;
                                Some(Proposal { finding, repair: p.repair })
                            })
                            .collect())
                    }
                )?
            }
        )*

        /// Every XRES check, boxed for the registry.
        pub fn checks() -> Vec<Box<dyn Check>> {
            vec![$(Box::new($name)),*]
        }
    };
}

xres_checks! {
    /// XRES-001: keys in the home's resource files that nothing installed
    /// reads. See `docs/checks/XRES-001.md`.
    UnknownKey = 1, Guided, "Unknown or misspelled resource key", keys::run_unknown, fixes: keys::unknown;
    /// XRES-002: keys that were renamed. See `docs/checks/XRES-002.md`.
    RenamedKey = 2, Auto, "Renamed or removed resource key", keys::run_renamed, fixes: keys::renamed;
    /// XRES-003: resource files nothing loads. See `docs/checks/XRES-003.md`.
    NeverLoaded = 3, ReportOnly, "Resource file with the wrong name or in the wrong place", files::run;
    /// XRES-004: lines the preprocessor or a parser reads differently from
    /// what was meant. See `docs/checks/XRES-004.md`.
    Mangled = 4, Auto, "Resource file the preprocessor or parser mangles", mangled::run, fixes: mangled::fixes;
    /// XRES-005: values of the wrong type. See `docs/checks/XRES-005.md`.
    WrongType = 5, Guided, "Resource value has the wrong type", keys::run_wrong_type, fixes: keys::wrong_type;
    /// XRES-006: the look, a wallpaper or another file a look setting
    /// names cannot load. See
    /// `docs/checks/XRES-006.md`.
    LookProblem = 6, Guided, "Selected look or a file a look setting names cannot load", look::run, fixes: look::fixes;
    /// XRES-007: workspace names that break their workspace. See
    /// `docs/checks/XRES-007.md`.
    WorkspaceName = 7, Guided, "Workspace names that break workspace keys", workspaces::run, fixes: workspaces::fixes;
    /// XRES-008: Regolith keys in `~/.Xresources`. See
    /// `docs/checks/XRES-008.md`.
    XresourcesKeys = 8, ReportOnly, "`~/.Xresources` overrides Regolith settings the user forgot", keys::run_in_xresources;
}

/// A finding with the sessions that are not installed taken out of its
/// sessions, or `None` when none of its sessions is installed. The rule
/// is the registry's ([`installed_sessions`]: a session is installed when
/// its session file exists). With neither session installed, every
/// finding is kept as the check made it, as the registry does.
///
/// Both sessions are resolved either way, so that a finding about both
/// keeps its message; only the sessions it names change. A finding about
/// a session the system does not have is dropped, with its fix: on a
/// sway-only system, a line i3 alone misreads is nobody's problem.
fn only_installed(mut finding: Finding, installed: &[Session]) -> Option<Finding> {
    if installed.is_empty() {
        return Some(finding);
    }
    finding.sessions.retain(|s| installed.contains(s));
    (!finding.sessions.is_empty()).then_some(finding)
}

/// What the checks look at: both sessions resolved, and the home.
pub(crate) struct Facts {
    pub home: Option<HomeFiles>,
    pub i3: Resolved,
    pub sway: Resolved,
}

impl Facts {
    /// Resolves both sessions. `None` when dpkg's status file does not say
    /// that a Regolith session is installed (a status file that cannot be
    /// read says nothing).
    pub fn gather(cx: &Context) -> Result<Option<Facts>, CheckError> {
        let packages = doctor_core::installed::read_database(&cx.fs)
            .ok()
            .flatten()
            .unwrap_or_default();
        let installed = packages.iter().any(|p| {
            p.name == SESSION_PACKAGE && p.status.as_deref() == Some("install ok installed")
        });
        if !installed {
            return Ok(None);
        }
        let home = cx
            .home
            .as_ref()
            .and_then(|h| h.to_str())
            .map(HomeFiles::new);
        Ok(Some(Facts {
            i3: session::resolve_in(
                &cx.fs,
                home.as_ref(),
                Session::I3,
                &Layers::for_context(cx, Session::I3),
            ),
            sway: session::resolve_in(
                &cx.fs,
                home.as_ref(),
                Session::Sway,
                &Layers::for_context(cx, Session::Sway),
            ),
            home,
        }))
    }

    /// The resolution of one session.
    pub fn session(&self, session: Session) -> &Resolved {
        match session {
            Session::Sway => &self.sway,
            _ => &self.i3,
        }
    }

    /// Whether a path lies in the home directory.
    pub fn in_home(&self, path: &str) -> bool {
        self.home.as_ref().is_some_and(|h| h.contains(path))
            || SESSIONS
                .iter()
                .any(|&s| self.session(s).layers.layer_of(path).is_some())
    }

    /// Whether any affected session reads this as administrator settings.
    pub fn administrator(&self, sessions: &[Session], path: &str) -> bool {
        sessions.iter().any(|&session| {
            matches!(
                self.session(session).layers.layer_of(path),
                Some(Layer::Administrator(_))
            )
        })
    }

    /// Append the corrected values to each affected session's user layer.
    pub fn overrides(
        &self,
        sessions: &[Session],
        settings: &[(&str, &str)],
    ) -> Option<Vec<FileEdit>> {
        let mut paths = std::collections::BTreeSet::new();
        let mut edits = Vec::new();
        for &session in sessions {
            let layers = &self.session(session).layers;
            let path = layers.user_path("Xresources")?;
            if paths.insert(path.clone()) {
                for &(key, value) in settings {
                    edits.push(FileEdit {
                        path: path.clone(),
                        edit: Edit::Append {
                            line: format!("{key}: {value}\n").into_bytes(),
                        },
                    });
                }
            }
        }
        (!edits.is_empty()).then_some(edits)
    }

    /// The merges of the home's own resource files (`~/.Xresources` and
    /// the user file) in a session.
    pub fn home_merges(&self, session: Session) -> impl Iterator<Item = &Merge> {
        let home = self.home.as_ref();
        self.session(session).merges.iter().filter(move |m| {
            m.layer.is_some() && m.path.ends_with("/Xresources")
                || home.is_some_and(|h| m.path == h.xresources())
        })
    }

    /// The definitions a session reads from home files, each once, in
    /// file order.
    pub fn home_definitions(&self, session: Session) -> Vec<&Definition> {
        let mut seen: Vec<&Definition> = Vec::new();
        for merge in self.home_merges(session) {
            if merge.layer.is_some() && merge.output.fatal.is_some() {
                continue;
            }
            for def in &merge.parsed.definitions {
                if self.in_home(&def.path) && !seen.contains(&def) {
                    seen.push(def);
                }
            }
        }
        seen
    }

    /// The bytes of a home file the sessions read, by path.
    pub fn home_sources(&self) -> BTreeMap<String, Rc<Source>> {
        let mut sources = BTreeMap::new();
        for session in SESSIONS {
            for merge in self.home_merges(*session) {
                for file in &merge.output.files {
                    if self.in_home(&file.path) {
                        sources
                            .entry(file.path.clone())
                            .or_insert_with(|| file.source.clone());
                    }
                }
            }
        }
        sources
    }

    /// The catalogue of one session.
    pub fn readers(&self, cx: &Context, session: Session) -> Vec<Reader> {
        catalogue::readers(&cx.fs, self.home.as_ref(), session)
    }

    /// The variables a binding's key combination uses in `session`.
    pub fn binding_key_variables(
        &self,
        cx: &Context,
        session: Session,
    ) -> std::collections::BTreeSet<String> {
        catalogue::binding_key_variables(&cx.fs, self.home.as_ref(), session)
    }

    /// For each variable, the directives that take it as an argument in
    /// `session`.
    pub fn directive_variables(
        &self,
        cx: &Context,
        session: Session,
    ) -> BTreeMap<String, std::collections::BTreeSet<String>> {
        catalogue::directive_variables(&cx.fs, self.home.as_ref(), session)
    }
}

/// The resource lines XRES-001 reports (keys nothing installed reads), as
/// (session, path, line): CFG-013 leaves those keys to it.
pub(crate) fn unread_key_lines(cx: &Context) -> HashSet<(Session, String, u32)> {
    let mut out = HashSet::new();
    for proposal in keys::unknown(cx).unwrap_or_default() {
        for session in &proposal.finding.sessions {
            for evidence in &proposal.finding.evidence {
                if let (Some(path), Some(line)) = (&evidence.path, evidence.line) {
                    out.insert((*session, path.clone(), line));
                }
            }
        }
    }
    out
}

/// A finding with its sessions, one piece of evidence and one fix.
pub(crate) fn finding(
    id: CheckId,
    severity: Severity,
    sessions: &[Session],
    message: String,
    evidence: Evidence,
    class: FixClass,
    fix: impl Into<String>,
) -> Finding {
    Finding::new(id, severity, message)
        .with_sessions(sessions)
        .with_evidence(evidence)
        .with_fix(class, fix)
}

/// Evidence at a file and line, with a note.
pub(crate) fn at(path: &str, line: u32, note: impl Into<String>) -> Evidence {
    Evidence::file(path).at_line(line).with_note(note)
}

/// A proposal: the finding and its edits, or none.
pub(crate) fn proposal(finding: Finding, edits: Option<Vec<FileEdit>>) -> Proposal {
    Proposal {
        finding,
        repair: edits.map_or(Repair::None, Repair::Edits),
    }
}

/// Text for messages: invalid UTF-8 shown as U+FFFD.
pub(crate) fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Whether a byte is a blank on a resource line.
fn is_blank(b: u8) -> bool {
    b == b' ' || b == b'\t'
}

/// The bytes of `key` at the start of physical line `line` (after blanks),
/// when the line reads the key, optional blanks and `:`.
pub(crate) fn key_range(source: &Source, line: u32, key: &[u8]) -> Option<Range<usize>> {
    let range = source.line_range(line);
    let bytes = &source.bytes[range.clone()];
    let start = bytes.iter().position(|&b| !is_blank(b))?;
    let rest = bytes[start..].strip_prefix(key)?;
    let after = rest.iter().position(|&b| !is_blank(b))?;
    (rest[after] == b':').then(|| range.start + start..range.start + start + key.len())
}

/// Where the value starts on a line that [`key_range`] reads: after the
/// colon and the blanks that follow it.
pub(crate) fn value_start(source: &Source, line: u32, key: &[u8]) -> Option<usize> {
    let key = key_range(source, line, key)?;
    let line_end = source.line_range(line).end;
    let colon = key.end
        + source.bytes[key.end..line_end]
            .iter()
            .position(|&b| b == b':')?;
    let mut at = colon + 1;
    while at < line_end && is_blank(source.bytes[at]) {
        at += 1;
    }
    Some(at)
}

/// An edit replacing `range` of `path` by `with`.
pub(crate) fn splice(path: &str, source: &Source, range: Range<usize>, with: Vec<u8>) -> FileEdit {
    FileEdit {
        path: path.to_owned(),
        edit: Edit::Splice {
            expect: source.bytes[range.clone()].to_vec(),
            range,
            with,
        },
    }
}

/// The first component of a dotted key.
pub(crate) fn first_component(key: &[u8]) -> &[u8] {
    key.split(|&b| b == b'.').next().unwrap_or_default()
}

#[cfg(test)]
mod check_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn infos_match_the_docs() {
        for check in checks() {
            let info = check.info();
            let doc = crate::docs::doc(info.id).unwrap();
            assert!(
                doc.starts_with(&format!("# {}: {}\n", info.id, info.title)),
                "{}",
                info.id
            );
            assert!(doc.contains("| Status | implemented |"), "{}", info.id);
        }
        let ids: Vec<String> = checks().iter().map(|c| c.info().id.to_string()).collect();
        assert_eq!(
            ids,
            [
                "XRES-001", "XRES-002", "XRES-003", "XRES-004", "XRES-005", "XRES-006", "XRES-007",
                "XRES-008"
            ]
        );
    }

    #[test]
    fn findings_keep_only_the_installed_sessions() {
        let both = Finding::new(UnknownKey::ID, Severity::Warning, "x").with_sessions(SESSIONS);
        let i3 = both.clone().with_sessions(&[Session::I3]);
        // Neither session installed: as the check made it.
        assert_eq!(
            only_installed(both.clone(), &[]).unwrap().sessions,
            SESSIONS
        );
        assert_eq!(
            only_installed(i3.clone(), &[]).unwrap().sessions,
            [Session::I3]
        );
        assert_eq!(
            only_installed(both.clone(), &[Session::Sway])
                .unwrap()
                .sessions,
            [Session::Sway]
        );
        assert_eq!(only_installed(both, SESSIONS).unwrap().sessions, SESSIONS);
        assert_eq!(only_installed(i3, &[Session::Sway]), None);
    }

    #[test]
    fn keys_and_values_are_found_on_their_lines() {
        let source = Source::new(b"! c\n  wm.a :  v\nwm.ab: x\n".to_vec());
        assert_eq!(key_range(&source, 2, b"wm.a"), Some(6..10));
        assert_eq!(value_start(&source, 2, b"wm.a"), Some(14));
        assert_eq!(key_range(&source, 3, b"wm.a"), None);
        assert_eq!(key_range(&source, 1, b"wm.a"), None);
    }
}
