//! LNCH: what the session's launcher and autostart can find (programs on
//! `PATH`, desktop entries, ilia's schema).

use doctor_core::fix::{Edit, FileEdit, Proposal, Repair};
use doctor_core::session::apps::{self, Verdict};
use doctor_core::session::desktop::DesktopEntry;
use doctor_core::session::env::{Shell, login_shell};
use doctor_core::session::programs::{self, Resolution};
use doctor_core::session::{SessionModel, SessionType, shell};
use doctor_core::{CheckError, Evidence, FileKind, Finding, FixClass, Session, Severity};

use super::{
    Grouped, HiddenApps, IliaSchema, SessionPath, World, at, finding, home_relative,
    sessions_possessive,
};

/// A directory a file the session does not read adds to `PATH`.
#[derive(Debug, Clone)]
struct Added {
    dir: String,
    path: String,
    line: u32,
}

/// The user's profile files the doctor knows.
const PROFILES: [&str; 7] = [
    ".profile",
    ".bash_profile",
    ".bash_login",
    ".zshenv",
    ".zprofile",
    ".xprofile",
    ".xsessionrc",
];

/// The `PATH` directories that only files the session does not read
/// add: user `environment.d` files, `~/.bashrc`, `~/.zshrc`, and the
/// user's profiles the session does not read.
fn unread_dirs(world: &World, model: &SessionModel) -> Result<Vec<Added>, CheckError> {
    let inputs = &world.inputs;
    let Some(home) = inputs.home.as_deref() else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    let env = &model.env;
    let user_dir = doctor_core::session::join(home, ".config/environment.d/");
    for step in &env.envd.steps {
        if step.name != "PATH" || !step.entry.starts_with(&user_dir) {
            continue;
        }
        if let Some(value) = &step.value {
            for dir in value.split(':').filter(|d| d.starts_with('/')) {
                out.push(Added {
                    dir: doctor_core::session::tidy(dir),
                    path: step.path.clone(),
                    line: step.line,
                });
            }
        }
    }
    let mut files: Vec<String> = [".bashrc", ".zshrc"]
        .iter()
        .filter_map(|rel| inputs.in_home(rel))
        .collect();
    for rel in PROFILES {
        if let Some(path) = inputs.in_home(rel) {
            if !env.profiles.contains(&path) {
                files.push(path);
            }
        }
    }
    for path in files {
        let Some(text) = inputs.fs.read_to_string(&path)? else {
            continue;
        };
        for line in shell::parse(&text) {
            match line {
                shell::Line::Assign { name, value, line } if name == "PATH" => {
                    let lookup = |n: &str| {
                        if n == "PATH" {
                            Some(None)
                        } else {
                            Some(env.base.get(n).cloned())
                        }
                    };
                    let Some(text) = shell::evaluate(&value, &lookup) else {
                        continue;
                    };
                    for dir in text.split(':').filter(|d| d.starts_with('/')) {
                        out.push(Added {
                            dir: doctor_core::session::tidy(dir),
                            path: path.clone(),
                            line,
                        });
                    }
                }
                shell::Line::PathIfExists { dir, line } => {
                    let full = doctor_core::session::join(home, &dir);
                    if inputs.fs.kind(&full)? == FileKind::Dir {
                        out.push(Added {
                            dir: full,
                            path: path.clone(),
                            line,
                        });
                    }
                }
                shell::Line::Assign { .. } => {}
            }
        }
    }
    Ok(out)
}

/// The profile files a fix appends to for a session; empty when the
/// session reads none (a `nologin` shell on Wayland).
fn fix_targets(world: &World, session: Session) -> Result<Vec<String>, CheckError> {
    let inputs = &world.inputs;
    let home = |rel: &str| inputs.in_home(rel);
    let display = doctor_core::session::Spec::of(session).map(|s| s.kind);
    Ok(match display {
        Some(SessionType::X11) => home(".profile").into_iter().collect(),
        Some(SessionType::Wayland) => match login_shell(&inputs.shell()) {
            Shell::Bash => {
                let mut chosen = None;
                for rel in [".bash_profile", ".bash_login", ".profile"] {
                    if let Some(path) = home(rel) {
                        if inputs.fs.kind(&path)? == FileKind::File {
                            chosen = Some(path);
                            break;
                        }
                    }
                }
                chosen.or_else(|| home(".profile")).into_iter().collect()
            }
            Shell::Zsh => home(".zprofile").into_iter().collect(),
            Shell::Sh => home(".profile").into_iter().collect(),
            Shell::None => Vec::new(),
        },
        None => Vec::new(),
    })
}

/// The edits of a `PATH` fix and the files they change.
type PathFix = (Vec<FileEdit>, Vec<String>);

/// The edits that put `dir` first in `PATH` for these sessions; `None`
/// when a session reads no profile file.
fn path_edits(
    world: &World,
    sessions: &[Session],
    dir: &str,
) -> Result<Option<PathFix>, CheckError> {
    let mut targets: Vec<String> = Vec::new();
    for &session in sessions {
        let session_targets = fix_targets(world, session)?;
        if session_targets.is_empty() {
            return Ok(None);
        }
        for target in session_targets {
            if !targets.contains(&target) {
                targets.push(target);
            }
        }
    }
    let spelled = home_relative(world.inputs.home.as_deref(), dir);
    let line = format!("export PATH=\"{spelled}:$PATH\"\n");
    let edits = targets
        .iter()
        .map(|t| FileEdit {
            path: t.clone(),
            edit: Edit::Append {
                line: line.clone().into_bytes(),
            },
        })
        .collect();
    Ok(Some((edits, targets)))
}

/// Who names a program.
#[derive(Debug, Clone)]
struct Named {
    program: String,
    by: String,
}

/// LNCH-001.
pub(super) fn path(world: &World) -> Result<Vec<Finding>, CheckError> {
    Ok(path_fixes(world)?.into_iter().map(|p| p.finding).collect())
}

/// LNCH-001 with its fixes.
pub(super) fn path_fixes(world: &World) -> Result<Vec<Proposal>, CheckError> {
    let fs = &world.inputs.fs;
    let autostart = world.autostart()?;
    let mut grouped: Grouped<(String, String), (Named, Added)> = Grouped::new();
    for model in &world.models {
        let session = model.spec.session;
        let added = unread_dirs(world, model)?;
        if added.is_empty() {
            continue;
        }
        let session_path = model.session_path();
        let wm_path = model.wm_path();
        let mut wanted: Vec<(Named, Option<Vec<String>>)> = Vec::new();
        for (s, items) in &autostart {
            if *s != session {
                continue;
            }
            for item in items.iter().filter(|i| i.started()) {
                if let Some(entry) = &item.winner {
                    if let Some(program) = entry.program() {
                        wanted.push((
                            Named {
                                program,
                                by: format!("the autostart entry {}", entry.path),
                            },
                            session_path.clone(),
                        ));
                    }
                }
            }
        }
        for app in apps::evaluate(&world.inputs, model)? {
            if app.verdict != Verdict::Listed {
                continue;
            }
            if let Some(program) = app.entry.program() {
                wanted.push((
                    Named {
                        program,
                        by: format!("the application {}", app.entry.path),
                    },
                    wm_path.clone(),
                ));
            }
        }
        for exec in programs::partial_execs(fs, model.spec.wm)? {
            wanted.push((
                Named {
                    program: exec.program.clone(),
                    by: format!("the partial {}", exec.path),
                },
                wm_path.clone(),
            ));
        }
        for (named, path) in wanted {
            if named.program.contains('/') {
                continue;
            }
            if programs::resolve(fs, &named.program, path.as_deref())? != Resolution::Missing {
                continue;
            }
            for add in &added {
                let candidate = doctor_core::session::join(&add.dir, &named.program);
                // A directory the doctor may not look into proves nothing.
                if programs::executable(fs, &candidate)? == Some(true) {
                    grouped.add(
                        (named.program.clone(), add.dir.clone()),
                        session,
                        (named.clone(), add.clone()),
                    );
                }
            }
        }
    }
    let mut out = Vec::new();
    for ((program, dir), sessions, (named, add)) in grouped.into_iter() {
        let message = format!(
            "`{program}`, named by {}, is not on {} PATH; it is in {dir}, which only {} adds, and the session does not read that file",
            named.by,
            sessions_possessive(&sessions),
            add.path
        );
        let evidence = vec![at(&add.path, Some(add.line)).with_note(format!("{dir}/{program}"))];
        let (repair, class, summary) = match path_edits(world, &sessions, &dir)? {
            Some((edits, targets)) => (
                Repair::Edits(edits),
                SessionPath::FIX_CLASS,
                format!(
                    "Append `export PATH=\"{}:$PATH\"` to {}.",
                    home_relative(world.inputs.home.as_deref(), &dir),
                    targets.join(" and ")
                ),
            ),
            None => (
                Repair::None,
                FixClass::Guided,
                format!("Add {dir} to PATH in a file the session reads."),
            ),
        };
        out.push(Proposal {
            finding: finding(
                SessionPath::ID,
                Severity::Warning,
                &sessions,
                message,
                evidence,
                class,
                summary,
            ),
            repair,
        });
    }
    Ok(out)
}

/// Directories applications are exported to by Flatpak and Snap.
fn export_dirs(world: &World) -> Vec<String> {
    let mut dirs = vec!["/var/lib/flatpak/exports/share".to_owned()];
    dirs.extend(world.inputs.in_home(".local/share/flatpak/exports/share"));
    dirs.push("/var/lib/snapd/desktop".to_owned());
    dirs
}

/// Why an application is missing from a session's list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Why {
    Shadowed,
    TryExec,
    NotShown,
    Hidden,
}

impl Why {
    fn word(self) -> &'static str {
        match self {
            Why::Shadowed => "shadowed",
            Why::TryExec => "try-exec",
            Why::NotShown => "not-shown",
            Why::Hidden => "hidden",
        }
    }
}

/// An application missing from a session's list: the shadowed entry that
/// would be listed, and the directory a fix would add to `PATH`.
#[derive(Debug, Clone)]
struct Missing {
    lower: Option<String>,
    dir: Option<String>,
}

/// LNCH-002.
pub(super) fn apps(world: &World) -> Result<Vec<Finding>, CheckError> {
    Ok(apps_fixes(world)?.into_iter().map(|p| p.finding).collect())
}

/// LNCH-002 with its fixes: an entry whose `TryExec` program sits in a
/// directory only an unread file adds gets the `PATH` line LNCH-001 adds;
/// every other entry, and every missing export directory, is left to the
/// user with the change to make.
pub(super) fn apps_fixes(world: &World) -> Result<Vec<Proposal>, CheckError> {
    let fs = &world.inputs.fs;
    let mut grouped: Grouped<(String, Why, String), Missing> = Grouped::new();
    let mut exports: Grouped<String, ()> = Grouped::new();
    let user_apps = world.inputs.in_home(".local/share/applications/");
    for model in &world.models {
        let session = model.spec.session;
        let added = unread_dirs(world, model)?;
        let session_path = model.session_path();
        for app in apps::evaluate(&world.inputs, model)? {
            if matches!(app.verdict, Verdict::Listed | Verdict::NoDisplay) {
                continue;
            }
            let mut lower = None;
            for file in app.files.iter().skip(1) {
                let bytes = fs.read(file)?.unwrap_or_default();
                let entry = DesktopEntry::new(file.clone(), &bytes);
                if apps::verdict(&world.inputs, model, &entry)? == Verdict::Listed {
                    lower = Some(file.clone());
                    break;
                }
            }
            // Packages hide their entries from desktops on purpose (one
            // per Regolith session, KDE-only tools): only the user's own
            // entries are judged by the show-in rule.
            let own = user_apps
                .as_deref()
                .is_some_and(|dir| app.entry.path.starts_with(dir));
            let why = match (lower.is_some(), app.verdict) {
                (true, _) => Why::Shadowed,
                (false, Verdict::TryExec) => Why::TryExec,
                (false, Verdict::NotShown) if own => Why::NotShown,
                (false, Verdict::Hidden) => Why::Hidden,
                (false, _) => continue,
            };
            let mut dir = None;
            if why == Why::TryExec {
                if let Some(program) = app.entry.keys.string("TryExec") {
                    if !program.contains('/')
                        && programs::resolve(fs, &program, session_path.as_deref())?
                            == Resolution::Missing
                    {
                        for add in &added {
                            let candidate = doctor_core::session::join(&add.dir, &program);
                            if programs::executable(fs, &candidate)? == Some(true) {
                                dir = Some(add.dir.clone());
                                break;
                            }
                        }
                    }
                }
            }
            grouped.add(
                (app.id.clone(), why, app.entry.path.clone()),
                session,
                Missing { lower, dir },
            );
        }
        // When a line the doctor cannot follow sets XDG_DATA_DIRS (Flatpak's
        // and Snap's own profile scripts compute what they add), any export
        // folder may be in it: none is judged missing.
        let listed =
            model.known_session_dirs("XDG_DATA_DIRS", doctor_core::session::DEFAULT_DATA_DIRS);
        if let Some(listed) = listed {
            for dir in export_dirs(world) {
                if fs.kind(&dir)? == FileKind::Dir && !listed.contains(&dir) {
                    exports.add(dir, session, ());
                }
            }
        }
    }
    let mut out = Vec::new();
    for ((id, why, path), sessions, Missing { lower, dir }) in grouped.into_iter() {
        let message = match why {
            Why::Shadowed => format!(
                "{id} is missing from {} applications: {path} shadows {} and hides it",
                sessions_possessive(&sessions),
                lower.as_deref().unwrap_or("another entry")
            ),
            Why::TryExec => format!(
                "{id} is missing from {} applications: its TryExec program is not on the session's PATH",
                sessions_possessive(&sessions)
            ),
            Why::NotShown => format!(
                "{id} is missing from {} applications: its OnlyShowIn/NotShowIn keys exclude the session",
                sessions_possessive(&sessions)
            ),
            Why::Hidden => format!(
                "{id} is missing from {} applications: it is marked Hidden=true",
                sessions_possessive(&sessions)
            ),
        };
        let evidence = vec![Evidence::file(&path).with_note(why.word())];
        let edits = match &dir {
            Some(dir) => path_edits(world, &sessions, dir)?,
            None => None,
        };
        let (repair, class, summary) = match (edits, &dir) {
            (Some((edits, targets)), Some(dir)) => (
                Repair::Edits(edits),
                HiddenApps::FIX_CLASS,
                format!(
                    "Append `export PATH=\"{}:$PATH\"` to {}.",
                    home_relative(world.inputs.home.as_deref(), dir),
                    targets.join(" and ")
                ),
            ),
            _ => (
                Repair::None,
                FixClass::Guided,
                match why {
                    Why::Shadowed => {
                        format!("Remove or correct {path}, which hides the other entry.")
                    }
                    Why::TryExec => format!(
                        "Install the program {path} names in TryExec, or add its directory to PATH in a file the session reads."
                    ),
                    Why::NotShown => format!("Adjust the OnlyShowIn/NotShowIn keys of {path}."),
                    Why::Hidden => format!(
                        "Remove the Hidden=true line from {path}, or the file itself if it is your own."
                    ),
                },
            ),
        };
        out.push(Proposal {
            finding: finding(
                HiddenApps::ID,
                Severity::Warning,
                &sessions,
                message,
                evidence,
                class,
                summary,
            ),
            repair,
        });
    }
    for (dir, sessions, ()) in exports.into_iter() {
        // A profile file both sessions read is named once.
        let mut targets: Vec<String> = Vec::new();
        for &session in &sessions {
            for target in fix_targets(world, session)? {
                if !targets.contains(&target) {
                    targets.push(target);
                }
            }
        }
        let line = format!(
            "export XDG_DATA_DIRS=\"${{XDG_DATA_DIRS:-/usr/local/share:/usr/share}}:{dir}\""
        );
        out.push(Proposal {
            finding: finding(
                HiddenApps::ID,
                Severity::Warning,
                &sessions,
                format!(
                    "{dir} holds exported applications but is not in {} XDG_DATA_DIRS, so the launcher does not list them",
                    sessions_possessive(&sessions)
                ),
                vec![Evidence::file(&dir)],
                FixClass::Guided,
                if targets.is_empty() {
                    format!("Add `{line}` to a file the session reads.")
                } else {
                    format!("Add `{line}` to {}.", targets.join(" and "))
                },
            ),
            repair: Repair::None,
        });
    }
    Ok(out)
}

const ILIA_SCHEMA: &str = "/usr/share/glib-2.0/schemas/org.regolith-linux.ilia.gschema.xml";
const COMPILED: &str = "/usr/share/glib-2.0/schemas/gschemas.compiled";

/// LNCH-003.
pub(super) fn schema(world: &World) -> Result<Vec<Finding>, CheckError> {
    let fs = &world.inputs.fs;
    if !world.inputs.is_installed("ilia") {
        return Ok(Vec::new());
    }
    let Some(xml) = fs.stat(ILIA_SCHEMA)?.filter(|s| s.kind == FileKind::File) else {
        return Ok(Vec::new());
    };
    let compiled = fs.stat(COMPILED)?.filter(|s| s.kind == FileKind::File);
    let message = match compiled {
        None => {
            "gschemas.compiled is missing, so ilia's settings schema is not available and ilia does not start"
        }
        Some(c) if matches!((c.modified, xml.modified), (Some(c), Some(x)) if c < x) => {
            "gschemas.compiled is older than ilia's schema, so ilia runs with settings that do not match it"
        }
        Some(_) => return Ok(Vec::new()),
    };
    let sessions: Vec<Session> = world.models.iter().map(|m| m.spec.session).collect();
    Ok(vec![finding(
        IliaSchema::ID,
        Severity::Warning,
        &sessions,
        message.to_owned(),
        vec![Evidence::file(COMPILED), Evidence::file(ILIA_SCHEMA)],
        IliaSchema::FIX_CLASS,
        "Compile the schemas: `sudo glib-compile-schemas /usr/share/glib-2.0/schemas`.",
    )])
}
