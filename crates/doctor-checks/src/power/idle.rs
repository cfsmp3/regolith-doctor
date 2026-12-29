//! PWR-004 (idle or sleep handled twice, and the swayidle file Regolith's
//! swayidle reads) and PWR-005 (idle suspend and the lock before sleep
//! that the settings ask for but nothing does).

use doctor_core::fix::{Edit, FileEdit, Proposal, Repair};
use doctor_core::gsettings::Resolved;
use doctor_core::gvariant::Value;
use doctor_core::session::desktop::{exec_program, unescape};
use doctor_core::session::env::Scope;
use doctor_core::session::{autostart, join};
use doctor_core::wm;
use doctor_core::{CheckError, Evidence, FileKind, FixClass, FsError, Session, Severity};

use super::swayidle::{self, Keyword, Outcome, Search};
use super::units;
use super::{
    Facts, IdleTwice, Judged, LOCKDOWN, POWER, SCREENSAVER, SleepNotDone, Sway, finding, gsd_power,
    idle_monitor, powerd_before_lock_setting, screensaver, setting_evidence,
};

/// The X11 lockers that handle idle and sleep beside gnome-flashback.
const LOCKERS: [&str; 5] = [
    "xss-lock",
    "xautolock",
    "xidlehook",
    "xscreensaver",
    "light-locker",
];

/// Where the fix moves a swayidle file: beside it, under this name.
fn disabled_path(dir: &str) -> String {
    join(dir, &format!("config{}", super::units::DISABLED_SUFFIX))
}

/// A second idle program a session starts.
pub(super) struct Extra {
    /// Its program's base name.
    program: String,
    /// The `exec` statement, or the autostart entry's `Exec` line.
    pub evidence: Evidence,
    /// Its words, the program first.
    pub words: Vec<String>,
    /// The environment scope it starts in.
    pub scope: Scope,
}

impl Extra {
    /// Whether its command passes `-C`.
    fn own_file(&self) -> bool {
        units::passes_config(&self.words)
    }

    /// Whether its command carries a `before-sleep` command.
    fn before_sleep(&self) -> bool {
        self.words.iter().skip(1).any(|w| w == "before-sleep")
    }
}

/// The idle programs among `programs` that a session starts: from the
/// effective `exec`/`exec_always` statements of its window manager
/// configuration, and from the autostart entries that start.
pub(super) fn extras(
    facts: &Facts,
    world: &wm::World,
    judged: &Judged,
    programs: &[&str],
) -> Result<Vec<Extra>, CheckError> {
    let session = judged.info.session;
    let mut out = Vec::new();
    let config = world.config(&facts.fs, session);
    for exec in &config.execs {
        if programs.contains(&exec.program.as_str()) {
            out.push(Extra {
                program: exec.program.clone(),
                evidence: Evidence::file(&exec.origin.path).at_line(exec.origin.line),
                words: wm::program_words(&exec.command),
                scope: Scope::WindowManager,
            });
        }
    }
    for item in autostart::evaluate(&facts.inputs, &judged.model)? {
        // A started item always has its winning entry.
        let Some(entry) = item.winner.as_ref().filter(|_| item.started()) else {
            continue;
        };
        let Some(exec) = entry.keys.get("Exec") else {
            continue;
        };
        let command = unescape(&exec.value);
        let Some(program) = exec_program(&command) else {
            continue;
        };
        let base = program.rsplit('/').next().unwrap_or_default().to_owned();
        if !programs.contains(&base.as_str()) {
            continue;
        }
        out.push(Extra {
            program: base,
            evidence: Evidence::file(&entry.path).at_line(exec.line),
            words: units::command_words(&command),
            scope: Scope::Session,
        });
    }
    Ok(out)
}

/// The swayidle file Regolith's swayidle reads, and what it does.
pub(super) struct SwayFile {
    pub path: String,
    pub outcome: Outcome,
    /// Every readable file of the search order in the home.
    home_files: Vec<String>,
    /// Whether the file itself is in the home.
    in_home: bool,
}

/// The sway session as the two checks see it.
struct SwayView {
    state: Sway,
    file: Option<SwayFile>,
    extras: Vec<Extra>,
}

/// The i3 session as the two checks see it.
struct I3View {
    /// Whether gnome-flashback's screensaver runs, and why not.
    screensaver: Result<(), Evidence>,
    extras: Vec<Extra>,
}

/// What the checks judge, per session.
struct Analysis {
    i3: Option<I3View>,
    sway: Option<SwayView>,
}

/// The search order for a swayidle started in a scope of the session,
/// when the run has a home and the scope's `XDG_CONFIG_HOME` is known.
pub(super) fn search(facts: &Facts, judged: &Judged, scope: Scope) -> Option<Search> {
    let home = facts.home.as_deref()?;
    let vars = judged.model.env.scope(scope);
    Search::new(home, swayidle::lookup(vars, "XDG_CONFIG_HOME"))
}

/// Reads a file the session user may read; `None` when the doctor itself
/// may not.
pub(super) fn read_file(facts: &Facts, path: &str) -> Result<Option<Vec<u8>>, FsError> {
    match facts.fs.read(path) {
        Ok(bytes) => Ok(bytes),
        Err(FsError::Io { source, .. })
            if source.kind() == std::io::ErrorKind::PermissionDenied =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

pub(super) fn sway_file(facts: &Facts, judged: &Judged) -> Result<Option<SwayFile>, FsError> {
    let (Some(home), Some(search)) = (facts.home.as_deref(), search(facts, judged, Scope::Session))
    else {
        return Ok(None);
    };
    let account = facts.account.as_ref();
    let Some(path) = search.file(&facts.fs, account)? else {
        return Ok(None);
    };
    if facts.fs.kind(&path)? != FileKind::File {
        return Ok(None);
    }
    let Some(bytes) = read_file(facts, &path)? else {
        return Ok(None);
    };
    let vars = judged.model.env.scope(Scope::Session);
    let outcome = swayidle::parse(&bytes, &|name| swayidle::lookup(vars, name));
    Ok(Some(SwayFile {
        in_home: swayidle::in_home(home, &path),
        home_files: search.home_files(&facts.fs, home, account)?,
        path,
        outcome,
    }))
}

fn analyse(facts: &Facts) -> Result<Analysis, CheckError> {
    let home = facts.home.as_deref();
    let world = wm::World::read(&facts.fs, home);
    let i3 = match facts.session(Session::I3) {
        Some(judged) => Some(I3View {
            screensaver: screensaver(facts, &judged.info)?,
            extras: extras(facts, &world, judged, &LOCKERS)?,
        }),
        None => None,
    };
    let sway = match facts.session(Session::Sway) {
        Some(judged) => {
            let state = Sway::read(facts)?;
            let file = if state.reads_default_file() {
                sway_file(facts, judged)?
            } else {
                None
            };
            Some(SwayView {
                state,
                file,
                extras: extras(facts, &world, judged, &["swayidle"])?,
            })
        }
        None => None,
    };
    Ok(Analysis { i3, sway })
}

/// The moves that set every readable home file of the search order aside.
fn moves(files: &[String]) -> Vec<FileEdit> {
    files
        .iter()
        .map(|path| {
            let dir = path.rsplit_once('/').map_or("/", |(d, _)| d);
            FileEdit {
                path: path.clone(),
                edit: Edit::Move {
                    to: disabled_path(if dir.is_empty() { "/" } else { dir }),
                },
            }
        })
        .collect()
}

/// The guided move of a fatal or replacing file, or the advice for a file
/// no fix moves.
fn file_fix(file: &SwayFile) -> (Repair, FixClass, String) {
    if file.in_home && !file.home_files.is_empty() {
        let list = file
            .home_files
            .iter()
            .map(|p| {
                format!(
                    "{p} to {}",
                    disabled_path(p.rsplit_once('/').map_or("/", |(d, _)| d))
                )
            })
            .collect::<Vec<_>>()
            .join(", and ");
        let back = if file.home_files.len() == 1 {
            "it"
        } else {
            "them"
        };
        (
            Repair::Edits(moves(&file.home_files)),
            FixClass::Guided,
            format!(
                "Move {list}, so that Regolith's swayidle reads no file of the home at its next start; `regolith-doctor undo` moves {back} back."
            ),
        )
    } else {
        (
            Repair::None,
            FixClass::ReportOnly,
            format!(
                "Correct {} by hand (as root for a system file); the doctor moves only files of the home.",
                file.path
            ),
        )
    }
}

/// The note of a judged line.
fn line_note(keyword: Keyword) -> String {
    if keyword.replaces() {
        format!(
            "replaces the {} command regolith-powerd gives swayidle",
            keyword.name()
        )
    } else {
        format!("adds a {} handler to regolith-powerd's", keyword.name())
    }
}

/// PWR-004's findings about the swayidle file.
fn file_findings(file: &SwayFile) -> Option<Proposal> {
    let session = Session::Sway;
    match &file.outcome {
        Outcome::Fatal {
            line,
            written,
            first_word,
            why,
        } => {
            let keyword = match first_word {
                Some(word) => format!(
                    "the line begins with a space, so swayidle reads it as a timeout line (its first word is \"{word}\")"
                ),
                None => format!("the keyword \"{written}\""),
            };
            let (repair, class, fix) = file_fix(file);
            Some(Proposal {
                finding: finding(
                    IdleTwice::ID,
                    Severity::Error,
                    session,
                    "config-fatal",
                    format!(
                        "Regolith's swayidle exits at start on {} line {line}: {keyword}, and {}; nothing dims, locks or suspends on idle in the sway session",
                        file.path,
                        why.explain()
                    ),
                    vec![Evidence::file(&file.path).at_line(*line)],
                    class,
                    fix,
                ),
                repair,
            })
        }
        Outcome::Lines(lines) if lines.is_empty() => None,
        Outcome::Lines(lines) => {
            let evidence: Vec<Evidence> = lines
                .iter()
                .map(|l| {
                    Evidence::file(&file.path)
                        .at_line(l.line)
                        .with_note(line_note(l.keyword))
                })
                .collect();
            let mut replaced: Vec<&str> = Vec::new();
            for l in lines.iter().filter(|l| l.keyword.replaces()) {
                if !replaced.contains(&l.keyword.name()) {
                    replaced.push(l.keyword.name());
                }
            }
            if replaced.is_empty() {
                Some(Proposal::manual(finding(
                    IdleTwice::ID,
                    Severity::Info,
                    session,
                    "config-adds",
                    format!(
                        "{} adds to the idle handling regolith-powerd sets up in the sway session: Regolith's swayidle reads it next to its own arguments",
                        file.path
                    ),
                    evidence,
                    FixClass::ReportOnly,
                    "Nothing to change if the extra handlers are wanted; otherwise remove their lines.",
                )))
            } else {
                let (repair, class, fix) = file_fix(file);
                Some(Proposal {
                    finding: finding(
                        IdleTwice::ID,
                        Severity::Warning,
                        session,
                        "config-replaces",
                        format!(
                            "{} replaces the {} command regolith-powerd gives its swayidle in the sway session, so Regolith's own handling of it no longer runs",
                            file.path,
                            replaced.join(", ")
                        ),
                        evidence,
                        class,
                        fix,
                    ),
                    repair,
                })
            }
        }
    }
}

/// PWR-004.
pub(super) fn pwr004(facts: &Facts) -> Result<Vec<Proposal>, CheckError> {
    let analysis = analyse(facts)?;
    let mut out = Vec::new();
    if let (Some(view), Some(judged)) = (&analysis.sway, facts.session(Session::Sway)) {
        if let Some(file) = &view.file {
            out.extend(file_findings(file));
        }
        if view.state.swayidle() {
            for extra in &view.extras {
                let mut evidence = vec![extra.evidence.clone()];
                if !extra.own_file() {
                    if let Some(search) = search(facts, judged, extra.scope) {
                        if let Some(path) = search.file(&facts.fs, facts.account.as_ref())? {
                            evidence.push(
                                Evidence::file(path)
                                    .with_note("the swayidle file this second swayidle reads too"),
                            );
                        }
                    }
                }
                out.push(Proposal::manual(finding(
                    IdleTwice::ID,
                    Severity::Warning,
                    Session::Sway,
                    "second-instance",
                    format!(
                        "{} starts a second swayidle in the sway session, next to the one regolith-powerd runs: idle, lock and sleep are handled twice",
                        at(&extra.evidence)
                    ),
                    evidence,
                    FixClass::ReportOnly,
                    "Remove the second swayidle, and set idle and lock times in the power settings that regolith-powerd follows.",
                )));
            }
        }
    }
    if let Some(view) = &analysis.i3 {
        if view.screensaver.is_ok() {
            for extra in &view.extras {
                out.push(Proposal::manual(finding(
                    IdleTwice::ID,
                    Severity::Warning,
                    Session::I3,
                    "second-instance",
                    format!(
                        "{} starts {} in the i3 session, next to gnome-flashback's screensaver: idle locking and the lock before sleep are handled twice",
                        at(&extra.evidence),
                        extra.program
                    ),
                    vec![extra.evidence.clone()],
                    FixClass::ReportOnly,
                    format!(
                        "Remove {}, or turn gnome-flashback's screensaver off (org.gnome.gnome-flashback screensaver) so only one of them locks.",
                        extra.program
                    ),
                )));
            }
        }
    }
    Ok(out)
}

/// `path:line` of an evidence item.
fn at(evidence: &Evidence) -> String {
    let path = evidence.path.as_deref().unwrap_or_default();
    match evidence.line {
        Some(line) => format!("{path}:{line}"),
        None => path.to_owned(),
    }
}

/// An integer setting's value.
fn integer(value: &Value) -> Option<i64> {
    match value {
        Value::Byte(v) => Some(i64::from(*v)),
        Value::Int16(v) => Some(i64::from(*v)),
        Value::Uint16(v) => Some(i64::from(*v)),
        Value::Int32(v) => Some(i64::from(*v)),
        Value::Uint32(v) => Some(i64::from(*v)),
        Value::Int64(v) => Some(*v),
        Value::Uint64(v) => i64::try_from(*v).ok(),
        Value::Variant(inner) => integer(inner),
        _ => None,
    }
}

/// A power source whose settings ask for suspend or hibernate on idle.
struct Source {
    /// `AC` or `battery`.
    name: &'static str,
    kind: Resolved,
    kind_key: &'static str,
    timeout: Resolved,
    timeout_key: &'static str,
}

/// The power sources whose idle action counts in a session.
fn sources(facts: &Facts, judged: &Judged) -> Vec<Source> {
    let mut out = Vec::new();
    for (name, kind_key, timeout_key) in [
        ("AC", "sleep-inactive-ac-type", "sleep-inactive-ac-timeout"),
        (
            "battery",
            "sleep-inactive-battery-type",
            "sleep-inactive-battery-timeout",
        ),
    ] {
        let (Some(kind), Some(timeout)) = (
            facts.setting(&judged.info, POWER, kind_key),
            facts.setting(&judged.info, POWER, timeout_key),
        ) else {
            continue;
        };
        let asks = matches!(kind.value.as_str(), Some("suspend" | "hibernate"))
            && integer(&timeout.value).is_some_and(|t| t > 0);
        if asks {
            out.push(Source {
                name,
                kind,
                kind_key,
                timeout,
                timeout_key,
            });
        }
    }
    out
}

fn report(
    session: Session,
    kind: &str,
    severity: Severity,
    message: String,
    evidence: Vec<Evidence>,
    fix: String,
) -> Proposal {
    Proposal::manual(finding(
        SleepNotDone::ID,
        severity,
        session,
        kind,
        message,
        evidence,
        FixClass::ReportOnly,
        fix,
    ))
}

/// The `idle-suspend` finding of a session with no handler.
fn idle_suspend(session: Session, sources: &[Source], missing: Evidence) -> Proposal {
    let names: Vec<&str> = sources.iter().map(|s| s.name).collect();
    let on = names
        .iter()
        .map(|n| {
            if *n == "AC" {
                "on AC power"
            } else {
                "on battery"
            }
        })
        .collect::<Vec<_>>()
        .join(" and ");
    let mut evidence = Vec::new();
    for source in sources {
        evidence.push(setting_evidence(&source.kind, POWER, source.kind_key));
        evidence.push(setting_evidence(&source.timeout, POWER, source.timeout_key));
    }
    evidence.push(missing);
    report(
        session,
        "idle-suspend",
        Severity::Warning,
        format!(
            "The power settings ask the {session} session to suspend on idle {on}, but nothing in the session does it"
        ),
        evidence,
        format!(
            "Idle suspend {on} needs the missing piece the evidence names; or, if the machine should stay awake, set the idle action for {} to 'nothing'.",
            names.join(" and ")
        ),
    )
}

/// The request for a lock before sleep: the `ubuntu-lock-on-suspend`
/// value, true when the installed screensaver schema lacks the key.
/// `None` when no screensaver schema is installed: then nothing asks.
fn request(facts: &Facts, judged: &Judged) -> Option<(bool, Option<Resolved>)> {
    facts
        .settings
        .schema(SCREENSAVER)
        .filter(|schema| schema.path.is_some())?;
    Some(
        match facts.flag(&judged.info, SCREENSAVER, "ubuntu-lock-on-suspend") {
            Some((asked, resolved)) => (asked, Some(resolved)),
            None => (true, None),
        },
    )
}

/// Evidence of the request, when a value is in force.
fn request_evidence(resolved: &Option<Resolved>) -> Vec<Evidence> {
    resolved
        .iter()
        .map(|r| setting_evidence(r, SCREENSAVER, "ubuntu-lock-on-suspend"))
        .collect()
}

/// Whether gnome-flashback's screensaver locks before sleep in the i3
/// session, and the first thing that stops it.
fn flashback_locks(
    facts: &Facts,
    judged: &Judged,
    view: &I3View,
) -> Result<Result<(), Evidence>, FsError> {
    if let Err(evidence) = &view.screensaver {
        return Ok(Err(evidence.clone()));
    }
    match facts.flag(&judged.info, SCREENSAVER, "lock-enabled") {
        Some((true, _)) => {}
        Some((false, resolved)) => {
            return Ok(Err(setting_evidence(
                &resolved,
                SCREENSAVER,
                "lock-enabled",
            )));
        }
        None => {
            return Ok(Err(Evidence::file(
                "/usr/share/glib-2.0/schemas/org.gnome.desktop.screensaver.gschema.xml",
            )
            .with_note(format!(
                "{SCREENSAVER} lock-enabled is not an installed key"
            ))));
        }
    }
    if let Some((true, resolved)) = facts.flag(&judged.info, LOCKDOWN, "disable-lock-screen") {
        return Ok(Err(setting_evidence(
            &resolved,
            LOCKDOWN,
            "disable-lock-screen",
        )));
    }
    if facts.fs.kind(super::FLASHBACK_PAM)? != FileKind::File {
        return Ok(Err(Evidence::file(super::FLASHBACK_PAM).with_note(
            "gnome-flashback's screensaver locks only when this PAM file is a regular file",
        )));
    }
    Ok(Ok(()))
}

/// PWR-005.
pub(super) fn pwr005(facts: &Facts) -> Result<Vec<Proposal>, CheckError> {
    let analysis = analyse(facts)?;
    let mut out = Vec::new();
    if let (Some(view), Some(judged)) = (&analysis.i3, facts.session(Session::I3)) {
        let session = Session::I3;
        let sources = sources(facts, judged);
        if !sources.is_empty() && view.extras.is_empty() {
            let missing = match gsd_power(facts, &judged.info)? {
                Err(evidence) => Some(evidence),
                Ok(()) => idle_monitor(facts)?.err(),
            };
            if let Some(missing) = missing {
                out.push(idle_suspend(session, &sources, missing));
            }
        }
        if let Some((asked, resolved)) = request(facts, judged) {
            i3_lock(facts, judged, view, asked, &resolved, &mut out)?;
        }
    }
    if let (Some(view), Some(judged)) = (&analysis.sway, facts.session(Session::Sway)) {
        sway(facts, judged, view, &mut out);
    }
    Ok(out)
}

/// PWR-005's lock judgments in the i3 session.
fn i3_lock(
    facts: &Facts,
    judged: &Judged,
    view: &I3View,
    asked: bool,
    resolved: &Option<Resolved>,
    out: &mut Vec<Proposal>,
) -> Result<(), FsError> {
    let session = Session::I3;
    let flashback = flashback_locks(facts, judged, view)?;
    let locks = flashback.is_ok() || !view.extras.is_empty();
    if asked && !locks {
        let mut evidence = request_evidence(resolved);
        if let Err(failing) = flashback {
            evidence.push(failing);
        }
        out.push(report(
            session,
            "lock-before-sleep",
            Severity::Warning,
            "The settings ask for the screen to lock before the machine sleeps, but nothing locks it before sleep in the i3 session".into(),
            evidence,
            "Make the step the evidence names work; gnome-flashback's screensaver locks before sleep only with lock-enabled true and never reads ubuntu-lock-on-suspend.".into(),
        ));
    }
    if !asked && locks {
        let mut evidence = request_evidence(resolved);
        if let Some((_, lock)) = facts.flag(&judged.info, SCREENSAVER, "lock-enabled") {
            evidence.push(setting_evidence(&lock, SCREENSAVER, "lock-enabled"));
        }
        out.push(report(
            session,
            "lock-before-sleep-unasked",
            Severity::Info,
            "The settings ask for no lock before sleep, yet the i3 session locks before the machine sleeps: gnome-flashback follows lock-enabled, not ubuntu-lock-on-suspend".into(),
            evidence,
            "Set lock-enabled to false as well if the screen should not lock before sleep.".into(),
        ));
    }
    Ok(())
}

/// PWR-005's judgments in the sway session.
fn sway(facts: &Facts, judged: &Judged, view: &SwayView, out: &mut Vec<Proposal>) {
    let session = Session::Sway;
    // A fatal file means nothing idles: PWR-004 says so.
    if view.file.as_ref().is_some_and(|f| f.outcome.is_fatal()) {
        return;
    }
    let sources = sources(facts, judged);
    // why_not() is the evidence exactly when Regolith's swayidle does not run.
    let missing = view
        .state
        .why_not()
        .filter(|_| !sources.is_empty() && view.extras.is_empty());
    if let Some(missing) = missing {
        out.push(idle_suspend(session, &sources, missing));
    }
    let replaced = view
        .file
        .as_ref()
        .is_some_and(|f| f.outcome.replaces_before_sleep());
    if replaced || powerd_before_lock_setting(facts) {
        return;
    }
    let Some((asked, resolved)) = request(facts, judged) else {
        return;
    };
    let disabled = facts
        .flag(&judged.info, LOCKDOWN, "disable-lock-screen")
        .filter(|(on, _)| *on);
    let regolith = view.state.swayidle() && asked && disabled.is_none();
    let extra = view.extras.iter().any(Extra::before_sleep);
    if asked && !regolith && !extra {
        let mut evidence = request_evidence(&resolved);
        if let Some(why) = view.state.why_not() {
            evidence.push(why);
        } else if let Some((_, resolved)) = &disabled {
            evidence.push(setting_evidence(resolved, LOCKDOWN, "disable-lock-screen"));
        }
        out.push(report(
            session,
            "lock-before-sleep",
            Severity::Warning,
            "The settings ask for the screen to lock before the machine sleeps, but nothing locks it before sleep in the sway session".into(),
            evidence,
            "Make the step the evidence names work; regolith-powerd's swayidle locks before sleep when ubuntu-lock-on-suspend is true and the lock screen is not disabled.".into(),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_reader_distinguishes_missing_files_from_virtual_root_errors() {
        use std::fs::{Permissions, read, set_permissions};
        use std::os::unix::fs::PermissionsExt;

        use doctor_core::{Context, RootFs};

        use crate::session::fixture::{context, regolith};

        let tree = regolith("");
        tree.file(
            "/home/user/.config/swayidle/config",
            "timeout 15 'swaylock'\n",
        )
        .link("/broken", "/broken")
        .file("/unreadable", "timeout 15 'swaylock'\n");
        let path = tree.path("/unreadable");
        set_permissions(&path, Permissions::from_mode(0o000)).unwrap();
        let facts = Facts::gather(&context(&tree)).unwrap().unwrap();
        let judged = facts.session(Session::Sway).unwrap();
        let file = sway_file(&facts, judged).unwrap().unwrap();
        assert_eq!(file.path, "/home/user/.config/swayidle/config");
        assert!(file.in_home);
        assert!(matches!(file.outcome, Outcome::Lines(lines) if lines[0].line == 1));
        assert_eq!(read_file(&facts, "/absent").unwrap(), None);
        assert!(read_file(&facts, "/broken").is_err());
        assert_eq!(read_file(&facts, "/unreadable").unwrap(), read(path).ok());

        let cx = Context::new(RootFs::new(tree.root()).unwrap());
        let facts = Facts::gather(&cx).unwrap().unwrap();
        let judged = facts.session(Session::Sway).unwrap();
        assert!(search(&facts, judged, Scope::Session).is_none());
        assert!(sway_file(&facts, judged).unwrap().is_none());
    }

    #[test]
    fn idle_timeout_accepts_integer_values_without_overflow_or_string_coercion() {
        for value in [
            Value::Byte(30),
            Value::Int16(30),
            Value::Uint16(30),
            Value::Int32(30),
            Value::Uint32(30),
            Value::Int64(30),
            Value::Uint64(30),
            Value::Variant(Box::new(Value::Int32(30))),
        ] {
            assert_eq!(integer(&value), Some(30), "{value:?}");
        }
        assert_eq!(integer(&Value::Int64(-1)), Some(-1));
        assert_eq!(integer(&Value::Uint64(u64::MAX)), None);
        assert_eq!(integer(&Value::String("30".into())), None);
    }
}
