//! LNCH: what the session's launcher and autostart can find (programs on
//! `PATH`, desktop entries, ilia's schema).

use doctor_core::fix::{Edit, FileEdit, Proposal, Repair};
use doctor_core::session::apps::{self, Verdict};
use doctor_core::session::desktop::DesktopEntry;
use doctor_core::session::env::{Layer, Scope, Shell, Value, login_shell};
use doctor_core::session::programs::{self, Resolution};
use doctor_core::session::{SessionModel, SessionType, pam, shell};
use doctor_core::{CheckError, Evidence, FileKind, Finding, FixClass, Session, Severity};

use super::{
    DataDirs, Grouped, HiddenApps, IliaSchema, SessionPath, World, at, finding, home_relative,
    sessions_possessive, the_sessions,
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
    unread_entries(world, model, "PATH")
}

/// The absolute entries user files give a directory list variable, in
/// the order they are scanned: user `environment.d` assignments in the
/// generator's order, then `~/.bashrc`, `~/.zshrc` and the user's
/// profiles the session does not read. A shell value is evaluated with
/// the variable itself unset and other names from the user manager's
/// environment; one the doctor cannot follow adds nothing. Ubuntu's
/// stock `~/.profile` block counts for `PATH`.
fn unread_entries(
    world: &World,
    model: &SessionModel,
    variable: &str,
) -> Result<Vec<Added>, CheckError> {
    let inputs = &world.inputs;
    let Some(home) = inputs.home.as_deref() else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    let env = &model.env;
    let user_dir = doctor_core::session::join(home, ".config/environment.d/");
    for step in &env.envd.steps {
        if step.name != variable || !step.entry.starts_with(&user_dir) {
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
                shell::Line::Assign { name, value, line } if name == variable => {
                    let lookup = |n: &str| {
                        if n == variable {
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
                shell::Line::PathIfExists { dir, line } if variable == "PATH" => {
                    let full = doctor_core::session::join(home, &dir);
                    if inputs.fs.kind(&full)? == FileKind::Dir {
                        out.push(Added {
                            dir: full,
                            path: path.clone(),
                            line,
                        });
                    }
                }
                _ => {}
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

/// The folders GLib's default `XDG_DATA_DIRS` holds.
const DEFAULT_DATA_FOLDERS: [&str; 2] = ["/usr/local/share", "/usr/share"];

/// The winning file of the first new application, by id in byte order,
/// that appending `folder` to `data_dirs` gives the session's list: an id
/// no folder of the list has, whose file under `folder/applications`
/// would be listed. `None` when the folder adds no application.
fn first_new_application(
    world: &World,
    model: &SessionModel,
    data_dirs: &[String],
    folder: &str,
) -> Result<Option<String>, CheckError> {
    let inputs = &world.inputs;
    let known = apps::files(&inputs.fs, &apps::dirs_for(inputs, data_dirs))?;
    let own = doctor_core::session::join(folder, "applications");
    if apps::dirs_for(inputs, data_dirs).contains(&own) {
        return Ok(None);
    }
    for (id, files) in apps::files(&inputs.fs, std::slice::from_ref(&own))? {
        if known.contains_key(&id) {
            continue;
        }
        let bytes = inputs.fs.read(&files[0])?.unwrap_or_default();
        let entry = DesktopEntry::new(files[0].clone(), &bytes);
        if apps::verdict(inputs, model, &entry)? == Verdict::Listed {
            return Ok(Some(files[0].clone()));
        }
    }
    Ok(None)
}

/// A folder a set `XDG_DATA_DIRS` dropped: the line that set it and how
/// to keep the defaults.
#[derive(Debug, Clone)]
struct Dropped {
    form: String,
}

/// The line LNCH-002 and LNCH-004 propose for a folder.
fn data_dirs_line(world: &World, dir: &str) -> String {
    format!(
        "export XDG_DATA_DIRS=\"${{XDG_DATA_DIRS:-/usr/local/share:/usr/share}}:{}\"",
        home_relative(world.inputs.home.as_deref(), dir)
    )
}

/// The defaults-keeping form of an assignment that dropped them, in the
/// syntax of the layer that made it; `kept` are the folders it adds.
fn keeping_form(layer: Layer, kept: &[String]) -> String {
    let defaults = "/usr/local/share:/usr/share";
    let extra: String = kept.iter().map(|d| format!(":{d}")).collect();
    match layer {
        Layer::EnvironmentD => format!("XDG_DATA_DIRS=${{XDG_DATA_DIRS:-{defaults}}}{extra}"),
        Layer::Pam => format!("XDG_DATA_DIRS={defaults}{extra}"),
        _ => format!("export XDG_DATA_DIRS=\"${{XDG_DATA_DIRS:-{defaults}}}{extra}\""),
    }
}

/// The folders the line that set `XDG_DATA_DIRS` gives it, read from that
/// line alone the way the session reads it (a shell line evaluated with
/// the variable unset), without GLib's default folders or `own`; `None`
/// when the layer has no line the doctor reads on its own.
fn line_dirs(
    world: &World,
    model: &SessionModel,
    layer: Layer,
    (path, line): (&str, u32),
    own: &str,
) -> Result<Option<Vec<String>>, CheckError> {
    const NAME: &str = "XDG_DATA_DIRS";
    let fs = &world.inputs.fs;
    let text = match layer {
        Layer::EnvironmentD => model
            .env
            .envd
            .steps
            .iter()
            .find(|s| s.name == NAME && s.path == path && s.line == line)
            .and_then(|s| s.value.clone()),
        Layer::Pam => {
            let Some(text) = fs.read_to_string(path)? else {
                return Ok(None);
            };
            let settings = if path.ends_with("/etc/environment") {
                pam::parse_environment(&text)
            } else {
                pam::parse_conf(&text)
            };
            settings
                .into_iter()
                .find(|s| s.name == NAME && s.line == line)
                .and_then(|s| s.value)
        }
        Layer::Profile => {
            let Some(text) = fs.read_to_string(path)? else {
                return Ok(None);
            };
            let lookup = |n: &str| {
                if n == NAME {
                    Some(None)
                } else {
                    Some(model.env.base.get(n).cloned())
                }
            };
            shell::parse(&text).into_iter().find_map(|l| match l {
                shell::Line::Assign {
                    name,
                    value,
                    line: at,
                } if name == NAME && at == line => shell::evaluate(&value, &lookup),
                _ => None,
            })
        }
        _ => None,
    };
    Ok(text.map(|text| {
        let mut out: Vec<String> = Vec::new();
        for dir in text.split(':').filter(|d| d.starts_with('/')) {
            let dir = doctor_core::session::tidy(dir);
            if !DEFAULT_DATA_FOLDERS.contains(&dir.as_str()) && dir != own && !out.contains(&dir) {
                out.push(dir);
            }
        }
        out
    }))
}

/// LNCH-004.
pub(super) fn data_dirs(world: &World) -> Result<Vec<Finding>, CheckError> {
    Ok(data_dirs_fixes(world)?
        .into_iter()
        .map(|p| p.finding)
        .collect())
}

/// LNCH-004 with its fixes: a folder only an unread file adds gets the
/// `XDG_DATA_DIRS` line in the profiles LNCH-001 appends to; a folder a
/// set value dropped is left to the user with the line to change.
pub(super) fn data_dirs_fixes(world: &World) -> Result<Vec<Proposal>, CheckError> {
    let exports: Vec<String> = export_dirs(world)
        .iter()
        .map(|d| doctor_core::session::tidy(d))
        .collect();
    let mut unread: Grouped<(String, String, u32), String> = Grouped::new();
    let mut dropped: Grouped<(String, String, u32), Dropped> = Grouped::new();
    for model in &world.models {
        let session = model.spec.session;
        // A value the doctor cannot follow may hold any folder.
        let Some(listed) =
            model.known_session_dirs("XDG_DATA_DIRS", doctor_core::session::DEFAULT_DATA_DIRS)
        else {
            continue;
        };
        let mut scanned: Vec<String> = Vec::new();
        for add in unread_entries(world, model, "XDG_DATA_DIRS")? {
            // The first assignment scanned speaks for a folder.
            if scanned.contains(&add.dir) {
                continue;
            }
            scanned.push(add.dir.clone());
            // GLib's default folders are judged by the `dropped` rule: a
            // known value lacks one only when it is set without it.
            if listed.contains(&add.dir)
                || exports.contains(&add.dir)
                || DEFAULT_DATA_FOLDERS.contains(&add.dir.as_str())
            {
                continue;
            }
            if let Some(file) = first_new_application(world, model, &listed, &add.dir)? {
                unread.add((add.dir.clone(), add.path.clone(), add.line), session, file);
            }
        }
        let Some(var) = model.env.scope(Scope::Session).get("XDG_DATA_DIRS") else {
            continue;
        };
        let Value::Set(text) = &var.value else {
            continue;
        };
        if text.is_empty() {
            continue;
        }
        let Some(origin) = var.origin.iter().find(|o| o.at().is_some()) else {
            continue;
        };
        let Some((path, line)) = origin.at() else {
            continue;
        };
        // The example keeps what that line adds; when the line cannot be
        // read on its own, what the value holds.
        let own = format!("/usr/share/{}", model.spec.name);
        let kept = match line_dirs(world, model, origin.layer, (path, line), &own)? {
            Some(dirs) => dirs,
            None => listed
                .iter()
                .filter(|d| !DEFAULT_DATA_FOLDERS.contains(&d.as_str()) && **d != own)
                .cloned()
                .collect(),
        };
        for folder in DEFAULT_DATA_FOLDERS {
            if listed.iter().any(|d| d == folder) {
                continue;
            }
            if first_new_application(world, model, &listed, folder)?.is_some() {
                dropped.add(
                    (folder.to_owned(), path.to_owned(), line),
                    session,
                    Dropped {
                        form: keeping_form(origin.layer, &kept),
                    },
                );
            }
        }
    }
    let mut out = Vec::new();
    for ((dir, path, line), sessions, file) in unread.into_iter() {
        let message = format!(
            "{dir} holds applications {} launcher does not list: {path} adds it to XDG_DATA_DIRS, but the session's value does not include it",
            sessions_possessive(&sessions)
        );
        let evidence = vec![at(&path, Some(line)).with_note(file)];
        let text = data_dirs_line(world, &dir);
        let mut targets: Vec<String> = Vec::new();
        let mut manual: Vec<Session> = Vec::new();
        for &session in &sessions {
            let session_targets = fix_targets(world, session)?;
            if session_targets.is_empty() {
                manual.push(session);
            }
            for target in session_targets {
                if !targets.contains(&target) {
                    targets.push(target);
                }
            }
        }
        let by_hand = format!(
            "add `{text}` by hand to a profile file {} loads",
            the_sessions(&manual)
        );
        let (repair, summary) = if targets.is_empty() {
            (Repair::None, format!("{}.", capitalised(&by_hand)))
        } else {
            let edits = targets
                .iter()
                .map(|t| FileEdit {
                    path: t.clone(),
                    edit: Edit::Append {
                        line: format!("{text}\n").into_bytes(),
                    },
                })
                .collect();
            let mut summary = format!("Append `{text}` to {}.", targets.join(" and "));
            if !manual.is_empty() {
                summary.push_str(&format!(
                    " For {}, which reads no profile file, {by_hand}.",
                    the_sessions(&manual)
                ));
            }
            (Repair::Edits(edits), summary)
        };
        out.push(Proposal {
            finding: finding(
                DataDirs::ID,
                Severity::Warning,
                &sessions,
                message,
                evidence,
                DataDirs::FIX_CLASS,
                summary,
            ),
            repair,
        });
    }
    for ((folder, path, line), sessions, Dropped { form }) in dropped.into_iter() {
        out.push(Proposal {
            finding: finding(
                DataDirs::ID,
                Severity::Error,
                &sessions,
                format!(
                    "{} XDG_DATA_DIRS leaves out {folder}, so the launcher does not list the applications in {folder}/applications: line {line} of {path} sets the value without keeping the defaults",
                    sessions_possessive(&sessions)
                ),
                vec![at(&path, Some(line)).with_note(folder.clone())],
                FixClass::Guided,
                format!(
                    "Change line {line} of {path} so it keeps the defaults, for example `{form}`."
                ),
            ),
            repair: Repair::None,
        });
    }
    Ok(out)
}

/// A sentence's first letter in upper case.
fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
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

#[cfg(test)]
mod tests {
    use doctor_core::Check;
    use doctor_core::session::env::Scope;
    use doctor_core::session::{Inputs, SPECS, SessionModel};
    use doctor_core::testutil::TempTree;

    use super::super::fixture::{self, app, regolith};
    use super::*;

    /// `(severity, sessions, path, line, note)` of a finding.
    type Row = (Severity, Vec<Session>, String, Option<u32>, String);

    /// The rows of every LNCH-004 finding.
    fn rows(tree: &TempTree) -> Vec<Row> {
        fixture::run(&DataDirs, tree)
            .into_iter()
            .map(|f| {
                let e = &f.evidence[0];
                (
                    f.severity,
                    f.sessions.clone(),
                    e.path.clone().unwrap_or_default(),
                    e.line,
                    e.note.clone().unwrap_or_default(),
                )
            })
            .collect()
    }

    /// The edits of every LNCH-004 proposal: `(path, appended line)`.
    fn edits(tree: &TempTree) -> Vec<Vec<(String, String)>> {
        fixture::fixes(&DataDirs, tree)
            .into_iter()
            .map(|p| match p.repair {
                Repair::Edits(edits) => edits
                    .into_iter()
                    .map(|e| match e.edit {
                        Edit::Append { line } => (e.path, String::from_utf8(line).unwrap()),
                        other => panic!("{other:?}"),
                    })
                    .collect(),
                _ => Vec::new(),
            })
            .collect()
    }

    fn session_value(tree: &TempTree, index: usize) -> Option<String> {
        let inputs = Inputs::read(&fixture::context(tree)).unwrap();
        let model = SessionModel::build(&inputs, &SPECS[index]).unwrap();
        model
            .env
            .scope(Scope::Session)
            .get("XDG_DATA_DIRS")
            .and_then(|v| v.value.text().map(str::to_owned))
    }

    const LINE: &str = "export XDG_DATA_DIRS=\"${XDG_DATA_DIRS:-/usr/local/share:/usr/share}:";

    #[test]
    fn the_dropped_example_keeps_what_that_line_adds() {
        let tree = regolith("");
        tree.file(
            "/home/user/.config/environment.d/40-a.conf",
            "XDG_DATA_DIRS=/opt/a/share:/usr/local/share:/usr/share\n",
        )
        .file(
            "/home/user/.profile",
            "export XDG_DATA_DIRS=\"/opt/b/share\"\nexport XDG_DATA_DIRS=\"$XDG_DATA_DIRS:/opt/c/share\"\n",
        );
        let findings = fixture::run(&DataDirs, &tree);
        assert_eq!(findings.len(), 1, "{findings:#?}");
        assert_eq!(findings[0].evidence[0].line, Some(1));
        assert_eq!(
            findings[0].fixes[0].summary,
            "Change line 1 of /home/user/.profile so it keeps the defaults, for example \
             `export XDG_DATA_DIRS=\"${XDG_DATA_DIRS:-/usr/local/share:/usr/share}:/opt/b/share\"`."
        );
        // An environment.d line and an /etc/environment line keep theirs
        // in their own syntax.
        let tree = regolith("");
        tree.file(
            "/home/user/.config/environment.d/50-x.conf",
            "XDG_DATA_DIRS=/opt/x/share\nXDG_DATA_DIRS=${XDG_DATA_DIRS}:/opt/y/share\n",
        );
        let summaries: Vec<String> = fixture::run(&DataDirs, &tree)
            .into_iter()
            .map(|f| f.fixes[0].summary.clone())
            .collect();
        assert!(
            summaries.iter().all(|s| s.ends_with(
                "50-x.conf so it keeps the defaults, for example \
                 `XDG_DATA_DIRS=${XDG_DATA_DIRS:-/usr/local/share:/usr/share}:/opt/x/share`."
            )),
            "{summaries:#?}"
        );
        let tree = regolith("");
        tree.file(
            "/etc/environment",
            "PATH=\"/usr/bin:/bin\"\nXDG_DATA_DIRS=\"/opt/sys/share\"\n",
        );
        let summaries: Vec<String> = fixture::run(&DataDirs, &tree)
            .into_iter()
            .map(|f| f.fixes[0].summary.clone())
            .collect();
        assert_eq!(
            summaries,
            [
                "Change line 2 of /etc/environment so it keeps the defaults, for example \
              `XDG_DATA_DIRS=/usr/local/share:/usr/share:/opt/sys/share`."
            ]
        );
    }

    #[test]
    fn a_skipped_profile_is_unread_for_sway_and_drops_the_default_for_i3() {
        let tree = regolith("");
        tree.file(
            "/home/user/.profile",
            "# mine\nexport XDG_DATA_DIRS=\"/opt/zotero/share:$XDG_DATA_DIRS\"\n",
        )
        .file("/home/user/.bash_profile", "")
        .file("/opt/zotero/share/applications/zotero.desktop", app(""));
        assert_eq!(
            rows(&tree),
            [
                (
                    Severity::Warning,
                    vec![Session::Sway],
                    "/home/user/.profile".to_owned(),
                    Some(2),
                    "/opt/zotero/share/applications/zotero.desktop".to_owned()
                ),
                (
                    Severity::Error,
                    vec![Session::I3],
                    "/home/user/.profile".to_owned(),
                    Some(2),
                    "/usr/share".to_owned()
                ),
            ]
        );
        let findings = fixture::run(&DataDirs, &tree);
        assert!(
            findings[1].fixes[0]
                .summary
                .contains("export XDG_DATA_DIRS=\"${XDG_DATA_DIRS:-/usr/local/share:/usr/share}:/opt/zotero/share\""),
            "{}",
            findings[1].fixes[0].summary
        );
        assert_eq!(
            edits(&tree),
            [
                vec![(
                    "/home/user/.bash_profile".to_owned(),
                    format!("{LINE}/opt/zotero/share\"\n")
                )],
                vec![]
            ]
        );
        // With the line in place the sway session's value is known and
        // holds the folder; the dropped default stays.
        tree.file(
            "/home/user/.bash_profile",
            format!("{LINE}/opt/zotero/share\"\n"),
        );
        assert_eq!(
            session_value(&tree, 1).as_deref(),
            Some("/usr/local/share:/usr/share:/opt/zotero/share")
        );
        assert_eq!(
            rows(&tree),
            [(
                Severity::Error,
                vec![Session::I3],
                "/home/user/.profile".to_owned(),
                Some(2),
                "/usr/share".to_owned()
            )]
        );
    }

    #[test]
    fn one_warning_for_both_sessions_names_the_smallest_new_id() {
        let tree = regolith("");
        tree.file(
            "/home/user/.bashrc",
            "export XDG_DATA_DIRS=$XDG_DATA_DIRS:$HOME/.local/opt/share\n",
        )
        .file(
            "/home/user/.local/opt/share/applications/tool.desktop",
            app(""),
        )
        .file(
            "/home/user/.local/opt/share/applications/sub/nested.desktop",
            app(""),
        );
        assert_eq!(
            rows(&tree),
            [(
                Severity::Warning,
                vec![Session::I3, Session::Sway],
                "/home/user/.bashrc".to_owned(),
                Some(1),
                "/home/user/.local/opt/share/applications/sub/nested.desktop".to_owned()
            )]
        );
        // Both sessions read ~/.profile: it is named once, the folder
        // written under $HOME.
        assert_eq!(
            edits(&tree),
            [vec![(
                "/home/user/.profile".to_owned(),
                format!("{LINE}$HOME/.local/opt/share\"\n")
            )]]
        );
    }

    #[test]
    fn what_adds_no_application_or_is_an_export_folder_is_not_reported() {
        let tree = regolith("");
        tree.file(
            "/home/user/.bashrc",
            "export XDG_DATA_DIRS=/opt/hidden/share:/opt/same/share:/var/lib/flatpak/exports/share:/opt/empty\n",
        )
        .file("/opt/hidden/share/applications/h.desktop", app("Hidden=true\n"))
        .file("/opt/same/share/applications/stock.desktop", app(""))
        .file(
            "/var/lib/flatpak/exports/share/applications/org.example.App.desktop",
            app(""),
        )
        .dir("/opt/empty/applications");
        assert_eq!(rows(&tree), []);
        tree.file("/opt/same/share/applications/new.desktop", app(""));
        let found = rows(&tree);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].4, "/opt/same/share/applications/new.desktop");
    }

    #[test]
    fn the_first_assignment_scanned_counts_and_environment_d_comes_first() {
        let tree = regolith("");
        tree.file(
            "/home/user/.zshrc",
            "export XDG_DATA_DIRS=/srv/apps/share\n",
        )
        .file(
            "/home/user/.config/environment.d/60-apps.conf",
            "XDG_DATA_DIRS=/srv/apps/share:${XDG_DATA_DIRS}\n",
        )
        .file("/srv/apps/share/applications/srvapp.desktop", app(""));
        // sway's environment.d value lost the defaults; i3's login
        // environment replaced it, so for i3 the same line is unread.
        assert_eq!(
            rows(&tree),
            [
                (
                    Severity::Warning,
                    vec![Session::I3],
                    "/home/user/.config/environment.d/60-apps.conf".to_owned(),
                    Some(1),
                    "/srv/apps/share/applications/srvapp.desktop".to_owned()
                ),
                (
                    Severity::Error,
                    vec![Session::Sway],
                    "/home/user/.config/environment.d/60-apps.conf".to_owned(),
                    Some(1),
                    "/usr/share".to_owned()
                ),
            ]
        );
        let summary = fixture::run(&DataDirs, &tree)[1].fixes[0].summary.clone();
        assert!(
            summary.contains(
                "`XDG_DATA_DIRS=${XDG_DATA_DIRS:-/usr/local/share:/usr/share}:/srv/apps/share`"
            ),
            "{summary}"
        );
    }

    #[test]
    fn a_session_without_a_profile_is_left_to_the_user() {
        let tree = regolith("");
        tree.file(
            "/etc/passwd",
            "user:x:1000:1000:U:/home/user:/usr/sbin/nologin\n",
        )
        .file("/home/user/.bashrc", "export XDG_DATA_DIRS=/opt/x/share\n")
        .file("/opt/x/share/applications/x.desktop", app(""));
        let findings = fixture::run(&DataDirs, &tree);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].sessions, [Session::I3, Session::Sway]);
        let summary = &findings[0].fixes[0].summary;
        assert!(
            summary.starts_with(&format!(
                "Append `{LINE}/opt/x/share\"` to /home/user/.profile."
            )),
            "{summary}"
        );
        assert!(
            summary.contains("For the sway session, which reads no profile file, add"),
            "{summary}"
        );
        assert_eq!(
            edits(&tree),
            [vec![(
                "/home/user/.profile".to_owned(),
                format!("{LINE}/opt/x/share\"\n")
            )]]
        );
        // Only sway: no edit at all.
        tree.file(
            "/var/lib/dpkg/status",
            fixture::package("regolith-session-sway", "1.0-1"),
        );
        assert_eq!(edits(&tree), [Vec::new()]);
        assert!(
            fixture::run(&DataDirs, &tree)[0].fixes[0]
                .summary
                .starts_with("Add `")
        );
    }

    #[test]
    fn an_unknown_value_is_not_judged() {
        let tree = regolith("");
        tree.file(
            "/etc/profile.d/flatpak.sh",
            "XDG_DATA_DIRS=\"${new_dirs:+${new_dirs}:}${XDG_DATA_DIRS:-/usr/local/share:/usr/share}\"\n",
        )
        .file("/home/user/.bashrc", "export XDG_DATA_DIRS=/opt/x/share\n")
        .file("/opt/x/share/applications/x.desktop", app(""));
        assert_eq!(rows(&tree), []);
        // Without a home nothing in it is read.
        let tree = regolith("");
        tree.file("/home/user/.bashrc", "export XDG_DATA_DIRS=/opt/x/share\n")
            .file("/opt/x/share/applications/x.desktop", app(""));
        let cx = doctor_core::Context::new(doctor_core::RootFs::new(tree.root()).unwrap());
        assert_eq!(DataDirs.run(&cx).unwrap(), []);
    }

    #[test]
    fn a_fresh_install_gives_nothing() {
        let tree = regolith("");
        assert_eq!(rows(&tree), []);
    }
}
