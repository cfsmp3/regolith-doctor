//! The `compare` command: what changed for Regolith between two systems.
//!
//! Each side is a root directory, read exactly as `--root` reads it (with
//! a recording attached by `--from-snapshot`/`--to-snapshot`, or asking
//! the running session when the root is `/`), or a snapshot directory that
//! carries probe answers only. Every area projects one of the doctor's
//! models (apt sources or dnf repositories, dpkg status or rpm database,
//! the resolvers behind `keys`, `settings` and `session`, the check
//! registry, the probes' view) onto changes whose identity never involves
//! a line number. `compare` reads and never writes.

mod change;
mod findings;
mod keys;
mod live;
mod packages;
mod session;
mod settings;
mod sources;
mod system;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use doctor_core::installed::PackageSystem;
use doctor_core::probe::{LiveEnv, Probes, snapshot};
use doctor_core::registry::installed_sessions;
use doctor_core::{Context, ExitStatus, FileKind, RootFs, Session};
use serde::Serialize;

use crate::Failure;
use crate::cli::{Global, SessionArg};

pub use change::CompareArea;
use change::{Change, Skipped, Summary};

/// Version of the `compare --json` document.
const SCHEMA_VERSION: u32 = 1;

/// The `compare` arguments.
pub struct CompareArgs<'a> {
    /// The "before" side.
    pub from: &'a Path,
    /// The "after" side.
    pub to: &'a Path,
    /// A recording for the "before" root.
    pub from_snapshot: Option<&'a Path>,
    /// A recording for the "after" root.
    pub to_snapshot: Option<&'a Path>,
    /// The areas asked for; all of them when empty.
    pub areas: &'a [CompareArea],
    /// The session per-session changes are about.
    pub session: SessionArg,
    /// Lift the relevance filters.
    pub all: bool,
    /// Whether the global `--root` or `--snapshot` was given.
    pub root_or_snapshot_given: bool,
}

/// One side of the comparison.
struct Side {
    /// `from` or `to`, for messages.
    label: &'static str,
    /// The root, as given made absolute; `None` for a snapshot side.
    root: Option<PathBuf>,
    /// The recording, as given made absolute.
    snapshot: Option<PathBuf>,
    /// The root's files.
    fs: Option<RootFs>,
    /// Whether the root is `/`.
    slash: bool,
    /// The probe answers, once known.
    probes: Arc<Probes>,
}

impl Side {
    /// Whether the side asks the running session: the root `/` without a
    /// recording.
    fn is_live(&self) -> bool {
        self.slash && self.snapshot.is_none()
    }

    /// Whether the side carries session data: a recording, or a running
    /// session that answered.
    fn has_session_data(&self) -> bool {
        self.probes.has_session_data()
    }
}

fn absolute(path: &Path) -> Result<PathBuf, Failure> {
    std::path::absolute(path)
        .map_err(|e| Failure::Error(format!("cannot make {} absolute: {e}", path.display())))
}

fn load(dir: &Path) -> Result<Arc<Probes>, Failure> {
    let recording = snapshot::load(dir).map_err(|e| Failure::Error(e.to_string()))?;
    Ok(Arc::new(Probes::replay(recording)))
}

/// Opens one side: a directory holding a regular file `snapshot.json` is a
/// snapshot side, any other directory a root side.
fn open(label: &'static str, path: &Path, attached: Option<&Path>) -> Result<Side, Failure> {
    if !path.is_dir() {
        return Err(Failure::Error(format!(
            "the --{label} side {} is not a directory",
            path.display()
        )));
    }
    let document = path.join(snapshot::FILE_NAME);
    let is_snapshot = std::fs::symlink_metadata(&document).is_ok_and(|m| m.is_file());
    if is_snapshot {
        if attached.is_some() {
            return Err(Failure::Error(format!(
                "--{label}-snapshot pairs a recording with a root, but {} is a snapshot",
                path.display()
            )));
        }
        return Ok(Side {
            label,
            root: None,
            snapshot: Some(absolute(path)?),
            fs: None,
            slash: false,
            probes: load(path)?,
        });
    }
    let fs = RootFs::new(path).map_err(|e| Failure::Error(e.to_string()))?;
    let slash = std::fs::canonicalize(path).is_ok_and(|p| p == Path::new("/"));
    let (snapshot, probes) = match attached {
        Some(dir) => (Some(absolute(dir)?), load(dir)?),
        None => (None, Arc::new(Probes::off())),
    };
    Ok(Side {
        label,
        root: Some(absolute(path)?),
        snapshot,
        fs: Some(fs),
        slash,
        probes,
    })
}

/// The home given (`--home`, or `$HOME` when a root side is `/`), and the
/// home both root sides use: the one given, when it is a directory in
/// every root side.
fn home(global: &Global, sides: &[&Side]) -> (Option<PathBuf>, Option<PathBuf>) {
    let slash = sides.iter().any(|s| s.slash);
    let candidate = doctor_core::invocation::home(global.home.as_deref(), slash);
    let roots: Vec<&RootFs> = sides.iter().filter_map(|s| s.fs.as_ref()).collect();
    let usable = candidate.as_ref().filter(|home| {
        !roots.is_empty()
            && roots
                .iter()
                .all(|fs| matches!(fs.kind(home), Ok(FileKind::Dir)))
    });
    (candidate.clone(), usable.cloned())
}

/// How one side is described in the document.
#[derive(Debug, Serialize)]
struct SideDoc {
    root: Option<String>,
    snapshot: Option<String>,
    home: Option<String>,
    session: Option<Session>,
}

impl SideDoc {
    fn new(side: &Side, home: Option<&Path>) -> SideDoc {
        let text = |p: &Path| p.to_string_lossy().into_owned();
        SideDoc {
            root: side.root.as_deref().map(text),
            snapshot: side.snapshot.as_deref().map(text),
            home: home.filter(|_| side.fs.is_some()).map(text),
            session: side.probes.session(),
        }
    }
}

/// The `compare --json` document.
#[derive(Debug, Serialize)]
struct Document {
    schema_version: u32,
    from: SideDoc,
    to: SideDoc,
    areas: Vec<CompareArea>,
    skipped: Vec<Skipped>,
    changes: Vec<Change>,
    summary: Summary,
}

/// Reads one side's model, naming the side when it cannot be read.
fn side<T>(side: &Side, model: Result<T, String>) -> Result<T, Failure> {
    model.map_err(|e| Failure::Error(format!("cannot read the --{} side: {e}", side.label)))
}

/// Both sides' contexts, for the areas that read files.
struct Roots<'a> {
    from: (&'a Side, Context),
    to: (&'a Side, Context),
    /// The sessions per-session changes are computed for: both, except a
    /// session installed on one side only.
    sessions: Vec<Session>,
}

impl Roots<'_> {
    /// The package system of each side, `from` first, by its os-release
    /// file.
    fn package_systems(&self) -> Result<[PackageSystem; 2], Failure> {
        let system = |(side, cx): &(&Side, Context)| {
            self::side(side, PackageSystem::of(&cx.fs).map_err(|e| e.to_string()))
        };
        Ok([system(&self.from)?, system(&self.to)?])
    }

    /// Whether both sides keep their packages with rpm.
    fn both_rpm(&self) -> Result<bool, Failure> {
        Ok(self.package_systems()? == [PackageSystem::Rpm; 2])
    }

    /// Why an area that reads files cannot be compared between these two
    /// roots: `packages` and `sources` compare one package system's
    /// records, so the sides must keep their packages with the same one
    /// (`package-systems-differ`); on rpm systems `sources` reads dnf's
    /// configuration as the DNF checks do, which they do not do for the
    /// RHEL family (`needs-fedora`).
    fn unmet(&self, area: CompareArea) -> Result<Option<&'static str>, Failure> {
        if !matches!(area, CompareArea::Packages | CompareArea::Sources) {
            return Ok(None);
        }
        Ok(match self.package_systems()? {
            [PackageSystem::Dpkg, PackageSystem::Dpkg] => None,
            [PackageSystem::Rpm, PackageSystem::Rpm] if area == CompareArea::Packages => None,
            [PackageSystem::Rpm, PackageSystem::Rpm] => {
                let reads = |(side, cx): &(&Side, Context)| {
                    self::side(
                        side,
                        doctor_checks::dnf::reads_repositories(&cx.fs).map_err(|e| e.to_string()),
                    )
                };
                (!(reads(&self.from)? && reads(&self.to)?)).then_some(NEEDS_FEDORA)
            }
            _ => Some(PACKAGE_SYSTEMS_DIFFER),
        })
    }
}

/// The reason for skipping `packages` and `sources` when one side keeps
/// its packages with dpkg and the other with rpm.
const PACKAGE_SYSTEMS_DIFFER: &str = "package-systems-differ";

/// The reason for skipping `sources` on an rpm system whose dnf
/// configuration the DNF checks do not read (the RHEL family).
const NEEDS_FEDORA: &str = "needs-fedora";

fn context(side: &Side, fs: &RootFs, home: Option<&Path>) -> Context {
    Context {
        fs: fs.clone(),
        home: home.map(Path::to_path_buf),
        user: None,
        probes: Arc::clone(&side.probes),
        runs: Arc::default(),
    }
}

/// Compares one area that reads files.
fn compare_roots(
    area: CompareArea,
    roots: &Roots<'_>,
    all: bool,
    persisting: &mut Vec<Vec<Session>>,
    skipped: &mut Vec<Skipped>,
) -> Result<Vec<Change>, Failure> {
    let ((a_side, a), (b_side, b)) = (&roots.from, &roots.to);
    let sessions = &roots.sessions;
    Ok(match area {
        CompareArea::System => system::diff(
            &side(a_side, system::read(a))?,
            &side(b_side, system::read(b))?,
        ),
        CompareArea::Packages => {
            let read = if roots.both_rpm()? {
                packages::read_rpm
            } else {
                packages::read
            };
            packages::diff(&side(a_side, read(a))?, &side(b_side, read(b))?, all)
        }
        CompareArea::Sources if roots.both_rpm()? => sources::diff_dnf(
            &side(a_side, sources::read_dnf(a))?,
            &side(b_side, sources::read_dnf(b))?,
            all,
        ),
        CompareArea::Sources => sources::diff(
            &side(a_side, sources::read(a))?,
            &side(b_side, sources::read(b))?,
            all,
        ),
        CompareArea::Keys => keys::diff(&keys::read(a), &keys::read(b), sessions),
        CompareArea::Settings => settings::diff(
            &side(a_side, settings::read(a, sessions))?,
            &side(b_side, settings::read(b, sessions))?,
            all,
        ),
        CompareArea::Session => session::diff(
            &side(a_side, session::read(a))?,
            &side(b_side, session::read(b))?,
            sessions,
        ),
        CompareArea::Findings => {
            let found = findings::diff(&findings::read(a), &findings::read(b));
            persisting.extend(found.persisting);
            skipped.extend(found.skipped);
            found.changes
        }
        CompareArea::Live => Vec::new(),
    })
}

/// Runs `compare`.
pub fn compare(global: &Global, args: &CompareArgs<'_>) -> Result<ExitStatus, Failure> {
    if args.root_or_snapshot_given {
        return Err(Failure::Error(
            "compare takes its sides from --from and --to; --root and --snapshot cannot be used with it"
                .into(),
        ));
    }
    if global.user.is_some() {
        return Err(Failure::NotImplemented("`--user`".into()));
    }
    let mut from = open("from", args.from, args.from_snapshot)?;
    let mut to = open("to", args.to, args.to_snapshot)?;
    let (candidate, home) = home(global, &[&from, &to]);
    let mut skipped = Vec::new();
    if candidate.is_some() && home.is_none() && (from.fs.is_some() || to.fs.is_some()) {
        skipped.push(Skipped::area(None, "no-home"));
    }
    // The running session is asked once, even when both sides are `/`, and
    // with the home `check` would give it (where `.Xauthority` is found).
    if from.is_live() || to.is_live() {
        let live = Arc::new(Probes::live(LiveEnv::from_process(), candidate, true));
        for side in [&mut from, &mut to] {
            if side.is_live() {
                side.probes = Arc::clone(&live);
            }
        }
    }
    let wanted: Vec<CompareArea> = CompareArea::ALL
        .into_iter()
        .filter(|a| args.areas.is_empty() || args.areas.contains(a))
        .collect();
    let roots = match (&from.fs, &to.fs) {
        (Some(a), Some(b)) => {
            let (x, y) = (installed_sessions(a), installed_sessions(b));
            let sessions = [Session::I3, Session::Sway]
                .into_iter()
                .filter(|s| x.contains(s) == y.contains(s))
                .collect();
            Some(Roots {
                from: (&from, context(&from, a, home.as_deref())),
                to: (&to, context(&to, b, home.as_deref())),
                sessions,
            })
        }
        _ => None,
    };
    let mut areas = Vec::new();
    let mut changes = Vec::new();
    let mut persisting = Vec::new();
    for area in wanted {
        if area.needs_root() {
            let Some(roots) = &roots else {
                skipped.push(Skipped::area(Some(area), "needs-root"));
                continue;
            };
            if let Some(reason) = roots.unmet(area)? {
                skipped.push(Skipped::area(Some(area), reason));
                continue;
            }
            changes.extend(compare_roots(
                area,
                roots,
                args.all,
                &mut persisting,
                &mut skipped,
            )?);
        } else {
            if !from.has_session_data() || !to.has_session_data() {
                skipped.push(Skipped::area(Some(area), "needs-session"));
                continue;
            }
            let found = live::diff(&from.probes, &to.probes);
            changes.extend(found.changes);
            skipped.extend(found.skipped);
        }
        areas.push(area);
    }
    let selected = args.session.session();
    changes.retain(|c| c.shown_for(selected));
    change::sort(&mut changes);
    skipped.sort();
    skipped.dedup();
    let persisting = areas.contains(&CompareArea::Findings).then(|| {
        persisting
            .iter()
            .filter(|sessions| {
                selected.is_none_or(|s| sessions.is_empty() || sessions.contains(&s))
            })
            .count()
    });
    let summary = Summary::new(&changes, persisting);
    let document = Document {
        schema_version: SCHEMA_VERSION,
        from: SideDoc::new(&from, home.as_deref()),
        to: SideDoc::new(&to, home.as_deref()),
        areas,
        skipped,
        changes,
        summary,
    };
    if global.json {
        crate::print_json(&document)?;
    } else {
        print_text(&document);
    }
    // Status 1 says the two sides differ. When every area asked for was
    // skipped nothing was compared, and status 0 would say they agree.
    Ok(if !document.changes.is_empty() {
        ExitStatus::Warnings
    } else if document.areas.is_empty() {
        ExitStatus::Failure
    } else {
        ExitStatus::Clean
    })
}

/// What an area-level reason means, for the text form.
fn explain(skipped: &Skipped) -> Option<&'static str> {
    if skipped.check.is_some() || skipped.probe.is_some() {
        return None;
    }
    Some(match (skipped.area, skipped.reason.as_str()) {
        (None, "no-home") => "the home is not a directory in every root side",
        (Some(_), "needs-root") => "a snapshot side has no files",
        (Some(_), "needs-session") => "a side has no session data",
        (Some(_), PACKAGE_SYSTEMS_DIFFER) => {
            "one side keeps its packages with dpkg, the other with rpm"
        }
        (Some(CompareArea::Sources), NEEDS_FEDORA) => {
            "a side is in the RHEL family, whose dnf configuration is not read"
        }
        _ => return None,
    })
}

/// The areas skipped as a whole, in area order.
fn skipped_areas(doc: &Document) -> Vec<&'static str> {
    doc.skipped
        .iter()
        .filter(|s| s.check.is_none() && s.probe.is_none())
        .filter_map(|s| s.area.map(CompareArea::name))
        .collect()
}

fn describe(name: &str, side: &SideDoc) -> String {
    let what = match (&side.root, &side.snapshot) {
        (Some(root), Some(snapshot)) => format!("root {root} with snapshot {snapshot}"),
        (Some(root), None) => format!("root {root}"),
        (None, Some(snapshot)) => format!("snapshot {snapshot}"),
        (None, None) => "nothing".to_owned(),
    };
    let home = side
        .home
        .as_deref()
        .map(|h| format!(", home {h}"))
        .unwrap_or_default();
    let session = side
        .session
        .map(|s| format!(", session {s}"))
        .unwrap_or_default();
    format!("{name}: {what}{home}{session}")
}

fn print_text(doc: &Document) {
    println!("{}", describe("from", &doc.from));
    println!("{}", describe("to", &doc.to));
    for area in &doc.areas {
        println!("{}", area.name());
        for c in doc.changes.iter().filter(|c| c.area == *area) {
            let session = c.session.map(|s| format!(" [{s}]")).unwrap_or_default();
            println!(
                "  {} {}{session}: {} -> {}",
                c.kind, c.key, c.before, c.after
            );
        }
    }
    for s in &doc.skipped {
        let area = s.area.map_or("home", CompareArea::name);
        let what = s
            .check
            .as_deref()
            .or(s.probe.as_deref())
            .map(|w| format!(" {w}"))
            .unwrap_or_default();
        let why = explain(s).map(|w| format!(" ({w})")).unwrap_or_default();
        println!("skipped {area}{what}: {}{why}", s.reason);
    }
    println!("{}", summary_line(doc));
}

/// The last line of the text form: the changes, or `nothing compared`
/// when every area asked for was skipped, then the areas skipped, so that
/// a skipped area never reads as one without changes.
fn summary_line(doc: &Document) -> String {
    let skipped = skipped_areas(doc);
    let mut line = if doc.areas.is_empty() {
        "nothing compared".to_owned()
    } else {
        let total = doc.summary.total();
        let mut line = format!("{total} change{}", if total == 1 { "" } else { "s" });
        let parts = doc.summary.describe();
        if !parts.is_empty() {
            line.push_str(&format!(" ({})", parts.join("; ")));
        }
        if let Some(n) = doc.summary.persisting() {
            line.push_str(&format!(
                ", {n} finding{} persisting",
                if n == 1 { "" } else { "s" }
            ));
        }
        line
    };
    if !skipped.is_empty() {
        line.push_str(&format!("; skipped: {}", skipped.join(", ")));
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn document(areas: &[CompareArea], skipped: Vec<Skipped>, changes: Vec<Change>) -> Document {
        let side = || SideDoc {
            root: Some("/".into()),
            snapshot: None,
            home: None,
            session: None,
        };
        let persisting = areas.contains(&CompareArea::Findings).then_some(2);
        Document {
            schema_version: SCHEMA_VERSION,
            from: side(),
            to: side(),
            areas: areas.to_vec(),
            summary: Summary::new(&changes, persisting),
            skipped,
            changes,
        }
    }

    #[test]
    fn a_run_whose_areas_were_all_skipped_compared_nothing() {
        let doc = document(
            &[],
            vec![
                Skipped::area(Some(CompareArea::Packages), PACKAGE_SYSTEMS_DIFFER),
                Skipped::area(Some(CompareArea::Sources), NEEDS_FEDORA),
            ],
            Vec::new(),
        );
        assert_eq!(
            summary_line(&doc),
            "nothing compared; skipped: packages, sources"
        );
        assert_eq!(
            explain(&doc.skipped[0]),
            Some("one side keeps its packages with dpkg, the other with rpm")
        );
        assert_eq!(
            explain(&doc.skipped[1]),
            Some("a side is in the RHEL family, whose dnf configuration is not read")
        );
    }

    #[test]
    fn skipped_areas_follow_the_changes_but_checks_and_probes_do_not() {
        let change = Change::new(
            CompareArea::System,
            "changed",
            "regolith",
            json!("3.4"),
            json!("3.5"),
        );
        let check = Skipped {
            area: Some(CompareArea::Findings),
            check: Some("APT-001".into()),
            probe: None,
            reason: "needs-dpkg".into(),
        };
        let doc = document(
            &[CompareArea::System, CompareArea::Findings],
            vec![
                Skipped::area(None, "no-home"),
                Skipped::area(Some(CompareArea::Sources), NEEDS_FEDORA),
                check.clone(),
            ],
            vec![change],
        );
        assert_eq!(
            summary_line(&doc),
            "1 change (system: changed 1), 2 findings persisting; skipped: sources"
        );
        assert_eq!(explain(&check), None);
        assert_eq!(
            explain(&doc.skipped[0]),
            Some("the home is not a directory in every root side")
        );
        // Without a skipped area the line is what it always was.
        let doc = document(&[CompareArea::System], Vec::new(), Vec::new());
        assert_eq!(summary_line(&doc), "0 changes");
    }

    #[test]
    fn every_area_reason_is_explained_and_no_other() {
        let area = |area, reason| explain(&Skipped::area(area, reason));
        assert_eq!(
            area(Some(CompareArea::Keys), "needs-root"),
            Some("a snapshot side has no files")
        );
        assert_eq!(
            area(Some(CompareArea::Live), "needs-session"),
            Some("a side has no session data")
        );
        // A reason that only means something for another area, or for
        // none, gets no explanation.
        assert_eq!(area(Some(CompareArea::Packages), NEEDS_FEDORA), None);
        assert_eq!(area(None, "needs-root"), None);
        let probe = Skipped {
            area: Some(CompareArea::Live),
            check: None,
            probe: Some("wm.bars".into()),
            reason: "probe-not-ok".into(),
        };
        assert_eq!(explain(&probe), None);
    }

    #[test]
    fn a_side_is_described_by_what_it_is_made_of() {
        let side = |root: Option<&str>, snapshot: Option<&str>, home: Option<&str>| SideDoc {
            root: root.map(str::to_owned),
            snapshot: snapshot.map(str::to_owned),
            home: home.map(str::to_owned),
            session: root.and(snapshot).map(|_| Session::Sway),
        };
        assert_eq!(
            describe(
                "from",
                &side(Some("/srv/a"), Some("/srv/s"), Some("/home/u"))
            ),
            "from: root /srv/a with snapshot /srv/s, home /home/u, session sway"
        );
        assert_eq!(describe("to", &side(Some("/"), None, None)), "to: root /");
        assert_eq!(
            describe("to", &side(None, Some("/srv/s"), None)),
            "to: snapshot /srv/s"
        );
        assert_eq!(describe("to", &side(None, None, None)), "to: nothing");
    }
}
