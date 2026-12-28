//! Browser shortcut, default-app parity, media keys and xdg-utils inputs.

use std::path::Path;

use doctor_core::session::SessionModel;
use doctor_core::session::env::Scope;
use doctor_core::session::programs::Resolution;
use doctor_core::wm::{self, commands::shell};
use doctor_core::xres::session::{self as xsession, HomeFiles};
use doctor_core::{CheckError, CheckId, Evidence, Finding, Session, Severity};

use crate::packager::Packager;
use crate::settings;
use crate::wm_view::WmConfig;

use super::default_app_lookup::{Answer, Association, Lookup, Programs, Rejection, Source};
use super::input_methods::marker;
use super::{BOTH, BrowserShortcut, DefaultAppParity, Grouped, MediaKeyParity, World, XdgInputs};

const RESOURCE: &str = "wm.program.browser";
const HTTP: &str = "x-scheme-handler/http";
const HTTPS: &str = "x-scheme-handler/https";
const MAIL: &str = "x-scheme-handler/mailto";
const MEDIA: &str = "audio/x-vorbis+ogg";
const GHELP: &str = "x-scheme-handler/ghelp";
const HELP: &str = "x-scheme-handler/help";
const GNOME_ID: &str = "GNOME_DESKTOP_SESSION_ID";
const OVERRIDE: &str = "XDG_UTILS_OVERRIDE_DE";
const TOOLS: [(&str, &str); 3] = [
    ("xdg-open", "XDG_UTILS_OPEN_OVERRIDE_DE"),
    ("xdg-settings", "XDG_UTILS_SETTINGS_OVERRIDE_DE"),
    ("xdg-mime", "XDG_UTILS_MIME_OVERRIDE_DE"),
];
const GNOME_SESSION: [&str; 3] = [
    "/usr/bin/gnome-session",
    "/usr/libexec/gnome-session-binary",
    "/usr/libexec/gnome-session-service",
];

struct Mode<'a> {
    model: &'a SessionModel,
    modern: bool,
    legacy_generic: bool,
}

#[derive(PartialEq, Eq, Debug)]
enum DesktopMode<'a> {
    Override(&'a str),
    Gnome,
    Generic,
}

impl<'a> Mode<'a> {
    fn read(model: &'a SessionModel, programs: &Programs<'_>) -> Self {
        let modern = programs.packaged("xdg-settings").is_some_and(|file| {
            marker(programs.fs, &file, OVERRIDE.as_bytes())
                .ok()
                .flatten()
                == Some(true)
        });
        let gnome = || {
            model.env.scope(Scope::WindowManager).contains_key(GNOME_ID)
                || GNOME_SESSION.iter().any(|file| {
                    marker(programs.fs, file, GNOME_ID.as_bytes())
                        .ok()
                        .flatten()
                        == Some(true)
                })
        };
        Self {
            model,
            modern,
            legacy_generic: !modern
                && !gnome()
                && programs.resolve("dbus-send") == Resolution::Missing,
        }
    }

    fn browser_env(&self, lookup: &Lookup<'_>) -> Option<Answer> {
        if !self.legacy_generic {
            return None;
        }
        let (value, source) = variable(self.model, "BROWSER")?;
        let mut answer = lookup.binary_entry(value.split(':').next()?.trim())?;
        answer.source = source;
        Some(answer)
    }

    fn invocation(&self, tool_override: &str) -> DesktopMode<'_> {
        if self.modern {
            for name in [tool_override, OVERRIDE] {
                if let Some((value, _)) =
                    variable(self.model, name).filter(|(value, _)| !value.is_empty())
                {
                    return DesktopMode::Override(value);
                }
            }
            if self.model.desktops.iter().any(|desktop| desktop == "GNOME") {
                return DesktopMode::Gnome;
            }
            return DesktopMode::Generic;
        }
        if self.legacy_generic {
            DesktopMode::Generic
        } else {
            DesktopMode::Gnome
        }
    }

    fn query(&self, lookup: &Lookup<'_>, mime: &str) -> Option<Answer> {
        let mode = self.invocation("XDG_UTILS_SETTINGS_OVERRIDE_DE");
        if !self.modern && mode == DesktopMode::Generic && matches!(mime, HTTP | HTTPS) {
            self.browser_env(lookup)
                .or_else(|| lookup.xdg(mime))
                .or_else(|| lookup.binary_entry("x-www-browser"))
        } else {
            lookup.xdg(mime)
        }
    }
}

fn variable<'a>(model: &'a SessionModel, name: &str) -> Option<(&'a str, Source)> {
    let var = model.env.scope(Scope::WindowManager).get(name)?;
    let origin = var.last()?;
    Some((
        var.value.text()?,
        Source::new(origin.path.as_deref()?, origin.line),
    ))
}

fn browser_command(world: &World, wm: &wm::World, session: Session) -> Option<(String, Source)> {
    let home = world.inputs.home.as_deref().map(HomeFiles::new);
    let fs = &world.inputs.fs;
    let resolved = xsession::resolve(fs, home.as_ref(), session);
    if !resolved.uses_default(RESOURCE.as_bytes()) {
        let definition = &resolved.lookup(RESOURCE.as_bytes())?.definition;
        return Some((
            String::from_utf8_lossy(&definition.value).into_owned(),
            Source::new(&definition.path, definition.line),
        ));
    }
    let config = wm.config(fs, session);
    let variable = config
        .variables
        .iter()
        .rev()
        .find(|v| v.kind == wm::VarKind::SetFromResource && v.name == RESOURCE)?;
    Some((
        variable.default.clone()?,
        Source::new(&variable.origin.path, variable.origin.line),
    ))
}

fn gtk_queries(command: &str) -> impl Iterator<Item = Vec<&str>> {
    let mut arguments = shell::words(command).into_iter().map(|word| &command[word]);
    std::iter::from_fn(move || {
        loop {
            arguments.find(|word| {
                word.trim_matches(['\'', '"']).rsplit('/').next() == Some("gtk-launch")
            })?;
            let word = arguments.next()?;
            let word = if word == "--" {
                arguments.next()?
            } else {
                word
            };
            let word = word.trim_matches('"');
            let Some(call) = word
                .strip_prefix("$(")
                .and_then(|w| w.strip_suffix(')'))
                .or_else(|| {
                    word.strip_prefix(char::from(96))
                        .and_then(|w| w.strip_suffix(char::from(96)))
                })
            else {
                continue;
            };
            return Some(
                call.split_whitespace()
                    .map(|word| word.trim_matches(['\'', '"']))
                    .collect(),
            );
        }
    })
}

fn browser_type(command: &str) -> Option<(&str, &'static str)> {
    for words in gtk_queries(command) {
        match words.as_slice() {
            [tool, "get", "default-web-browser"]
            | [tool, "get", "default-url-scheme-handler", "http"]
                if tool.rsplit('/').next() == Some("xdg-settings") =>
            {
                return Some((tool, HTTP));
            }
            [tool, "get", "default-url-scheme-handler", "https"]
                if tool.rsplit('/').next() == Some("xdg-settings") =>
            {
                return Some((tool, HTTPS));
            }
            _ => {}
        }
    }
    None
}

type Causes = Grouped<(Kind, Option<Source>, String), Vec<Evidence>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    NoHelper,
    NoDefault,
    Unlaunchable,
    Differs,
    Shadowed,
    Hidden,
    Scheme,
    Parent,
    AddedOnly,
    Removed,
    MissingFirst,
    CacheOrder,
    GenericMode,
    BrowserEnv,
    OverrideDe,
    ShadowedHelper,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::NoHelper => "no-helper",
            Self::NoDefault => "no-default",
            Self::Unlaunchable => "unlaunchable",
            Self::Differs => "differs",
            Self::Shadowed => "shadowed",
            Self::Hidden => "hidden",
            Self::Scheme => "scheme",
            Self::Parent => "parent",
            Self::AddedOnly => "added-only",
            Self::Removed => "removed",
            Self::MissingFirst => "missing-first",
            Self::CacheOrder => "cache-order",
            Self::GenericMode => "generic-mode",
            Self::BrowserEnv => "browser-env",
            Self::OverrideDe => "override-de",
            Self::ShadowedHelper => "shadowed-helper",
        }
    }

    fn severity(self) -> Severity {
        match self {
            Self::Shadowed | Self::OverrideDe => Severity::Info,
            _ => Severity::Warning,
        }
    }

    fn finding(
        self,
        id: CheckId,
        sessions: &[Session],
        message: String,
        evidence: Vec<Evidence>,
    ) -> Finding {
        evidence.into_iter().fold(
            Finding::new(id, self.severity(), message)
                .with_sessions(sessions)
                .with_evidence(Evidence::default().with_note(self.label())),
            Finding::with_evidence,
        )
    }
}

fn record(
    causes: &mut Causes,
    session: Session,
    kind: Kind,
    source: Option<Source>,
    message: String,
    evidence: Vec<Evidence>,
) {
    causes.add((kind, source, message), session, evidence);
}

fn findings(causes: Causes, id: CheckId) -> Vec<Finding> {
    causes
        .into_iter()
        .map(|((kind, _, message), sessions, evidence)| {
            kind.finding(id, &sessions, message, evidence)
        })
        .collect()
}

pub(super) fn browser(world: &World) -> Result<Vec<Finding>, CheckError> {
    let wm = wm::World::read(&world.inputs.fs, world.inputs.home.as_deref());
    let mut causes = Grouped::new();
    for model in &world.models {
        let session = model.spec.session;
        let Some((command, origin)) = browser_command(world, &wm, session) else {
            continue;
        };
        let Some((tool, mime)) = browser_type(&command) else {
            continue;
        };
        let programs = Programs::new(&world.inputs, model);
        if programs.resolve(tool) == Resolution::Missing {
            record(
                &mut causes,
                session,
                Kind::NoHelper,
                Some(origin.clone()),
                format!("The browser shortcut needs {tool} on the window manager's PATH"),
                vec![origin.evidence(command)],
            );
            continue;
        }
        let lookup = Lookup::read(&world.inputs, model)?;
        let mode = Mode::read(model, &lookup.programs);
        if let Some(answer) = mode.query(&lookup, mime) {
            let (source, why) = match lookup.gtk(&answer.id) {
                Ok(()) => continue,
                Err(Rejection::Hidden(source)) => {
                    (source, "the desktop entry sets Hidden=true".into())
                }
                Err(Rejection::Failed(source, why)) => (source, why),
                Err(Rejection::Invalid(source)) => (
                    source,
                    "the desktop file does not load as an application".into(),
                ),
                Err(Rejection::Missing) => {
                    (answer.source, "no copy of the desktop entry exists".into())
                }
            };
            let message = format!(
                "The browser shortcut cannot open {} because {why}",
                answer.id
            );
            let evidence = vec![source.evidence(format!("{}: {why}", answer.id))];
            record(
                &mut causes,
                session,
                Kind::Unlaunchable,
                Some(source),
                message,
                evidence,
            );
        } else {
            let unresolved = lookup.unresolved_config(HTTP).or_else(|| {
                mode.legacy_generic
                    .then(|| variable(model, "BROWSER"))
                    .flatten()
                    .map(|(value, source)| (source, format!("BROWSER={value}")))
            });
            if let Some((source, value)) = unresolved {
                let message = format!(
                    "The browser shortcut has no default for the unresolved choice {value}"
                );
                let evidence = vec![source.evidence(value)];
                record(
                    &mut causes,
                    session,
                    Kind::NoDefault,
                    Some(source),
                    message,
                    evidence,
                );
            }
        }
    }
    Ok(findings(causes, BrowserShortcut::ID))
}

pub(super) fn xdg_inputs(world: &World) -> Result<Vec<Finding>, CheckError> {
    let package = Packager::of(&world.inputs.fs).name("dbus-bin");
    let mut causes = Grouped::new();
    let mut browser_follows_env = Vec::new();
    for model in &world.models {
        let s = model.spec.session;
        let programs = Programs::new(&world.inputs, model);
        let mode = Mode::read(model, &programs);
        if mode.legacy_generic {
            if let Some((value, _)) = variable(model, "BROWSER") {
                let lookup = Lookup::read(&world.inputs, model)?;
                if let Some(answer) = mode.browser_env(&lookup) {
                    let message =
                        format!("BROWSER={value} selects the default for the browser shortcut");
                    let evidence = vec![answer.source.evidence(format!("BROWSER={value}"))];
                    record(
                        &mut causes,
                        s,
                        Kind::BrowserEnv,
                        Some(answer.source),
                        message,
                        evidence,
                    );
                    browser_follows_env.push(s);
                }
            }
            let message = format!(
                "xdg-open uses the xdg-utils reader in generic mode because dbus-send ({package}) is missing from the window manager's PATH. It tries the configured handler before BROWSER"
            );
            let evidence =
                vec![Evidence::default().with_note(format!("dbus-send is missing ({package})"))];
            record(&mut causes, s, Kind::GenericMode, None, message, evidence);
        }
        for (tool, specific) in TOOLS {
            if mode.modern {
                if let Some((value, source)) = variable(model, specific) {
                    record_override(&mut causes, s, specific, value, source);
                }
            }
            if let Some(found) = programs.found(tool).filter(|path| programs.in_home(path)) {
                if let Some(packaged) = programs.packaged(tool) {
                    let source = Source::new(found, None);
                    let message = format!(
                        "{} shadows {packaged} on the window manager's PATH",
                        source.path
                    );
                    let evidence =
                        vec![source.evidence(format!("takes precedence over {packaged}"))];
                    record(
                        &mut causes,
                        s,
                        Kind::ShadowedHelper,
                        Some(source),
                        message,
                        evidence,
                    );
                }
            }
        }
        if mode.modern {
            if let Some((value, source)) = variable(model, OVERRIDE) {
                record_override(&mut causes, s, OVERRIDE, value, source);
            }
        }
    }
    Ok(causes
        .into_iter()
        .map(|((kind, _, mut message), sessions, evidence)| {
            if kind == Kind::GenericMode && sessions.iter().any(|s| browser_follows_env.contains(s))
            {
                message.push_str(". The browser shortcut follows BROWSER in ");
                message.push_str(&super::names(&browser_follows_env));
            }
            kind.finding(XdgInputs::ID, &sessions, message, evidence)
        })
        .collect())
}

fn record_override(causes: &mut Causes, session: Session, name: &str, value: &str, source: Source) {
    let assignment = format!("{name}={value}");
    let evidence = vec![source.evidence(&assignment)];
    record(
        causes,
        session,
        Kind::OverrideDe,
        Some(source),
        format!("The installed xdg-utils recognises {assignment}"),
        evidence,
    );
}

fn id(answer: Option<&Answer>) -> Option<&str> {
    answer.map(|answer| answer.id.as_str())
}

fn opens(session: &str, answer: Option<&Answer>, refusal: Option<&Rejection>) -> Evidence {
    match (answer, refusal) {
        (Some(answer), None) => answer
            .source
            .evidence(format!("{session} opens {}", answer.id)),
        (
            Some(answer),
            Some(
                Rejection::Hidden(source)
                | Rejection::Failed(source, _)
                | Rejection::Invalid(source),
            ),
        ) => source.evidence(format!(
            "{session} opens nothing. gtk-launch refuses {}",
            answer.id
        )),
        (Some(answer), Some(Rejection::Missing)) => Evidence::default().with_note(format!(
            "{session} opens nothing. {} has no desktop entry",
            answer.id
        )),
        (None, _) => Evidence::default().with_note(format!("{session} opens nothing")),
    }
}

fn session_specific(source: &Source, this: &SessionModel, other: &SessionModel) -> bool {
    let path = Path::new(&source.path);
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if name == "mimeapps.list"
        && path.parent() == Some(Path::new(this.spec.xdg_dir))
        && !other
            .session_dirs("XDG_CONFIG_DIRS", doctor_core::session::DEFAULT_CONFIG_DIRS)
            .iter()
            .any(|dir| dir == this.spec.xdg_dir)
    {
        return true;
    }
    this.desktops.iter().any(|desktop| {
        name == format!("{}-mimeapps.list", desktop.to_lowercase())
            && !other
                .desktops
                .iter()
                .any(|d| d.eq_ignore_ascii_case(desktop))
    })
}

pub(super) fn defaults(world: &World) -> Result<Vec<Finding>, CheckError> {
    let [i3, sway] = world.models.as_slice() else {
        return Ok(Vec::new());
    };
    let x = Lookup::read(&world.inputs, i3)?;
    let y = Lookup::read(&world.inputs, sway)?;
    let common: Vec<_> = i3
        .desktops
        .iter()
        .filter(|name| {
            sway.desktops
                .iter()
                .any(|other| other.eq_ignore_ascii_case(name))
        })
        .cloned()
        .collect();
    let home = world.inputs.in_home(".config");
    let mut out = Vec::new();
    for mime in [HTTP, HTTPS, MAIL, MEDIA] {
        let a = x.glib(mime);
        let b = y.glib(mime);
        let specific = (id(a.as_ref()) != id(b.as_ref()))
            .then(|| {
                [(a.as_ref(), i3, sway), (b.as_ref(), sway, i3)]
                    .into_iter()
                    .find_map(|(answer, this, other)| {
                        let answer = answer?;
                        session_specific(&answer.source, this, other)
                            .then_some(answer.source.clone())
                    })
            })
            .flatten();
        let (kind, source, why) = if let Some(source) = specific {
            (
                Kind::Differs,
                source,
                "a session-specific default determines the difference",
            )
        } else if let Some(source) = home
            .as_ref()
            .and_then(|home| x.shared_home_choice(home, &common, mime))
        {
            (
                Kind::Shadowed,
                source,
                "the shared desktop-specific list is read before the Settings list",
            )
        } else {
            continue;
        };
        out.push(kind.finding(
            DefaultAppParity::ID,
            BOTH,
            format!("{mime}: {why}"),
            vec![
                source.evidence(format!("{mime}: {why}")),
                opens("X11", a.as_ref(), None),
                opens("sway", b.as_ref(), None),
            ],
        ));
    }
    Ok(out)
}

struct MediaKey {
    name: &'static str,
    setting: &'static str,
    keysym: &'static str,
    i3: &'static str,
    sway: &'static str,
}

const MEDIA_KEYS: [MediaKey; 4] = [
    MediaKey {
        name: "WWW",
        setting: "www",
        keysym: "XF86WWW",
        i3: HTTP,
        sway: HTTP,
    },
    MediaKey {
        name: "Mail",
        setting: "email",
        keysym: "XF86Mail",
        i3: MAIL,
        sway: MAIL,
    },
    MediaKey {
        name: "Media",
        setting: "media",
        keysym: "XF86AudioMedia",
        i3: MEDIA,
        sway: MEDIA,
    },
    MediaKey {
        name: "Help",
        setting: "help",
        keysym: "Help",
        i3: GHELP,
        sway: HELP,
    },
];

fn cause(
    key: &MediaKey,
    x: &Lookup<'_>,
    a: Option<&Answer>,
    b: Option<&Answer>,
    refusal: Option<&Rejection>,
) -> Option<(Kind, Source)> {
    if let Some(Rejection::Hidden(source)) = refusal {
        if id(a) == id(b) {
            return Some((Kind::Hidden, source.clone()));
        }
    }
    if key.i3 != key.sway {
        let same_scheme = x.glib(key.sway);
        let accepted = if refusal.is_none() { b } else { None };
        if id(same_scheme.as_ref()) == id(accepted) {
            return Some((Kind::Scheme, b.or(a)?.source.clone()));
        }
    }
    if key.i3 == MEDIA {
        if let Some(source) = a.and_then(|a| a.parent.clone()) {
            return Some((Kind::Parent, source));
        }
    }
    if let Some(a) = a.filter(|a| a.kind == Association::Added) {
        return Some((Kind::AddedOnly, a.source.clone()));
    }
    if let Some(b) = b {
        if let Some(source) = x.removal(key.i3, &b.id) {
            return Some((Kind::Removed, source));
        }
    }
    if let Some(Rejection::Failed(source, _)) = refusal {
        return Some((Kind::MissingFirst, source.clone()));
    }
    Some((Kind::CacheOrder, b.or(a)?.source.clone()))
}

pub(super) fn media_keys(world: &World) -> Result<Vec<Finding>, CheckError> {
    let [i3, sway] = world.models.as_slice() else {
        return Ok(Vec::new());
    };
    let key_world = settings::World::load(&world.cx)?;
    let families = settings::grabs::media_bindings(&key_world)?;
    let wm = wm::World::read(&world.inputs.fs, world.inputs.home.as_deref());
    let config = WmConfig::new(&wm.config(&world.inputs.fs, Session::Sway));
    let x = Lookup::read(&world.inputs, i3)?;
    let y = Lookup::read(&world.inputs, sway)?;
    let mode = Mode::read(sway, &y.programs);
    let mut out = Vec::new();
    for key in &MEDIA_KEYS {
        let partial = key.i3 != GHELP
            && config.bindings.iter().any(|binding| {
                binding.mode.is_none() && !binding.to_code
                && binding.combo.rsplit('+').next() == Some(key.keysym)
                && match key.sway {
                    HTTP => browser_type(&binding.command).is_some_and(|(_, mime)| mime == HTTP),
                    MAIL => gtk_queries(&binding.command).any(|words| matches!(
                        words.as_slice(), [tool, "get", "default-url-scheme-handler", "mailto"]
                            if tool.rsplit('/').next() == Some("xdg-settings")
                    )),
                    MEDIA => gtk_queries(&binding.command).any(|words| matches!(
                        words.as_slice(), [tool, "query", "default", MEDIA]
                            if tool.rsplit('/').next() == Some("xdg-mime")
                    )),
                    _ => false,
                }
            });
        if !families[0].contains(key.setting) || !(partial || families[1].contains(key.setting)) {
            continue;
        }
        let a = x.glib(key.i3);
        let b = mode.query(&y, key.sway);
        let refusal = b.as_ref().and_then(|answer| y.gtk(&answer.id).err());
        if id(a.as_ref()) == id(b.as_ref().filter(|_| refusal.is_none())) {
            continue;
        }
        let Some((kind, source)) = cause(key, &x, a.as_ref(), b.as_ref(), refusal.as_ref()) else {
            continue;
        };
        let subject = format!("{} ({} and {})", key.name, key.i3, key.sway);
        out.push(kind.finding(
            MediaKeyParity::ID,
            BOTH,
            format!("{subject} opens different applications across sessions"),
            vec![
                source.evidence(format!("{subject}: {}", kind.label())),
                opens("X11", a.as_ref(), None),
                opens("sway", b.as_ref(), refusal.as_ref()),
            ],
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::fixture::{context, regolith};
    use doctor_core::testutil::TempTree;
    use std::os::unix::fs::PermissionsExt;

    const CONFIG: &str = "/home/user/.config/mimeapps.list";
    const SUBCLASSES: &str = "/usr/share/mime/subclasses";
    const LEGACY: &str = "/usr/share/applications/defaults.list";
    const CACHE: &str = "/usr/share/applications/mimeinfo.cache";
    const A: &str = "/usr/share/applications/a.desktop";
    const B: &str = "/usr/share/applications/b.desktop";
    const HOME_A: &str = "/home/user/.local/share/applications/a.desktop";

    fn entry(tree: &TempTree, entry: &str, exec: &str, extra: &str) {
        tree.file(
            entry,
            format!("[Desktop Entry]\nType=Application\nName=App\nExec={exec}\n{extra}"),
        );
    }

    fn program(tree: &TempTree, name: &str, contents: &str) {
        let path = format!("/usr/bin/{name}");
        tree.file(&path, contents);
        std::fs::set_permissions(tree.path(&path), std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn fixture() -> TempTree {
        let tree = regolith("");
        tree.file("/etc/environment", "PATH=/usr/bin\n");
        program(&tree, "a", "");
        program(&tree, "b", "");
        entry(&tree, A, "a", "");
        entry(&tree, B, "b", "");
        tree
    }

    #[test]
    fn browser_fallback_uses_the_executable_and_data_directory_order() {
        let tree = fixture();
        program(&tree, "engine", "");
        tree.link("/usr/bin/browser-proxy", "engine");
        entry(&tree, A, "browser-proxy", "");
        entry(&tree, B, "/usr/bin/engine", "");
        entry(&tree, HOME_A, "engine", "Hidden=true\n");
        let world = World::read(&context(&tree)).unwrap();
        let lookup = Lookup::read(&world.inputs, &world.models[0]).unwrap();
        assert_eq!(
            lookup.binary_entry("browser-proxy").unwrap().id,
            "b.desktop"
        );

        entry(&tree, HOME_A, "engine", "");
        let lookup = Lookup::read(&world.inputs, &world.models[0]).unwrap();
        assert_eq!(
            lookup.binary_entry("browser-proxy").unwrap().source.path,
            HOME_A
        );
    }

    #[test]
    fn generation_and_gnome_markers_select_the_mode() {
        let tree = fixture();
        let check = |expected| {
            let world = World::read(&context(&tree)).unwrap();
            for model in &world.models {
                let programs = Programs::new(&world.inputs, model);
                let mode = Mode::read(model, &programs);
                assert_eq!(mode.invocation("XDG_UTILS_SETTINGS_OVERRIDE_DE"), expected);
            }
        };
        check(DesktopMode::Generic);
        program(&tree, "xdg-settings", "# XDG_UTILS_OVERRIDE_DE_SUFFIX");
        check(DesktopMode::Gnome);
        tree.file("/usr/bin/xdg-settings", "# XDG_UTILS_OVERRIDE_D");
        check(DesktopMode::Generic);
        for path in GNOME_SESSION {
            tree.file(path, GNOME_ID);
            check(DesktopMode::Gnome);
            tree.file(path, "");
        }
        program(&tree, "dbus-send", "");
        check(DesktopMode::Gnome);
    }

    #[test]
    fn a_tool_override_has_priority_over_the_shared_override() {
        let tree = fixture();
        program(&tree, "xdg-settings", OVERRIDE);
        tree.file(
            "/etc/environment",
            format!("PATH=/usr/bin\n{OVERRIDE}=gnome\nXDG_UTILS_SETTINGS_OVERRIDE_DE=xfce\n"),
        );
        let world = World::read(&context(&tree)).unwrap();
        let model = &world.models[0];
        let programs = Programs::new(&world.inputs, model);
        let mode = Mode::read(model, &programs);
        assert_eq!(
            mode.invocation("XDG_UTILS_SETTINGS_OVERRIDE_DE"),
            DesktopMode::Override("xfce")
        );
        assert_eq!(
            mode.invocation("XDG_UTILS_OPEN_OVERRIDE_DE"),
            DesktopMode::Override("gnome")
        );
    }

    #[test]
    fn reader_advances_to_the_next_file_after_one_unusable_line() {
        let tree = fixture();
        entry(&tree, A, "missing", "");
        tree.file(
            CONFIG,
            format!(
                "[Default Applications]\n{HTTP}=absent.desktop;a.desktop;\n{HTTP}=b.desktop;\n"
            ),
        )
        .file(
            LEGACY,
            format!("[Default Applications]\n{HTTP}=unchecked.desktop;\n"),
        );
        let world = World::read(&context(&tree)).unwrap();
        let lookup = Lookup::read(&world.inputs, &world.models[0]).unwrap();
        assert_eq!(lookup.xdg(HTTP).unwrap().id, "unchecked.desktop");
        assert_eq!(lookup.glib(HTTP).unwrap().id, "b.desktop");
        assert_eq!(
            lookup.unresolved_config(HTTP),
            Some((Source::new(CONFIG, 2), "absent.desktop;a.desktop".into()))
        );
        entry(&tree, A, "a", "TryExec=missing\n");
        let lookup = Lookup::read(&world.inputs, &world.models[0]).unwrap();
        assert_eq!(lookup.xdg(HTTP).unwrap().id, "a.desktop");
        assert!(lookup.unresolved_config(HTTP).is_none());
    }

    #[test]
    fn glib_tries_all_defaults_before_associations_and_walks_parents() {
        let tree = fixture();
        tree.file(SUBCLASSES, format!("{MEDIA} audio/ogg\naudio/ogg application/ogg\napplication/ogg {MEDIA}\n"))
            .file(CONFIG, format!("[Added Associations]\n{HTTP}=b.desktop;\n[Removed Associations]\n{HTTP}=a.desktop;\naudio/ogg=a.desktop;\n"))
            .file(LEGACY, format!("[Default Applications]\n{HTTP}=a.desktop;\n"))
            .file(CACHE, "[MIME Cache]\naudio/ogg=a.desktop;\napplication/ogg=b.desktop;\n");
        let world = World::read(&context(&tree)).unwrap();
        let lookup = Lookup::read(&world.inputs, &world.models[0]).unwrap();
        assert_eq!(lookup.glib(HTTP).unwrap().id, "a.desktop");
        let result = lookup.glib(MEDIA).unwrap();
        assert_eq!(result.id, "b.desktop");
        assert_eq!(result.source, Source::new(CACHE, 3));
        assert_eq!(result.parent, Some(Source::new(SUBCLASSES, 1)));
        assert!(lookup.xdg(MEDIA).is_none());
    }

    #[test]
    fn gtk_launch_falls_through_a_bad_exec_but_stops_at_a_hidden_entry() {
        let tree = fixture();
        entry(&tree, HOME_A, "a", "TryExec=missing\n");
        let world = World::read(&context(&tree)).unwrap();
        let lookup = Lookup::read(&world.inputs, &world.models[0]).unwrap();
        assert_eq!(lookup.gtk("a.desktop"), Ok(()));
        entry(&tree, HOME_A, "a", "Hidden=true\n");
        let lookup = Lookup::read(&world.inputs, &world.models[0]).unwrap();
        assert_eq!(
            lookup.gtk("a.desktop"),
            Err(Rejection::Hidden(Source::new(HOME_A, 5)))
        );
    }

    #[test]
    fn the_parent_cause_precedes_a_removed_association() {
        let tree = fixture();
        tree.file(SUBCLASSES, format!("{MEDIA} audio/ogg\n"))
            .file(
                CONFIG,
                format!("[Removed Associations]\n{MEDIA}=a.desktop;\n"),
            )
            .file(
                CACHE,
                format!("[MIME Cache]\n{MEDIA}=a.desktop;\naudio/ogg=b.desktop;\n"),
            );
        let world = World::read(&context(&tree)).unwrap();
        let lookup = Lookup::read(&world.inputs, &world.models[0]).unwrap();
        let a = lookup.glib(MEDIA);
        let b = lookup.xdg(MEDIA);
        assert_eq!(
            lookup.removal(MEDIA, "a.desktop"),
            Some(Source::new(CONFIG, 2))
        );
        assert_eq!(
            cause(&MEDIA_KEYS[2], &lookup, a.as_ref(), b.as_ref(), None),
            Some((Kind::Parent, Source::new(SUBCLASSES, 1)))
        );
    }

    #[test]
    fn xdg_uses_the_highest_preference_desktop_entry_as_a_last_resort() {
        let tree = fixture();
        entry(&tree, A, "a", &format!("MimeType={HTTP};\n"));
        entry(
            &tree,
            B,
            "b",
            &format!("MimeType={HTTP};\nInitialPreference= 20\n"),
        );
        entry(
            &tree,
            HOME_A,
            "a",
            "MimeType=text/html;\nInitialPreference=100\n",
        );
        let world = World::read(&context(&tree)).unwrap();
        let read = || Lookup::read(&world.inputs, &world.models[0]).unwrap();
        let answer = read().xdg(HTTP).unwrap();
        assert_eq!(answer.id, "b.desktop");
        assert_eq!(answer.kind, Association::Desktop);
        assert_eq!(answer.source, Source::new(B, 5));
        assert!(read().glib(HTTP).is_none());

        tree.file(
            LEGACY,
            format!("[Default Applications]\n# No legacy default\n{HTTP}=\n"),
        );
        tree.file(CACHE, format!("[MIME Cache]\n{HTTP}=a.desktop;\n"));
        assert_eq!(read().xdg(HTTP).unwrap().kind, Association::Cache);
        entry(
            &tree,
            A,
            "a",
            &format!("MimeType={HTTP};\nInitialPreference=20\n"),
        );
        entry(
            &tree,
            B,
            "b",
            &format!("MimeType={HTTP};\nInitialPreference=invalid\n"),
        );
        tree.file(CACHE, "");
        assert_eq!(read().xdg(HTTP).unwrap().id, "a.desktop");
        tree.file(
            CONFIG,
            format!("[Default Applications]\n{HTTP}=b.desktop;\n"),
        );
        assert_eq!(read().xdg(HTTP).unwrap().kind, Association::Default);
    }

    #[test]
    fn removal_cannot_suppress_an_explicit_default_or_an_earlier_association() {
        let tree = fixture();
        let lower = "/usr/share/applications/mimeapps.list";
        tree.file(
            lower,
            format!("[Removed Associations]\n{MEDIA}=a.desktop;\n"),
        )
        .file(
            CONFIG,
            format!("[Added Associations]\n{MEDIA}=a.desktop;\n"),
        );
        let world = World::read(&context(&tree)).unwrap();
        let read = || Lookup::read(&world.inputs, &world.models[0]).unwrap();
        assert_eq!(read().glib(MEDIA).unwrap().id, "a.desktop");
        assert!(read().removal(MEDIA, "a.desktop").is_none());

        tree.file(
            CONFIG,
            format!("[Removed Associations]\n{MEDIA}=a.desktop;\n"),
        );
        tree.file(
            CACHE,
            format!("[MIME Cache]\n{MEDIA}=a.desktop;b.desktop;\n"),
        );
        assert_eq!(
            read().removal(MEDIA, "a.desktop"),
            Some(Source::new(CONFIG, 2))
        );
        assert_eq!(read().glib(MEDIA).unwrap().id, "b.desktop");
        assert!(read().removal(MEDIA, "absent.desktop").is_none());

        tree.file(
            LEGACY,
            format!("[Default Applications]\n{MEDIA}=a.desktop;\n"),
        );
        assert_eq!(read().glib(MEDIA).unwrap().id, "a.desktop");
        assert!(read().removal(MEDIA, "a.desktop").is_none());
    }

    #[test]
    fn a_browser_command_must_resolve_to_the_same_executable_as_the_desktop_entry() {
        let tree = fixture();
        program(&tree, "browser", "");
        program(&tree, "orphan", "");
        let other = "/usr/local/bin/browser";
        tree.file(other, "");
        std::fs::set_permissions(tree.path(other), std::fs::Permissions::from_mode(0o755)).unwrap();
        entry(&tree, HOME_A, "/missing/browser", "");
        entry(&tree, A, other, "");
        entry(&tree, B, "browser", "");
        let world = World::read(&context(&tree)).unwrap();
        let lookup = Lookup::read(&world.inputs, &world.models[0]).unwrap();
        assert_eq!(lookup.binary_entry("browser").unwrap().source.path, B);
        assert!(lookup.binary_entry("orphan").is_none());
    }

    #[test]
    fn modern_xdg_utils_without_a_gnome_desktop_does_not_use_legacy_browser() {
        let tree = fixture();
        program(&tree, "xdg-settings", OVERRIDE);
        tree.file("/etc/environment", "PATH=/usr/bin\nBROWSER=a\n");
        let mut world = World::read(&context(&tree)).unwrap();
        let model = &mut world.models[0];
        model.desktops = vec!["sway".into()];
        let lookup = Lookup::read(&world.inputs, model).unwrap();
        let mode = Mode::read(model, &lookup.programs);
        assert_eq!(
            mode.invocation("XDG_UTILS_SETTINGS_OVERRIDE_DE"),
            DesktopMode::Generic
        );
        assert!(mode.browser_env(&lookup).is_none());
        assert!(mode.query(&lookup, HTTP).is_none());
    }

    #[test]
    fn browser_query_accepts_an_explicit_http_handler_and_ignores_other_commands() {
        assert_eq!(
            browser_type("gtk-launch `xdg-settings get default-url-scheme-handler http`"),
            Some(("xdg-settings", HTTP))
        );
        assert_eq!(
            browser_type(
                "gtk-launch other.desktop; gtk-launch $(xdg-settings get default-web-browser)"
            ),
            Some(("xdg-settings", HTTP))
        );
        assert_eq!(
            browser_type("gtk-launch $(xdg-settings get default-url-scheme-handler mailto)"),
            None
        );
    }
}
