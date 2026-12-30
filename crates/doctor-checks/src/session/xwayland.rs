//! Static checks for XWayland and the X11 applications a Regolith session starts.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use doctor_core::external_bar::launch_may_exist;
use doctor_core::fix::{Proposal, Repair};
use doctor_core::session::autostart::Item;
use doctor_core::session::programs::polkit_partial;
use doctor_core::wm::lines::first_word;
use doctor_core::wm::xwayland::{DEFAULT_RESOURCE_MODE, MODE_RESOURCE, Mode, Xwayland};
use doctor_core::wm::{self, Config, Origin};
use doctor_core::xres::cpp::{self, Layout, Options};
use doctor_core::xres::db::{self, Grammar};
use doctor_core::xres::session::{self, HomeFiles};
use doctor_core::{CheckError, Context, Evidence, FileKind, Finding, FixClass, Session, Severity};

use super::compositor::hide;
use super::{
    Grouped, SecondXsettings, World, XwaylandCommands, XwaylandResources, XwaylandSettings, at,
    finding, the_sessions,
};

const GSD_PARTIAL: &str = "/usr/share/regolith/sway/config.d/81_gsd_integrations";
const LOADER: &str = "/usr/lib/regolith/regolith-load-xwayland-resources";
pub(super) const MANAGERS: &[&str] = &[
    "xsettingsd",
    "xfsettingsd",
    "lxsession",
    "lxsettings-daemon",
    "mate-settings-daemon",
    "csd-xsettings",
    "cinnamon-settings-daemon",
];
const SWAY: &[Session] = &[Session::Sway];

/// The WM model can establish applicability without reading other session
/// files. When the installed set is unavailable, XWayland facts are unknown.
pub(super) fn has_installed_session(cx: &Context, scope: &[Session]) -> bool {
    let home = cx.home.as_deref().and_then(Path::to_str);
    let wm = wm::World::read(&cx.fs, home);
    scope.iter().any(|session| wm.is_installed(*session))
}

fn installed(world: &World, session: Session) -> bool {
    world
        .models
        .iter()
        .any(|model| model.spec.session == session)
}

pub(super) fn config(world: &World, session: Session) -> Config {
    let fs = &world.inputs.fs;
    wm::World::read(fs, world.inputs.home.as_deref()).config(fs, session)
}

pub(super) fn effective(world: &World) -> Xwayland {
    Xwayland::read(&config(world, Session::Sway))
}

fn evidence(origin: &Origin) -> Evidence {
    at(&origin.path, Some(origin.line))
}

fn place(origin: &Origin) -> String {
    format!("{}:{}", origin.path, origin.line)
}

/// XWL-001.
pub(super) fn settings(world: &World) -> Result<Vec<Finding>, CheckError> {
    if !installed(world, Session::Sway) || world.inputs.fs.kind(GSD_PARTIAL)? != FileKind::File {
        return Ok(Vec::new());
    }
    let xwayland = effective(world);
    let (severity, message) = match (xwayland.mode, xwayland.serves_settings()) {
        (Mode::Disabled, _) if xwayland.argument.as_deref() != Some("disable") => (
            Severity::Warning,
            format!(
                "The xwayland argument {:?} disables XWayland, so X11 applications cannot start",
                xwayland.argument.as_deref().unwrap_or_default()
            ),
        ),
        (Mode::Lazy, true) => (
            Severity::Warning,
            "gsd-xsettings starts with on-demand XWayland. When XWayland restarts, the daemon loses the XSETTINGS selection and X11 applications lose their GNOME settings".to_owned(),
        ),
        (Mode::Immediate, false) => (
            Severity::Warning,
            "XWayland starts with sway, but the startup guard leaves gsd-xsettings inactive. X11 applications get no GNOME XSETTINGS".to_owned(),
        ),
        (Mode::Immediate, true) => return Ok(Vec::new()),
        (mode, _) => {
            let disabled = if mode == Mode::Disabled {
                " With XWayland disabled, X11 applications cannot start."
            } else {
                ""
            };
            (
                Severity::Info,
                format!("X11 applications lose the GNOME theme, fonts, text scaling and cursor settings.{disabled}"),
            )
        }
    };
    let guard_origin = xwayland.guard.as_ref().map(|guard| &guard.origin);
    let advice = xwayland.origin.as_ref().or(guard_origin).map_or_else(
        || "Set xwayland force and restore the XSETTINGS startup command in your sway configuration if you want GNOME settings for X11 applications.".to_owned(),
        |origin| format!(
            "Review {} and the XSETTINGS startup command. Set wm.xwayland.mode or the deciding xwayland statement to force if you want GNOME settings for X11 applications.",
            place(origin)
        ),
    );
    Ok(vec![finding(
        XwaylandSettings::ID,
        severity,
        SWAY,
        message,
        xwayland
            .origin
            .iter()
            .chain(guard_origin)
            .map(evidence)
            .collect(),
        XwaylandSettings::FIX_CLASS,
        advice,
    )])
}

fn may_exist(world: &World, word: String, path: Option<&[String]>) -> Result<bool, CheckError> {
    Ok(launch_may_exist(
        &world.inputs.fs,
        word,
        world.inputs.home.as_deref(),
        path,
    )?)
}

fn started_exec(item: &Item) -> Option<(&str, String)> {
    let entry = item.winner.as_ref().filter(|_| item.started())?;
    Some((&entry.path, entry.keys.string("Exec")?))
}

/// An X11 program the sway session starts at login.
pub(crate) struct X11Start {
    /// The file of the startup line or autostart entry.
    pub path: String,
    /// The startup line's line; `None` for an autostart entry.
    pub line: Option<u32>,
    /// The program's name.
    pub program: String,
}

/// The X11 programs sway starts: its startup lines and the autostart
/// entries that start in it, each judged as XWL-002 judges them (the
/// program needs X11 and may exist), whatever XWayland's mode.
pub(crate) fn x11_starts(world: &World) -> Result<Vec<X11Start>, CheckError> {
    let Some(model) = world
        .models
        .iter()
        .find(|model| model.spec.session == Session::Sway)
    else {
        return Ok(Vec::new());
    };
    let config = config(world, Session::Sway);
    let mut out = Vec::new();
    let mut judge = |command: &str,
                     path: &str,
                     line: Option<u32>,
                     search: Option<&[String]>|
     -> Result<(), CheckError> {
        let Some(word) = wm::xwayland::command_needing_x11(command) else {
            return Ok(());
        };
        let program = wm::base_name(&word).to_owned();
        if may_exist(world, word, search)? {
            out.push(X11Start {
                path: path.to_owned(),
                line,
                program,
            });
        }
        Ok(())
    };
    let wm_path = model.wm_path();
    for startup in &config.startup {
        let file = &config.files[startup.file];
        if file.folder.is_some() && polkit_partial(&file.entry) {
            continue;
        }
        let origin = config.origin(startup.file, startup.line);
        judge(
            &startup.command,
            &origin.path,
            Some(origin.line),
            wm_path.as_deref(),
        )?;
    }
    let session_path = model.session_path();
    for item in doctor_core::session::autostart::evaluate(&world.inputs, model)? {
        if let Some((path, command)) = started_exec(&item) {
            judge(&command, path, None, session_path.as_deref())?;
        }
    }
    Ok(out)
}

/// XWL-002.
pub(super) fn commands(world: &World) -> Result<Vec<Finding>, CheckError> {
    Ok(command_findings(world)?
        .into_iter()
        .map(|(_, finding)| finding)
        .collect())
}

pub(super) fn reports_gesture_program(world: &World, command: &str) -> Result<bool, CheckError> {
    let Some(program) = wm::xwayland::command_needing_x11(command) else {
        return Ok(false);
    };
    Ok(command_findings(world)?
        .iter()
        .any(|(name, _)| *name == wm::base_name(&program)))
}

fn command_findings(world: &World) -> Result<Vec<(String, Finding)>, CheckError> {
    let Some(model) = world
        .models
        .iter()
        .find(|model| model.spec.session == Session::Sway)
    else {
        return Ok(Vec::new());
    };
    let config = config(world, Session::Sway);
    commands_in(world, model, &config, None)
}

pub(super) fn commands_in(
    world: &World,
    model: &doctor_core::session::SessionModel,
    config: &Config,
    items: Option<&[Item]>,
) -> Result<Vec<(String, Finding)>, CheckError> {
    if Xwayland::read(config).mode != Mode::Disabled {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let judge = |command: &str,
                 path: &str,
                 line: Option<u32>,
                 search: Option<&[String]>|
     -> Result<(), CheckError> {
        let Some(word) = wm::xwayland::command_needing_x11(command) else {
            return Ok(());
        };
        let program = wm::base_name(&word).to_owned();
        if may_exist(world, word, search)? {
            let place = line.map_or_else(|| path.to_owned(), |line| format!("{path}:{line}"));
            let result = finding(
                XwaylandCommands::ID,
                Severity::Error,
                SWAY,
                format!("{place} runs {program}, which needs X11, but XWayland is disabled"),
                vec![at(path, line)],
                XwaylandCommands::FIX_CLASS,
                format!("Review {place} and choose a Wayland command, or enable XWayland."),
            );
            out.push((program, result));
        }
        Ok(())
    };
    visit_startup(world, model, config, items, judge)?;
    Ok(out)
}

/// Visits the commands sway starts and the paths each launch uses: startup
/// lines, exec bindings and the autostart entries that start (`items`, or
/// the session's own when absent).
pub(super) fn visit_startup(
    world: &World,
    model: &doctor_core::session::SessionModel,
    config: &Config,
    items: Option<&[Item]>,
    mut visit: impl FnMut(&str, &str, Option<u32>, Option<&[String]>) -> Result<(), CheckError>,
) -> Result<(), CheckError> {
    let wm_path = model.wm_path();
    for startup in &config.startup {
        let file = &config.files[startup.file];
        if file.folder.is_some() && polkit_partial(&file.entry) {
            continue;
        }
        let origin = config.origin(startup.file, startup.line);
        visit(
            &startup.command,
            &origin.path,
            Some(origin.line),
            wm_path.as_deref(),
        )?;
    }
    for binding in &config.bindings {
        let file = &config.files[binding.file];
        let (keyword, command) = first_word(&binding.command);
        if (file.folder.is_none() || !polkit_partial(&file.entry))
            && keyword.eq_ignore_ascii_case("exec")
        {
            visit(
                command,
                &binding.origin.path,
                Some(binding.origin.line),
                wm_path.as_deref(),
            )?;
        }
    }
    let session_path = model.session_path();
    let evaluated;
    let items = match items {
        Some(items) => items,
        None => {
            evaluated = doctor_core::session::autostart::evaluate(&world.inputs, model)?;
            &evaluated
        }
    };
    for item in items {
        if let Some((path, command)) = started_exec(item) {
            visit(&command, path, None, session_path.as_deref())?;
        }
    }
    Ok(())
}

fn manager(
    world: &World,
    command: &str,
    path: Option<&[String]>,
) -> Result<Option<String>, CheckError> {
    let Some(word) = wm::program_words(command).into_iter().next() else {
        return Ok(None);
    };
    let name = wm::base_name(&word).to_owned();
    Ok((MANAGERS.contains(&name.as_str()) && may_exist(world, word, path)?).then_some(name))
}

/// XWL-003.
pub(super) fn managers(world: &World) -> Result<Vec<Finding>, CheckError> {
    Ok(manager_fixes(world)?
        .into_iter()
        .map(|p| p.finding)
        .collect())
}

/// XWL-003 with reversible autostart overrides.
pub(super) fn manager_fixes(world: &World) -> Result<Vec<Proposal>, CheckError> {
    let mut settings = BTreeMap::new();
    if installed(world, Session::I3)
        && doctor_core::gsettings::sessions(&world.inputs.fs)?
            .iter()
            .any(|s| s.session == Session::I3 && s.requires("org.gnome.SettingsDaemon.XSettings"))
    {
        settings.insert(Session::I3, config(world, Session::I3));
    }
    if installed(world, Session::Sway) {
        let sway = config(world, Session::Sway);
        if Xwayland::read(&sway).serves_settings() {
            settings.insert(Session::Sway, sway);
        }
    }
    let mut execs = Grouped::new();
    let mut entries = Grouped::new();
    for model in &world.models {
        let session = model.spec.session;
        let Some(config) = settings.get(&session) else {
            continue;
        };
        let wm_path = model.wm_path();
        let mut add_exec = |origin: Origin, command: &str| -> Result<(), CheckError> {
            if let Some(program) = manager(world, command, wm_path.as_deref())? {
                execs.add((origin.path.clone(), origin.line, program), session, origin);
            }
            Ok(())
        };
        if session == Session::Sway {
            for startup in &config.startup {
                add_exec(config.origin(startup.file, startup.line), &startup.command)?;
            }
        } else {
            for exec in &config.execs {
                add_exec(exec.origin.clone(), &exec.command)?;
            }
        }
        let session_path = model.session_path();
        for item in doctor_core::session::autostart::evaluate(&world.inputs, model)? {
            if let Some((path, command)) = started_exec(&item) {
                if let Some(program) = manager(world, &command, session_path.as_deref())? {
                    entries.add((path.to_owned(), program), session, item);
                }
            }
        }
    }
    let mut out = Vec::new();
    for ((_, _, program), sessions, origin) in execs.into_iter() {
        let place = place(&origin);
        out.push(Proposal {
            finding: finding(
                SecondXsettings::ID,
                Severity::Warning,
                &sessions,
                competing(&place, &program, &sessions),
                vec![evidence(&origin)],
                FixClass::ReportOnly,
                format!("Remove the competing startup command at {place} to keep GNOME settings."),
            ),
            repair: Repair::None,
        });
    }
    for ((path, program), sessions, item) in entries.into_iter() {
        let (repair, class, advice) = match hide(world, &item)? {
            Some((edit, target)) => (
                Repair::Edits(vec![edit]),
                SecondXsettings::FIX_CLASS,
                format!("Create {target} with Hidden=true to hide this entry for you."),
            ),
            None => (
                Repair::None,
                FixClass::Guided,
                format!("Set Hidden=true in your ~/.config/autostart/{}.", item.id),
            ),
        };
        out.push(Proposal {
            finding: finding(
                SecondXsettings::ID,
                Severity::Warning,
                &sessions,
                competing(&path, &program, &sessions),
                vec![Evidence::file(&path)],
                class,
                advice,
            ),
            repair,
        });
    }
    Ok(out)
}

fn competing(path: &str, program: &str, sessions: &[Session]) -> String {
    format!(
        "{path} starts {program} in {}, where it competes with gsd-xsettings for the XSETTINGS selection. X11 applications see the settings of whichever manager starts last",
        the_sessions(sessions)
    )
}

/// The application class a resource name sets, `*` for a name that
/// matches every application; `None` for Regolith's own keys and for a
/// line starting with `#`, which the preprocessor passes through: a
/// commented-out line such as `## gnome.wallpaper: …`.
fn application_class(name: &str) -> Option<&str> {
    if name.starts_with('#') {
        return None;
    }
    if name.starts_with(['*', '?']) {
        return Some("*");
    }
    let class = name.split(['.', '*']).next()?;
    match class {
        "" | "wm" | "regolith" | "gtk" | "gnome" | "ilia" | "sway" | "rofi" | "gtklock"
        | "i3-wm" | "i3xrocks" | "Xft" | "Xcursor" => None,
        _ => Some(class),
    }
}

/// The preprocessor options for application resources read through xrdb.
pub(crate) fn resource_options(layers: &doctor_core::session::settings::Layers) -> Options {
    Options {
        layout: Layout::Logical,
        include_dirs: layers
            .priority()
            .map(|(dir, _)| format!("{dir}/Xresources.d"))
            .collect(),
        defines: vec![("COLOR".into(), "1".into())],
        stdin: false,
    }
}

/// Whether sway loads resources into Xwayland's resource database.
pub(crate) fn resource_loader(
    world: &World,
    home: Option<&HomeFiles>,
    layers: &doctor_core::session::settings::Layers,
) -> Result<bool, CheckError> {
    let fs = &world.inputs.fs;
    if fs.kind(LOADER)? != FileKind::File {
        return Ok(false);
    }
    let resolved = session::resolve_in(fs, home, Session::Sway, layers);
    let key = MODE_RESOURCE.as_bytes();
    let mode = resolved
        .lookup(key)
        .filter(|_| !resolved.uses_default(key))
        .map_or(DEFAULT_RESOURCE_MODE.as_bytes(), |entry| {
            entry.definition.value.as_slice()
        });
    let path = world
        .models
        .iter()
        .find(|model| model.spec.session == Session::Sway)
        .and_then(|model| model.session_path());
    Ok(mode == b"force"
        && may_exist(world, "xrdb".into(), path.as_deref())?
        && may_exist(world, "xrescat".into(), path.as_deref())?)
}

/// XWL-004.
pub(super) fn resources(world: &World) -> Result<Vec<Finding>, CheckError> {
    if !installed(world, Session::Sway) {
        return Ok(Vec::new());
    }
    let Some(home) = world.inputs.home.as_deref().map(HomeFiles::new) else {
        return Ok(Vec::new());
    };
    let fs = &world.inputs.fs;
    let path = home.xresources();
    if fs.kind(&path)? != FileKind::File {
        return Ok(Vec::new());
    }
    let layers = doctor_core::session::settings::Layers::for_home(fs, Some(&home), Session::Sway);
    let options = resource_options(&layers);
    let Some(output) = cpp::preprocess(fs, &path, &options) else {
        return Ok(Vec::new());
    };
    let parsed = db::parse(&output, Grammar::Xrdb);
    let mut seen = BTreeSet::new();
    let mut classes = Vec::new();
    let mut first = None;
    for def in &parsed.definitions {
        let name = String::from_utf8_lossy(&def.name);
        if let Some(class) =
            application_class(&name).filter(|class| seen.insert((*class).to_owned()))
        {
            first.get_or_insert(def);
            classes.push(class.to_owned());
        }
    }
    let Some(first) = first else {
        return Ok(Vec::new());
    };
    if resource_loader(world, Some(&home), &layers)? {
        return Ok(Vec::new());
    }
    let mut evidence = vec![at(&first.path, Some(first.line))];
    if first.path != path {
        evidence.push(Evidence::file(&path));
    }
    Ok(vec![finding(
        XwaylandResources::ID,
        Severity::Info,
        SWAY,
        format!(
            "X11 applications in sway do not receive the settings in ~/.Xresources for {}",
            classes.join(", ")
        ),
        evidence,
        XwaylandResources::FIX_CLASS,
        format!("Review {path} for settings you want to carry over to X11 applications in sway."),
    )])
}

#[cfg(test)]
mod tests {
    use doctor_core::Check;

    use super::{
        GSD_PARTIAL, XwaylandCommands, XwaylandResources, XwaylandSettings, application_class,
    };
    use crate::session::fixture;

    #[test]
    fn disabled_xwayland_reports_x11_bars_from_each_startup_source() {
        use std::os::unix::fs::PermissionsExt;

        let tree = fixture::regolith("");
        let config = "/etc/regolith/sway/config";
        let desktop = "/home/user/.config/autostart/panel.desktop";
        for bar in ["polybar", "lemonbar"] {
            let program = format!("/usr/bin/{bar}");
            tree.file(&program, "");
            std::fs::set_permissions(
                tree.path(program.as_str()),
                std::fs::Permissions::from_mode(0o755),
            )
            .unwrap();
        }
        tree.file(
            config,
            "xwayland disable\nexec polybar main\nbindsym Mod4+b exec lemonbar\n",
        )
        .file(
            desktop,
            fixture::app("").replace("Exec=app", "Exec=polybar aux"),
        );
        let found = fixture::run(&XwaylandCommands, &tree);
        assert_eq!(found.len(), 3, "{found:?}");
        for (finding, path, line, bar) in [
            (&found[0], config, Some(2), "polybar"),
            (&found[1], config, Some(3), "lemonbar"),
            (&found[2], desktop, None, "polybar"),
        ] {
            assert_eq!(finding.evidence[0].path.as_deref(), Some(path));
            assert_eq!(finding.evidence[0].line, line);
            assert!(
                finding
                    .message
                    .contains(&format!("runs {bar}, which needs X11"))
            );
        }
    }

    #[test]
    fn disabled_xwayland_ignores_a_missing_polybar_program() {
        let tree = fixture::regolith("");
        tree.file(
            "/etc/regolith/sway/config",
            "xwayland disable\nexec polybar main\n",
        );
        assert!(fixture::run(&XwaylandCommands, &tree).is_empty());
    }

    #[test]
    fn sway_only_checks_are_silent_on_an_i3_installation() {
        let tree = fixture::regolith("");
        tree.file(
            "/var/lib/dpkg/status",
            fixture::package("regolith-session-flashback", "1.0-1"),
        )
        .file(GSD_PARTIAL, "xwayland Force\n")
        .file("/home/user/.Xresources", "XTerm*background: black\n");
        std::fs::remove_file(tree.path("/usr/share/wayland-sessions/regolith-wayland.desktop"))
            .unwrap();
        assert!(fixture::run(&XwaylandSettings, &tree).is_empty());
        assert!(fixture::run(&XwaylandCommands, &tree).is_empty());
        assert!(fixture::run(&XwaylandResources, &tree).is_empty());
    }

    #[test]
    fn application_resources_require_a_home() {
        let tree = fixture::regolith("");
        tree.file("/home/user/.Xresources", "XTerm*background: black\n");
        let mut cx = fixture::context(&tree);
        assert_eq!(XwaylandResources.run(&cx).unwrap().len(), 1);
        cx.home = None;
        assert!(XwaylandResources.run(&cx).unwrap().is_empty());
    }

    #[test]
    fn unreadable_application_resources_produce_no_finding() {
        use std::os::unix::fs::PermissionsExt;

        let tree = fixture::regolith("");
        let resources = "/home/user/.Xresources";
        tree.file(resources, "XTerm*background: black\n");
        let path = tree.path(resources);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Root can read the file regardless of its mode.
        assert_eq!(
            fixture::run(&XwaylandResources, &tree).len(),
            usize::from(std::fs::read(&path).is_ok())
        );
    }

    #[test]
    fn only_application_classes_count() {
        for class in [
            "wm", "regolith", "gtk", "gnome", "ilia", "sway", "rofi", "gtklock", "i3-wm",
            "i3xrocks", "Xft", "Xcursor",
        ] {
            assert_eq!(application_class(&format!("{class}.name")), None);
            assert_eq!(application_class(&format!("{class}*name")), None);
        }
        for (name, class) in [
            ("XTerm*background", "XTerm"),
            ("URxvt.font", "URxvt"),
            ("Emacs", "Emacs"),
            ("*cursor", "*"),
            ("?font", "*"),
            ("xft.font", "xft"),
        ] {
            assert_eq!(application_class(name), Some(class));
        }
        assert_eq!(application_class(""), None);
        assert_eq!(application_class("## gnome.wallpaper"), None);
        assert_eq!(application_class("#XTerm*background"), None);
    }

    #[test]
    fn commented_out_lines_name_no_application() {
        // A real-world configuration: `## gnome.wallpaper: …` in
        // ~/.Xresources, a line commented out with `#`, was read as the
        // application class `## gnome`. The application next to it is
        // still reported.
        let tree = fixture::regolith("");
        tree.file(
            "/home/user/.Xresources",
            "## wallpaper\n## gnome.wallpaper: /home/user/pictures/wall.png\nXTerm*background: black\n",
        );
        let found = fixture::run(&XwaylandResources, &tree);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].message.ends_with("~/.Xresources for XTerm"),
            "{}",
            found[0].message
        );
        assert_eq!(found[0].evidence[0].line, Some(3));
        tree.file(
            "/home/user/.Xresources",
            "## gnome.wallpaper: /home/user/pictures/wall.png\nregolith.look.path: /usr/share/regolith-look/default\n",
        );
        assert!(fixture::run(&XwaylandResources, &tree).is_empty());
    }
}
