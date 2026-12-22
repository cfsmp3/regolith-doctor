//! SES-002 (session identity and toolkit backends set for every session)
//! and KBD-005 (input methods forced, or missing).

use std::ops::Range;

use doctor_core::fix::{Edit, FileEdit, Proposal, Repair};
use doctor_core::session::env::{Layer, Scope};
use doctor_core::session::settings::{Layers, wm_dir};
use doctor_core::session::{envd, join};
use doctor_core::{CheckError, Evidence, Finding, FixClass, Session, Severity};

use super::{
    EnvironmentOverrides, Grouped, InputMethod, World, at, finding, sessions_possessive,
    the_sessions,
};
use doctor_core::installed::PackageSystem;

/// What a variable from the SES-002 table breaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Class {
    /// Session identity: portal and override selection in both sessions.
    Identity,
    /// A value only the Wayland session can use.
    WaylandOnly,
    /// A value only the X11 session can use.
    X11Only,
}

const IDENTITY: [&str; 4] = [
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_DESKTOP",
    "XDG_SESSION_TYPE",
    "DESKTOP_SESSION",
];

fn class(name: &str, value: &str) -> Option<Class> {
    if IDENTITY.contains(&name) {
        return Some(Class::Identity);
    }
    match (name, value) {
        ("QT_QPA_PLATFORM", v) if v.starts_with("wayland") => Some(Class::WaylandOnly),
        ("GDK_BACKEND", "wayland")
        | ("CLUTTER_BACKEND", "wayland")
        | ("SDL_VIDEODRIVER", "wayland")
        | ("ELECTRON_OZONE_PLATFORM_HINT", "wayland")
        | ("MOZ_ENABLE_WAYLAND", "1") => Some(Class::WaylandOnly),
        ("QT_QPA_PLATFORM", "xcb") | ("GDK_BACKEND", "x11") | ("SDL_VIDEODRIVER", "x11") => {
            Some(Class::X11Only)
        }
        _ => None,
    }
}

impl Class {
    /// Whether a value of this class breaks a session.
    fn breaks(self, session: Session) -> bool {
        match self {
            Class::Identity => true,
            Class::WaylandOnly => session == Session::I3,
            Class::X11Only => session == Session::Sway,
        }
    }

    /// The session's environment file a line of this class belongs in.
    fn destination(self) -> Option<Session> {
        match self {
            Class::Identity => None,
            Class::WaylandOnly => Some(Session::Sway),
            Class::X11Only => Some(Session::I3),
        }
    }
}

/// One cause of a SES-002 finding.
#[derive(Debug, Clone)]
struct Cause {
    severity: Severity,
    class: Class,
    value: String,
    /// The `environment.d` step that set it, for a user file's line.
    step: Option<envd::Step>,
    /// The file as the user knows it: for `environment.d`, the entry in the
    /// directory, which may be a link to (or lie in a linked directory
    /// leading to) the file in the key.
    entry: String,
}

/// SES-002's causes, grouped by variable and source line.
fn causes(world: &World) -> Grouped<(String, String, u32, Option<Severity>), Cause> {
    let mut grouped = Grouped::new();
    let home = world.inputs.home.as_deref();
    // Keep the original grouping on modern-only systems. A builtin
    // session can give the same assignment a distinct severity.
    let split = world.models.iter().any(|model| model.builtin.is_some());
    let group = |severity| split.then_some(severity);
    for model in &world.models {
        let session = model.spec.session;
        let env = &model.env;
        let scope = if model.builtin.is_some() {
            &env.window_manager
        } else {
            &env.session
        };
        for name in IDENTITY {
            let Some((value, steps)) = env.envd.vars.get(name) else {
                continue;
            };
            let Some(&last) = steps.last() else {
                continue;
            };
            let step = &env.envd.steps[last];
            // A line of /etc/environment also arrives through pam, in effect.
            let origin = scope.get(name).and_then(|v| v.last());
            let pam = origin.is_some_and(|o| {
                o.layer == Layer::Pam && o.at() == Some((step.path.as_str(), step.line))
            });
            let replaced = if model.builtin.is_some() && session == Session::Sway {
                origin.is_some_and(|o| o.layer != Layer::EnvironmentD) && !pam
            } else {
                env.login.contains_key(name) && !pam
            };
            let severity = if replaced {
                Severity::Info
            } else {
                Severity::Warning
            };
            grouped.add(
                (
                    name.to_owned(),
                    step.path.clone(),
                    step.line,
                    group(severity),
                ),
                session,
                Cause {
                    severity,
                    class: Class::Identity,
                    value: value.clone(),
                    step: user_step(step, home),
                    entry: known(step, home),
                },
            );
            // Earlier lines of the user's own files that a later one
            // hides would count once that one is gone; they go in the same
            // run, so that one `fix` leaves none.
            for earlier in hidden(&env.envd, name, last, home) {
                grouped.add(
                    (
                        name.to_owned(),
                        earlier.path.clone(),
                        earlier.line,
                        group(severity),
                    ),
                    session,
                    Cause {
                        severity,
                        class: Class::Identity,
                        value: earlier.value.clone().unwrap_or_default(),
                        step: Some(earlier.clone()),
                        entry: known(earlier, home),
                    },
                );
            }
        }
        for (name, var) in scope {
            let Some(value) = var.value.text() else {
                continue;
            };
            let Some(class) = class(name, value) else {
                continue;
            };
            let Some(origin) = var.last() else {
                continue;
            };
            let effective_source = matches!(
                origin.layer,
                Layer::EnvironmentD | Layer::Pam | Layer::Profile
            );
            if !effective_source || !class.breaks(session) {
                continue;
            }
            if class == Class::Identity && origin.layer == Layer::EnvironmentD {
                continue;
            }
            let Some((path, line)) = origin.at() else {
                continue;
            };
            let last = (origin.layer == Layer::EnvironmentD)
                .then(|| env.envd.vars.get(name).and_then(|(_, steps)| steps.last()))
                .flatten()
                .copied();
            let step = last.and_then(|i| user_step(&env.envd.steps[i], home));
            let entry = match last {
                Some(i) => known(&env.envd.steps[i], home),
                None => path.to_owned(),
            };
            grouped.add(
                (
                    name.clone(),
                    path.to_owned(),
                    line,
                    group(Severity::Warning),
                ),
                session,
                Cause {
                    severity: Severity::Warning,
                    class,
                    value: value.to_owned(),
                    step,
                    entry,
                },
            );
        }
        // A toolkit value from environment.d: earlier lines of the user's
        // own files that the effective one hides would count once it has
        // moved, so the ones that break this session move in the same run.
        for (name, var) in scope {
            let Some(origin) = var.last() else {
                continue;
            };
            if origin.layer != Layer::EnvironmentD || IDENTITY.contains(&name.as_str()) {
                continue;
            }
            let Some(&last) = env.envd.vars.get(name).and_then(|(_, steps)| steps.last()) else {
                continue;
            };
            for earlier in hidden(&env.envd, name, last, home) {
                let value = earlier.value.clone().unwrap_or_default();
                let Some(class) = class(name, &value).filter(|c| c.breaks(session)) else {
                    continue;
                };
                grouped.add(
                    (
                        name.clone(),
                        earlier.path.clone(),
                        earlier.line,
                        group(Severity::Warning),
                    ),
                    session,
                    Cause {
                        severity: Severity::Warning,
                        class,
                        value,
                        step: Some(earlier.clone()),
                        entry: known(earlier, home),
                    },
                );
            }
        }
    }
    grouped
}

/// The assignments of `name` in the user's own `environment.d` files that
/// the step at `last` hides: earlier, with a value.
fn hidden<'a>(
    envd: &'a envd::Outcome,
    name: &'a str,
    last: usize,
    home: Option<&'a str>,
) -> impl Iterator<Item = &'a envd::Step> + 'a {
    envd.steps[..last]
        .iter()
        .filter(move |s| s.name == name && s.value.is_some())
        .filter(move |s| user_step(s, home).is_some())
}

/// The name a message gives the file of an `environment.d` step: the
/// entry in the user's own directory, which may be a link or lie in a
/// linked directory, as the user knows it; for the system's directories,
/// the file itself (`/etc/environment` rather than the link to it).
fn known(step: &envd::Step, home: Option<&str>) -> String {
    match home {
        Some(home) if step.entry.starts_with(&join(home, "")) => step.entry.clone(),
        _ => step.path.clone(),
    }
}

/// A file as messages name it: the path the user knows (the entry of an
/// `environment.d` directory), followed by the file it leads to when a
/// link leads elsewhere.
fn shown(entry: &str, path: &str) -> String {
    if entry == path {
        path.to_owned()
    } else {
        format!("{entry} (which leads to {path})")
    }
}

/// The step, when it comes from a file in the user's own
/// `environment.d` directory.
fn user_step(step: &envd::Step, home: Option<&str>) -> Option<envd::Step> {
    let dir = join(home?, ".config/environment.d/");
    step.entry.starts_with(&dir).then(|| step.clone())
}

/// SES-002.
pub(super) fn overrides(world: &World) -> Result<Vec<Finding>, CheckError> {
    Ok(override_fixes(world)?
        .into_iter()
        .map(|p| p.finding)
        .collect())
}

/// SES-002 with its fixes: a plain line of a user `environment.d` file
/// moves to the session's environment file where its value belongs (an
/// identity variable's line is dropped); everything else stays manual.
pub(super) fn override_fixes(world: &World) -> Result<Vec<Proposal>, CheckError> {
    let fs = &world.inputs.fs;
    let mut out = Vec::new();
    for ((name, path, line, _), sessions, cause) in causes(world).into_iter() {
        let file = shown(&cause.entry, &path);
        let message = match (cause.class, cause.severity) {
            (Class::Identity, Severity::Info) => format!(
                "{name}={} set in {file} has no effect: the login environment of {} replaces it",
                cause.value,
                the_sessions(&sessions)
            ),
            (Class::Identity, _) => format!(
                "{name}={} set in {file} overrides {} own identity, which portal and override selection rely on",
                cause.value,
                sessions_possessive(&sessions)
            ),
            (Class::WaylandOnly, _) => format!(
                "{name}={} is set for every session in {file}; it is meant for Wayland and breaks applications in {}",
                cause.value,
                the_sessions(&sessions)
            ),
            (Class::X11Only, _) => format!(
                "{name}={} is set for every session in {file}; it is meant for X11 and breaks applications in {}",
                cause.value,
                the_sessions(&sessions)
            ),
        };
        let evidence =
            vec![at(&cause.entry, Some(line)).with_note(format!("{name}={}", cause.value))];
        let target_session = cause.class.destination();
        let target_model = target_session.and_then(|session| {
            world
                .models
                .iter()
                .find(|model| model.spec.session == session)
        });
        let builtin_target = target_model.is_some_and(|model| model.builtin.is_some());
        let destination = target_session
            .filter(|_| !builtin_target)
            .and_then(|session| {
                let empty = Default::default();
                let vars = target_model.map_or(&empty, |model| &model.env.session);
                Layers::from_vars(session, world.inputs.home.as_deref(), vars)
                    .user_path(&format!("{}/env", wm_dir(session)))
            });
        let movable = match &cause.step {
            Some(step) => {
                let bytes = fs.read(&path)?.unwrap_or_default();
                plain_line(&bytes, step).map(|(range, text)| (bytes, range, text))
            }
            None => None,
        };
        let (repair, class, summary) = match movable {
            _ if builtin_target => (
                Repair::None,
                FixClass::Guided,
                format!(
                    "Review the {name} line in {file}. The builtin launcher has no per-session environment file."
                ),
            ),
            Some((bytes, range, text)) => {
                let mut edits = vec![FileEdit {
                    path: path.clone(),
                    edit: Edit::Splice {
                        expect: bytes[range.clone()].to_vec(),
                        range,
                        with: Vec::new(),
                    },
                }];
                let summary = match &destination {
                    Some(dest) => {
                        let mut appended = text.clone();
                        appended.push(b'\n');
                        edits.push(FileEdit {
                            path: dest.clone(),
                            edit: Edit::Append { line: appended },
                        });
                        format!(
                            "Move line {line} of {file} to {dest}, which only that session reads."
                        )
                    }
                    None => {
                        format!("Remove line {line} of {file}: each session sets {name} itself.")
                    }
                };
                (
                    Repair::Edits(edits),
                    EnvironmentOverrides::FIX_CLASS,
                    summary,
                )
            }
            None => {
                let target = match &destination {
                    Some(dest) => format!(" and set it in {dest} instead"),
                    None => String::new(),
                };
                let in_home = world
                    .inputs
                    .home
                    .as_deref()
                    .is_some_and(|h| path.starts_with(&join(h, "")));
                let how = if in_home { "" } else { " (as root)" };
                (
                    Repair::None,
                    FixClass::Guided,
                    format!("Remove the {name} line from {file}{how}{target}."),
                )
            }
        };
        out.push(Proposal {
            finding: finding(
                EnvironmentOverrides::ID,
                cause.severity,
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

/// A line that can move verbatim into an environment file: a valid
/// `NAME=VALUE` alone on its line, with a value, and no `$` (the
/// environment file expands nothing). Returns the range that deletes the
/// line and the line's text.
fn plain_line(bytes: &[u8], step: &envd::Step) -> Option<(Range<usize>, Vec<u8>)> {
    let raw = &step.raw;
    if raw.line != raw.last_line || raw.value.as_deref().is_none_or(<[u8]>::is_empty) {
        return None;
    }
    if bytes[raw.span.clone()].contains(&b'$') {
        return None;
    }
    let start = bytes[..raw.span.start]
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |i| i + 1);
    let end = bytes[raw.span.end..]
        .iter()
        .position(|&b| b == b'\n')
        .map_or(bytes.len(), |i| raw.span.end + i);
    let text = bytes[start..end].to_vec();
    let range = if end < bytes.len() {
        start..end + 1
    } else if start > 0 {
        start - 1..end
    } else {
        start..end
    };
    Some((range, text))
}

/// Variables that force an input method.
const IM_VARS: [&str; 4] = [
    "GTK_IM_MODULE",
    "QT_IM_MODULE",
    "XMODIFIERS",
    "SDL_IM_MODULE",
];

/// im-config's frameworks and the package each needs.
const FRAMEWORKS: [(&str, &str); 9] = [
    ("ibus", "ibus"),
    ("fcitx", "fcitx"),
    ("fcitx5", "fcitx5"),
    ("uim", "uim"),
    ("hime", "hime"),
    ("gcin", "gcin"),
    ("scim", "scim"),
    ("kime", "kime"),
    ("nabi", "nabi"),
];

/// KBD-005.
pub(super) fn input_method(world: &World) -> Result<Vec<Finding>, CheckError> {
    let home = world.inputs.home.as_deref();
    let mut grouped: Grouped<(String, String, u32), (String, String)> = Grouped::new();
    for model in &world.models {
        for scope in [Scope::Session, Scope::WindowManager] {
            for name in IM_VARS {
                let Some(var) = model.env.scope(scope).get(name) else {
                    continue;
                };
                let Some(origin) = var.last() else {
                    continue;
                };
                if !matches!(
                    origin.layer,
                    Layer::EnvironmentD | Layer::Pam | Layer::Profile | Layer::EnvFile
                ) {
                    continue;
                }
                let Some((path, line)) = origin.at() else {
                    continue;
                };
                let value = var.value.text().unwrap_or("(unknown)").to_owned();
                let envd = &model.env.envd;
                let entry = (origin.layer == Layer::EnvironmentD)
                    .then(|| envd.vars.get(name).and_then(|(_, steps)| steps.last()))
                    .flatten()
                    .map_or_else(|| path.to_owned(), |&i| known(&envd.steps[i], home));
                grouped.add(
                    (name.to_owned(), path.to_owned(), line),
                    model.spec.session,
                    (value, entry),
                );
            }
        }
    }
    let mut out = Vec::new();
    for ((name, path, line), sessions, (value, entry)) in grouped.into_iter() {
        let file = shown(&entry, &path);
        out.push(finding(
            InputMethod::ID,
            Severity::Warning,
            &sessions,
            format!(
                "{name}={value} from {file} forces an input method on every application of {}; a forced xim breaks dead keys and compose",
                the_sessions(&sessions)
            ),
            vec![at(&entry, Some(line)).with_note(format!("{name}={value}"))],
            InputMethod::FIX_CLASS,
            format!(
                "Remove the {name} line from {file} and choose the input method with {} instead.",
                match world.inputs.system {
                    PackageSystem::Dpkg => "im-config",
                    PackageSystem::Rpm => "imsettings-switch",
                }
            ),
        ));
    }
    if let Some((path, line, framework)) = im_config_selection(&world.inputs)? {
        if let Some(&(_, package)) = FRAMEWORKS
            .iter()
            .find(|entry| entry.0 == framework.as_str())
        {
            if !world.inputs.is_installed(package) {
                let sessions: Vec<Session> = world.models.iter().map(|m| m.spec.session).collect();
                out.push(finding(
                        InputMethod::ID,
                        Severity::Warning,
                        &sessions,
                        format!("{path} selects the {framework} input method framework, which is not installed, so no input method starts"),
                        vec![Evidence::file(&path).at_line(line)],
                        InputMethod::FIX_CLASS,
                        format!("Install {package} (`sudo apt install {package}`) or pick another framework with im-config."),
                    ));
            }
        }
    }
    Ok(out)
}

/// The last im-config selection in the home. Fedora's imsettings uses
/// different files.
pub(super) fn im_config_selection(
    inputs: &doctor_core::session::Inputs,
) -> Result<Option<(String, u32, String)>, CheckError> {
    let Some(path) = (inputs.system == PackageSystem::Dpkg)
        .then(|| inputs.in_home(".xinputrc"))
        .flatten()
    else {
        return Ok(None);
    };
    let text = inputs.fs.read_to_string(&path)?.unwrap_or_default();
    let selected = text
        .lines()
        .enumerate()
        .filter_map(|(i, line)| {
            let mut words = line.split_whitespace();
            if words.next() == Some("run_im") {
                Some((i as u32 + 1, words.next()?.to_owned()))
            } else {
                None
            }
        })
        .last();
    Ok(selected.map(|(line, framework)| (path, line, framework)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::fixture::{HOME, builtin, regolith, run};

    #[test]
    fn modern_sessions_keep_their_shared_environment_finding() {
        let tree = regolith("");
        tree.file("/etc/environment", "XDG_CURRENT_DESKTOP=sway\n")
            .link(
                "/usr/lib/environment.d/99-environment.conf",
                "/etc/environment",
            )
            .file(
                &format!("{HOME}/.xsessionrc"),
                "export XDG_CURRENT_DESKTOP=Regolith\n",
            );
        let findings = run(&EnvironmentOverrides, &tree);
        let common: Vec<_> = findings
            .iter()
            .filter(|f| f.evidence[0].path.as_deref() == Some("/etc/environment"))
            .collect();
        assert_eq!(common.len(), 1);
        assert_eq!(common[0].severity, Severity::Info);
        assert_eq!(common[0].sessions, [Session::I3, Session::Sway]);
    }

    #[test]
    fn builtin_sway_overrides_the_desktop_from_environment_d_only_in_3_1() {
        let path = format!("{HOME}/.config/environment.d/50-desktop.conf");
        for (version, expected) in [
            (
                "0.9.6-1regolith-jammy",
                vec![
                    (Severity::Info, vec![Session::I3]),
                    (Severity::Warning, vec![Session::Sway]),
                ],
            ),
            (
                "1.0.5-1regolith-jammy",
                vec![(Severity::Info, vec![Session::I3, Session::Sway])],
            ),
        ] {
            let tree = builtin(version);
            tree.file(&path, "XDG_CURRENT_DESKTOP=sway\n");
            let mut actual: Vec<_> = run(&EnvironmentOverrides, &tree)
                .into_iter()
                .map(|f| {
                    assert_eq!(f.evidence[0].path.as_deref(), Some(path.as_str()));
                    (f.severity, f.sessions)
                })
                .collect();
            actual.sort_by(|a, b| a.1.cmp(&b.1));
            assert_eq!(actual, expected, "{version}");
        }
    }

    #[test]
    fn builtin_sway_3_1_keeps_the_session_type_from_environment_d() {
        let tree = builtin("1.0.5-1regolith-jammy");
        tree.file(
            &format!("{HOME}/.config/environment.d/50-type.conf"),
            "XDG_SESSION_TYPE=x11\n",
        );
        let findings = run(&EnvironmentOverrides, &tree);
        let sway: Vec<_> = findings
            .iter()
            .filter(|f| f.sessions.contains(&Session::Sway))
            .collect();
        assert_eq!(sway.len(), 1);
        assert_eq!(sway[0].severity, Severity::Warning);
        assert!(sway[0].message.contains("XDG_SESSION_TYPE=x11"));
    }
    #[test]
    fn classes() {
        assert_eq!(
            class("QT_QPA_PLATFORM", "wayland;xcb"),
            Some(Class::WaylandOnly)
        );
        assert_eq!(class("QT_QPA_PLATFORM", "xcb"), Some(Class::X11Only));
        assert_eq!(class("MOZ_ENABLE_WAYLAND", "0"), None);
        assert_eq!(class("DESKTOP_SESSION", "anything"), Some(Class::Identity));
        assert!(Class::WaylandOnly.breaks(Session::I3));
        assert!(!Class::WaylandOnly.breaks(Session::Sway));
    }

    #[test]
    fn plain_lines() {
        let step = |text: &str| {
            let raw = doctor_core::session::envfile::parse(text.as_bytes())
                .pop()
                .unwrap();
            envd::Step {
                name: raw.name_str(),
                value: None,
                path: String::new(),
                entry: String::new(),
                line: raw.line,
                extends: false,
                raw,
            }
        };
        let text = "A=1\nQT_QPA_PLATFORM=wayland\n";
        let (range, line) = plain_line(text.as_bytes(), &step(text)).unwrap();
        assert_eq!(&text[range], "QT_QPA_PLATFORM=wayland\n");
        assert_eq!(line, b"QT_QPA_PLATFORM=wayland");
        let text = "A=1\nQT_QPA_PLATFORM=\"wayland\"";
        let (range, _) = plain_line(text.as_bytes(), &step(text)).unwrap();
        assert_eq!(&text[range], "\nQT_QPA_PLATFORM=\"wayland\"");
        // The only line of a file without a final newline: the whole file.
        let text = "GDK_BACKEND=wayland";
        let (range, _) = plain_line(text.as_bytes(), &step(text)).unwrap();
        assert_eq!(range, 0..text.len());
        assert!(plain_line(b"Q=\n", &step("Q=\n")).is_none());
        assert!(plain_line(b"Q=$X\n", &step("Q=$X\n")).is_none());
        assert!(plain_line(b"Q=a\\\nb\n", &step("Q=a\\\nb\n")).is_none());
    }
}
