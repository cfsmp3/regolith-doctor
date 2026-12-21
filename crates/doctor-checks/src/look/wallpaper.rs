//! LOOK-005: a wallpaper chosen in GNOME that the i3 session's look
//! replaces or the sway session never shows, a picture saved over a
//! package's file, and wallpaper programs a session draws over.

use doctor_core::fix::{Edit, FileEdit, Proposal, Repair};
use doctor_core::gsettings::{Resolved, SessionInfo};
use doctor_core::gvariant::Value;
use doctor_core::installed::InstalledSet;
use doctor_core::look::{
    self, BACKGROUND, WALLPAPER_FILE, WALLPAPER_OPTIONS, WALLPAPER_PRIMARY, file_uri,
    file_uri_path, same_picture, wallpaper_path,
};
use doctor_core::wm::{self, Config, ExecKind};
use doctor_core::xres::db::Definition;
use doctor_core::{
    CheckError, Evidence, FileKind, Finding, FixClass, FsError, Session, Severity, dpkg, md5,
};

use super::{Looks, Wallpaper, join_names, resource_evidence};
use crate::live::xres::{is_preprocessor, literals};
use crate::settings::{FLASHBACK, World, note, origin_evidence};

/// The programs that set a wallpaper under sway, and under X11.
const SWAY_SETTERS: [&str; 3] = ["swaybg", "swww", "wpaperd"];
const X11_SETTERS: [&str; 6] = [
    "nitrogen",
    "feh",
    "hsetroot",
    "xwallpaper",
    "xsetroot",
    "variety",
];

/// The program sway's look draws the background with.
const SWAYBG_HELPER: &str = "regolith-set-swaybg";

/// When the resource fix takes effect.
const TAKES_EFFECT: &str =
    "both sessions then draw it, and the next `regolith-look refresh` keeps it";

/// The wallpaper chosen in GNOME: the user's `picture-uri`, a `file:` URI.
struct Chosen {
    resolved: Resolved,
    /// The decoded path.
    path: Vec<u8>,
}

pub(super) fn evaluate(looks: &mut Looks<'_>) -> Result<Vec<Proposal>, CheckError> {
    let mut proposals = Vec::new();
    proposals.extend(chosen_picture(looks)?);
    proposals.extend(package_files(looks)?);
    proposals.extend(setters(looks));
    Ok(proposals)
}

/// The effective value of a background key in a session.
fn background(world: &World<'_>, session: &SessionInfo, key: &str) -> Option<Resolved> {
    let (schema, key) = world.key(BACKGROUND, key)?;
    Some(world.resolve(schema, key, session))
}

/// The layer that turns GNOME Flashback's root background on, when
/// Flashback runs in the session and draws the background there.
fn flashback_draws(world: &World<'_>, session: &SessionInfo) -> Option<Resolved> {
    if session.session != Session::I3 || !session.requires("gnome-flashback") {
        return None;
    }
    let (schema, key) = world.key(FLASHBACK, "root-background")?;
    let resolved = world.resolve(schema, key, session);
    (resolved.value == Value::Bool(true)).then_some(resolved)
}

/// The picture sway's look draws: `regolith.wallpaper.file` as sway reads
/// it, resolved to a regular file.
fn sway_picture(looks: &Looks<'_>) -> Option<(String, Definition)> {
    let resolved = looks.resources.session(Session::Sway);
    let (value, line) = look::resource(resolved, WALLPAPER_FILE)?;
    let path = wallpaper_path(&looks.world.cx.fs, &looks.home, &value)?;
    Some((path, line.clone()))
}

/// Whether a value names the picture at `path`.
fn names(value: &Value, path: &str) -> bool {
    same_picture(value, &Value::String(file_uri(path)))
}

/// The replaced and never-shown kinds, as one finding about the chosen
/// picture.
fn chosen_picture(looks: &Looks<'_>) -> Result<Vec<Proposal>, CheckError> {
    let world = &looks.world;
    let Some(first) = world.installed().next() else {
        return Ok(Vec::new());
    };
    let Some(resolved) = background(world, first, "picture-uri") else {
        return Ok(Vec::new());
    };
    if !World::from_user(&resolved) {
        return Ok(Vec::new());
    }
    let Some(path) = resolved.value.as_str().and_then(file_uri_path) else {
        return Ok(Vec::new());
    };
    let chosen = Chosen { resolved, path };
    let shown = |value: &Value| same_picture(value, &chosen.resolved.value);
    let mut sessions = Vec::new();
    let mut consequences = Vec::new();
    let mut evidence = vec![
        Evidence::file(chosen.resolved.origin.path()).with_note(note(
            BACKGROUND,
            "picture-uri",
            &chosen.resolved.value,
        )),
    ];
    // replaced (i3): the look writes another picture-uri.
    if let Some(i3) = looks.installed(Session::I3) {
        let expected = looks
            .prediction(Session::I3)
            .and_then(|p| p.get(BACKGROUND, "picture-uri"));
        if let (Some(_), Some(write)) = (flashback_draws(world, i3), expected) {
            if !shown(&write.value) {
                let when = if looks.has_flags(Session::I3)? {
                    "when `regolith-look refresh` or `regolith-look set` next runs"
                } else {
                    "at the next login"
                };
                let instead = if write.value.as_str() == Some("none") {
                    "plain colour background (picture-uri 'none')".to_owned()
                } else {
                    format!("picture {}", write.value.print())
                };
                sessions.push(Session::I3);
                consequences.push(format!("i3 replaces it with the look's {instead} {when}"));
                evidence.push(resource_evidence(&write.source));
            }
        }
    }
    // never-shown (sway): sway draws its resources' picture, or the
    // other picture of a Default/Dark pair.
    if looks.installed(Session::Sway).is_some() {
        let drawn = sway_picture(looks);
        let dark = looks
            .installed(Session::Sway)
            .and_then(|s| background(world, s, "picture-uri-dark"));
        let matches = drawn.as_ref().is_some_and(|(path, _)| {
            names(&chosen.resolved.value, path)
                || dark.as_ref().is_some_and(|d| names(&d.value, path))
        });
        if !matches {
            sessions.push(Session::Sway);
            let line = match &drawn {
                Some((path, line)) => {
                    consequences.push(format!(
                        "sway never shows it: it draws {path} from regolith.wallpaper.file"
                    ));
                    Some(line.clone())
                }
                None => {
                    consequences.push(
                        "sway never shows it: it draws the background from the look's resources"
                            .to_owned(),
                    );
                    look::resource(looks.resources.session(Session::Sway), WALLPAPER_PRIMARY)
                        .map(|(_, line)| line.clone())
                }
            };
            // Both sessions may draw from the same line: it is named once.
            if let Some(line) = line.as_ref().map(resource_evidence) {
                if !evidence.contains(&line) {
                    evidence.push(line);
                }
            }
        }
    }
    if sessions.is_empty() {
        return Ok(Vec::new());
    }
    let message = format!(
        "the wallpaper chosen in GNOME ({}): {}",
        String::from_utf8_lossy(&chosen.path),
        consequences.join("; ")
    );
    let finding = evidence
        .into_iter()
        .fold(
            Finding::new(Wallpaper::ID, Severity::Warning, message),
            Finding::with_evidence,
        )
        .with_sessions(&sessions);
    Ok(vec![resource_fix(looks, finding, &chosen, &sessions)?])
}

/// Whether a picture path can go on a resource line as it is.
fn safe_path(path: &[u8]) -> bool {
    let allowed = |b: &u8| b.is_ascii_alphanumeric() || b"/._+,@%=~ -".contains(b);
    !path.is_empty()
        && path.iter().all(allowed)
        && path.first() != Some(&b' ')
        && path.last() != Some(&b' ')
}

/// The guided fix: the chosen picture (and its options, when the loader
/// would write others) in each affected session's user Xresources file.
fn resource_fix(
    looks: &Looks<'_>,
    finding: Finding,
    chosen: &Chosen,
    sessions: &[Session],
) -> Result<Proposal, CheckError> {
    let fs = &looks.world.cx.fs;
    let mut destinations = std::collections::BTreeMap::<String, Vec<Session>>::new();
    for &session in sessions {
        let Some(file) = looks.layers(session).user_path("Xresources") else {
            return Ok(Proposal::manual(finding));
        };
        destinations.entry(file).or_default().push(session);
    }
    let shown = join_names(
        &destinations
            .keys()
            .map(|file| looks.home.tilde(file))
            .collect::<Vec<_>>(),
    );
    let manual = |why: &str| {
        Proposal::manual(finding.clone().with_fix(
            Wallpaper::FIX_CLASS,
            format!("Set regolith.wallpaper.file to the picture in {shown}; {TAKES_EFFECT}. {why}"),
        ))
    };
    let Some(path) = std::str::from_utf8(&chosen.path)
        .ok()
        .filter(|p| safe_path(p.as_bytes()))
    else {
        return Ok(manual(
            "The picture's path has characters a resource line does not keep as they are, so the doctor leaves the change to you.",
        ));
    };
    if fs.kind(path)? != FileKind::File {
        return Ok(manual(
            "The picture is not a regular file, so the doctor leaves the change to you.",
        ));
    }
    let mut edits = Vec::new();
    let mut summary = Vec::new();
    for (file, sessions) in destinations {
        let text = fs.read_to_string(&file)?;
        if text
            .as_deref()
            .is_some_and(|t| t.lines().any(is_preprocessor))
        {
            return Ok(manual(
                "The file has preprocessor lines, so the doctor leaves the change to you.",
            ));
        }
        let (changes, names) = wallpaper_edits(looks, &file, &sessions, path, text.as_deref());
        edits.extend(changes);
        summary.push(format!(
            "{} in {}",
            names.join(" and "),
            looks.home.tilde(&file)
        ));
    }
    Ok(Proposal {
        finding: finding.with_fix(
            Wallpaper::FIX_CLASS,
            format!("Set {}; {TAKES_EFFECT}.", join_names(&summary)),
        ),
        repair: Repair::Edits(edits),
    })
}

fn wallpaper_edits(
    looks: &Looks<'_>,
    file: &str,
    sessions: &[Session],
    path: &str,
    text: Option<&str>,
) -> (Vec<FileEdit>, Vec<String>) {
    let mut lines = vec![(WALLPAPER_FILE, path.to_owned())];
    // The options, when the effective ones are not what the loader would
    // write once the picture is the resource's.
    let options = sessions
        .first()
        .and_then(|s| looks.installed(*s))
        .and_then(|s| background(&looks.world, s, "picture-options"))
        .and_then(|r| r.value.as_str().map(str::to_owned));
    if let Some(options) = options {
        let differs = sessions.iter().any(|s| {
            let loader = look::resource(looks.resources.session(*s), WALLPAPER_OPTIONS)
                .map(|(v, _)| v)
                .unwrap_or_else(|| b"wallpaper".to_vec());
            loader != options.as_bytes()
        });
        if differs {
            lines.push((WALLPAPER_OPTIONS, options));
        }
    }
    let found = text.map(literals).unwrap_or_default();
    let mut edits = Vec::new();
    let mut summary = Vec::new();
    for (name, value) in lines {
        let line = format!("{name}: {value}");
        let edit = match found.iter().rfind(|l| l.name == name) {
            Some(literal) => Edit::Splice {
                expect: text.unwrap_or_default().as_bytes()[literal.span.clone()].to_vec(),
                range: literal.span.clone(),
                with: line.into_bytes(),
            },
            None => Edit::Append {
                line: format!("{line}\n").into_bytes(),
            },
        };
        edits.push(FileEdit {
            path: file.to_owned(),
            edit,
        });
        summary.push(format!("{name} to {value}"));
    }
    (edits, summary)
}

/// A picture a session draws, and where it is named.
struct Drawn {
    session: Session,
    path: String,
    named: Evidence,
}

/// The pictures the sessions draw: for i3 the file of the effective
/// `picture-uri` while Flashback draws it, for sway its resources' file.
fn drawn_pictures(looks: &Looks<'_>) -> Result<Vec<Drawn>, CheckError> {
    let world = &looks.world;
    let fs = &world.cx.fs;
    let mut drawn = Vec::new();
    if let Some(i3) = looks.installed(Session::I3) {
        if flashback_draws(world, i3).is_some() {
            if let Some(resolved) = background(world, i3, "picture-uri") {
                let path = resolved
                    .value
                    .as_str()
                    .and_then(file_uri_path)
                    .and_then(|p| String::from_utf8(p).ok());
                if let Some(path) = path {
                    if let Some(real) = fs.canonical(&path)? {
                        if fs.kind(&real)? == FileKind::File {
                            drawn.push(Drawn {
                                session: Session::I3,
                                path: real.to_string_lossy().into_owned(),
                                named: origin_evidence(
                                    &resolved.origin,
                                    note(BACKGROUND, "picture-uri", &resolved.value),
                                ),
                            });
                        }
                    }
                }
            }
        }
    }
    if looks.installed(Session::Sway).is_some() {
        if let Some((path, line)) = sway_picture(looks) {
            drawn.push(Drawn {
                session: Session::Sway,
                path,
                named: resource_evidence(&line),
            });
        }
    }
    Ok(drawn)
}

/// The package-file kind: a drawn picture that is an installed package's
/// file whose bytes no longer match the package's md5sums.
fn package_files(looks: &Looks<'_>) -> Result<Vec<Proposal>, CheckError> {
    let drawn = drawn_pictures(looks)?;
    if drawn.is_empty() {
        return Ok(Vec::new());
    }
    let fs = &looks.world.cx.fs;
    let status = doctor_core::installed::read_database(fs)?.unwrap_or_default();
    let set = InstalledSet::new(&status);
    let files = set.files(fs, |_| true)?;
    let mut paths: Vec<&str> = Vec::new();
    for d in &drawn {
        if !paths.contains(&d.path.as_str()) {
            paths.push(&d.path);
        }
    }
    let mut proposals = Vec::new();
    for path in paths {
        let file_name = path.rsplit('/').next().unwrap_or_default();
        // The package whose file list names the picture, diversions applied.
        let mut owner = None;
        'packages: for (index, package) in set.packages().iter().enumerate() {
            for listed in files.of(index) {
                let located = files.diversions().locate(listed, package.name());
                if located.rsplit('/').next() != Some(file_name) {
                    continue;
                }
                if fs
                    .canonical(located)?
                    .is_some_and(|p| p.to_str() == Some(path))
                {
                    owner = Some((package, listed.clone()));
                    break 'packages;
                }
            }
        }
        let Some((package, listed)) = owner else {
            continue;
        };
        let Some(recorded) = dpkg::read_md5sums(fs, package.stanza)?
            .unwrap_or_default()
            .into_iter()
            .find(|e| e.path == listed)
        else {
            continue;
        };
        let digest = match fs.open(path)? {
            Some(file) => md5::hex_digest(file).map_err(|source| FsError::Io {
                path: path.into(),
                source,
            })?,
            None => continue,
        };
        if digest.eq_ignore_ascii_case(&recorded.hash) {
            continue;
        }
        let name = package.name();
        let by: Vec<&Drawn> = drawn.iter().filter(|d| d.path == path).collect();
        let sessions: Vec<Session> = by.iter().map(|d| d.session).collect();
        let who: Vec<String> = sessions.iter().map(|s| s.to_string()).collect();
        let mut packaged = Evidence::file(path);
        packaged.package = Some(name.to_owned());
        let finding = by
            .iter()
            .map(|d| d.named.clone())
            .fold(
                Finding::new(
                    Wallpaper::ID,
                    Severity::Warning,
                    format!(
                        "the wallpaper {} draws, {path}, is a file of {name} saved over with another picture: an upgrade or reinstall of {name} brings the package's picture back",
                        join_names(&who)
                    ),
                )
                .with_evidence(packaged),
                Finding::with_evidence,
            )
            .with_sessions(&sessions)
            .with_fix(
                FixClass::ReportOnly,
                format!(
                    "Keep your picture outside the package's files, for example in ~/Pictures, and set regolith.wallpaper.file to it; an upgrade or reinstall of {name} puts the package's picture back at {path}."
                ),
            );
        proposals.push(Proposal::manual(finding));
    }
    Ok(proposals)
}

/// Whether a statement is `output <name|*> bg|background …`.
fn is_output_background(text: &str) -> bool {
    let words: Vec<&str> = text.split_whitespace().collect();
    words.len() >= 3
        && words[0].eq_ignore_ascii_case("output")
        && (words[2].eq_ignore_ascii_case("bg") || words[2].eq_ignore_ascii_case("background"))
}

/// The setter kind: wallpaper programs and statements in the home's
/// configuration files that a session draws over.
fn setters(looks: &Looks<'_>) -> Vec<Proposal> {
    let world = &looks.world;
    let fs = &world.cx.fs;
    let wm_world = wm::World::read(fs, Some(&looks.home.home));
    let mut proposals = Vec::new();
    if let Some(i3) = looks.installed(Session::I3) {
        if let Some(layer) = flashback_draws(world, i3) {
            let config = wm_world.config(fs, Session::I3);
            let over = origin_evidence(
                &layer.origin,
                note(FLASHBACK, "root-background", &layer.value),
            );
            for exec in &config.execs {
                if !wm_world.in_home(&exec.origin.path)
                    || !X11_SETTERS.contains(&exec.program.as_str())
                {
                    continue;
                }
                proposals.push(setter(
                    Session::I3,
                    &config,
                    exec.file,
                    exec.line,
                    format!(
                        "{} at {}:{} sets the wallpaper, but GNOME Flashback draws org.gnome.desktop.background over the root window",
                        exec.program, exec.origin.path, exec.origin.line
                    ),
                    over.clone(),
                    "Set the wallpaper with regolith.wallpaper.file in ~/.config/regolith3/Xresources, or turn Flashback's background off with `gsettings set org.gnome.gnome-flashback root-background false` to keep your program's.",
                ));
            }
        }
    }
    if looks.installed(Session::Sway).is_some() {
        let resources = looks.resources.session(Session::Sway);
        let draws = look::resource(resources, WALLPAPER_FILE).is_some()
            || look::resource(resources, WALLPAPER_PRIMARY).is_some();
        let config = wm_world.config(fs, Session::Sway);
        let helper = config
            .execs
            .iter()
            .find(|e| e.kind == ExecKind::ExecAlways && e.program == SWAYBG_HELPER);
        if let (true, Some(helper)) = (draws, helper) {
            let over = Evidence::file(&helper.origin.path)
                .at_line(helper.origin.line)
                .with_note(format!("exec_always {}", helper.command));
            // Statements and execs together, in reading order.
            let mut found: Vec<(usize, usize, String)> = Vec::new();
            for statement in &config.statements {
                let path = &config.files[statement.file].path;
                if wm_world.in_home(path)
                    && !statement.in_block
                    && is_output_background(&statement.text)
                {
                    found.push((statement.file, statement.line, "output … background".into()));
                }
            }
            for exec in &config.execs {
                if wm_world.in_home(&exec.origin.path)
                    && SWAY_SETTERS.contains(&exec.program.as_str())
                {
                    found.push((exec.file, exec.line, exec.program.clone()));
                }
            }
            found.sort_by_key(|(file, line, _)| (*file, *line));
            found.dedup_by_key(|(file, line, _)| (*file, *line));
            for (file, line, what) in found {
                let origin = config.origin(file, line);
                proposals.push(setter(
                    Session::Sway,
                    &config,
                    file,
                    line,
                    format!(
                        "{what} at {}:{} sets the wallpaper, but {SWAYBG_HELPER} draws the look's background over it at every configuration load",
                        origin.path, origin.line
                    ),
                    over.clone(),
                    "Set the wallpaper with regolith.wallpaper.file in ~/.config/regolith3/Xresources, or empty regolith.wallpaper.file and regolith.wallpaper.color.primary there so that regolith-set-swaybg leaves the background alone.",
                ));
            }
        }
    }
    proposals
}

/// One setter finding: the statement, then what draws over it.
fn setter(
    session: Session,
    config: &Config,
    file: usize,
    line: usize,
    message: String,
    over: Evidence,
    fix: &str,
) -> Proposal {
    let origin = config.origin(file, line);
    let statement = Evidence::file(&origin.path)
        .at_line(origin.line)
        .with_note(config.raw(file, line).trim().to_owned());
    Proposal::manual(
        Finding::new(Wallpaper::ID, Severity::Warning, message)
            .with_sessions(&[session])
            .with_evidence(statement)
            .with_evidence(over)
            .with_fix(FixClass::ReportOnly, fix),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_paths_and_output_statements() {
        assert!(safe_path(b"/var/lib/u/Pictures/a b+c,d@e%f=g~h-i.jpg"));
        assert!(!safe_path(b"/var/lib/u/it's.jpg"));
        assert!(!safe_path(b"/var/lib/u/#1.jpg"));
        assert!(!safe_path(b"/var/lib/u/x.jpg "));
        assert!(!safe_path(b" /var/lib/u/x.jpg"));
        assert!(is_output_background("output * bg ~/x.png fill"));
        assert!(is_output_background(
            "output HDMI-A-1 Background /x.png fill"
        ));
        assert!(!is_output_background("output * scale 2"));
        assert!(!is_output_background("output *"));
    }
}
