use doctor_core::gsettings::{Origin, Settings};
use doctor_core::gvariant::Value;
use doctor_core::session::{SessionModel, portal::older_than, programs};
use doctor_core::wm::{self, Binding, Config, Role, Wm};
use doctor_core::{CheckError, Finding, FixClass, Session, Severity};

use super::{CaptureHelpers, CaptureProtocol, CaptureService, World, at, finding};
use crate::settings::FLASHBACK;

pub(super) fn protocol(world: &World) -> Result<Vec<Finding>, CheckError> {
    let fs = &world.inputs.fs;
    let wm = wm::World::read(fs, world.inputs.home.as_deref());
    let mut findings = Vec::new();
    for model in &world.models {
        let session = model.spec.session;
        let config = wm.config(fs, session);
        if quiet(&config) {
            continue;
        }
        let bindings =
            effective(&config).filter_map(|b| Some((b.file, &b.origin, exec_command(&b.command)?)));
        let execs = config
            .execs
            .iter()
            .map(|e| (e.file, &e.origin, e.command.as_str()));
        for (file, origin, command) in bindings.chain(execs) {
            let file = &config.files[file];
            let user = file.kind == Role::User
                || (file.kind == Role::Root && config.root.as_ref().is_some_and(|r| r.user));
            if !user || command.contains('\\') {
                continue;
            }
            let program = wm::program(command);
            let mismatch = match session {
                Session::Sway => matches!(program.as_str(), "maim" | "scrot" | "import"),
                Session::I3 => matches!(
                    program.as_str(),
                    "grim" | "grimshot" | "slurp" | "wayshot" | "wl-copy"
                ),
                Session::Gnome => false,
            };
            if mismatch {
                findings.push(finding(
                    CaptureProtocol::ID,
                    Severity::Warning,
                    &[session],
                    format!(
                        "{program} cannot capture native {session} windows and the full output"
                    ),
                    vec![at(&origin.path, Some(origin.line))],
                    FixClass::ReportOnly,
                    "Choose a capture tool for the session's display protocol.",
                ));
            }
        }
    }
    Ok(findings)
}

// The preflight works on the bytes of the files selected by the WM model.
// In particular, its lossy line text must not conceal an invalid input.
fn ambiguous_file(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return true;
    };
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\n'))
    {
        return true;
    }
    let mut lines = text.split_terminator('\n').peekable();
    let mut joined = 0;
    while let Some(line) = lines.next() {
        if let Some(prefix) = line.strip_suffix('\\') {
            if lines.peek().is_none()
                || prefix.ends_with('\\')
                || prefix.trim_matches([' ', '\t']).is_empty()
                || line.trim_start_matches([' ', '\t']).starts_with('#')
            {
                return true;
            }
            joined += prefix.len();
            if joined >= 4000 {
                return true;
            }
        } else {
            if joined + line.len() >= 4000 {
                return true;
            }
            joined = 0;
        }
    }
    false
}

fn outside_command(line: &str) -> bool {
    let line = line.trim();
    if line.starts_with('#') || !line.contains('\\') {
        return false;
    }
    let args = wm::lines::split_args(line);
    let Some((keyword, rest)) = args.split_first() else {
        return false;
    };
    let keyword = keyword.to_ascii_lowercase();
    if matches!(keyword.as_str(), "exec" | "exec_always") {
        return rest
            .iter()
            .take_while(|w| w.starts_with("--"))
            .any(|w| w.contains('\\'));
    }
    if matches!(
        keyword.as_str(),
        "bindsym" | "bindcode" | "bindswitch" | "bindgesture" | "bind"
    ) {
        let mut head = rest.iter().peekable();
        while head.peek().is_some_and(|w| w.starts_with("--")) {
            if head.next().is_some_and(|w| w.contains('\\')) {
                return true;
            }
        }
        return head.next().is_some_and(|w| w.contains('\\'));
    }
    true
}

fn quiet(config: &Config) -> bool {
    config.files.iter().any(|file| {
        ambiguous_file(&file.bytes) || file.lines.iter().any(|line| outside_command(&line.text))
    }) || config
        .statements
        .iter()
        .any(|statement| outside_command(&statement.text))
}

fn effective(config: &Config) -> impl Iterator<Item = &Binding> {
    config
        .bindings
        .iter()
        .filter(|binding| match Wm::of(config.session) {
            Wm::I3 => binding.same_as.is_none(),
            Wm::Sway => !config
                .bindings
                .iter()
                .any(|later| later.same_as.as_ref() == Some(&binding.origin)),
        })
}

fn exec_command(command: &str) -> Option<&str> {
    let (verb, args) = command.trim().split_once(char::is_whitespace)?;
    matches!(verb.to_ascii_lowercase().as_str(), "exec" | "exec_always").then(|| args.trim_start())
}

#[derive(Debug, PartialEq, Eq)]
enum Request {
    Unsupported,
    Capture {
        helpers: Vec<&'static str>,
        implicit_save: bool,
    },
}

fn invocation(
    session: Session,
    args: &[String],
    version: impl Fn(&str) -> bool,
) -> Option<Request> {
    let mut remaining = Vec::new();
    let mut notify = false;
    let mut freeze = false;
    let old_i3 = session == Session::I3;
    let single_notify = old_i3 || version("1.8");
    let short = !single_notify;
    let interspersed = !old_i3 && !version("1.10");
    let mut rest = args.iter().map(String::as_str).peekable();
    while let Some(word) = rest.next() {
        if !old_i3
            && matches!(word, "-w" | "--wait")
            && !rest
                .peek()
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        {
            return None;
        }
        if interspersed || (remaining.is_empty() && !(single_notify && notify)) {
            match word {
                "--notify" => {
                    notify = true;
                    continue;
                }
                "-n" if short => {
                    notify = true;
                    continue;
                }
                "-c" | "--cursor" if short => continue,
                "-w" | "--wait" if short => {
                    rest.next();
                    continue;
                }
                "-f" | "--freeze" if !old_i3 && !version("1.12") => {
                    freeze = true;
                    continue;
                }
                _ => {}
            }
        }
        remaining.push(word);
    }
    let action = *remaining.first()?;
    let subject = remaining.get(1).copied().unwrap_or("screen");
    let mut helpers = if old_i3 {
        match (action, remaining.get(1)) {
            ("copy", Some(&"active")) | ("save", Some(&"screen")) => vec!["gdbus"],
            ("savecopy", Some(&"anything")) => vec!["gdbus", "slop", "xclip"],
            _ => return None,
        }
    } else {
        if !matches!(action, "save" | "copy" | "savecopy")
            || !matches!(
                subject,
                "active" | "screen" | "output" | "area" | "window" | "anything"
            )
        {
            return None;
        }
        if version("1.8") && (action == "savecopy" || subject == "anything") {
            return Some(Request::Unsupported);
        }
        let mut helpers = vec!["grim"];
        if matches!(subject, "area" | "window" | "anything") {
            helpers.push("slurp");
        }
        if matches!(subject, "active" | "output" | "window" | "anything") {
            helpers.extend(["swaymsg", "jq"]);
        }
        if matches!(action, "copy" | "savecopy") {
            helpers.push("wl-copy");
        }
        helpers
    };
    if notify {
        helpers.push("notify-send");
    }
    if freeze {
        helpers.push("wayfreeze");
    }
    Some(Request::Capture {
        helpers,
        implicit_save: matches!(action, "save" | "savecopy") && remaining.len() < 3,
    })
}

fn eligible<'a>(
    world: &World,
    model: &SessionModel,
    config: &'a Config,
) -> Result<Vec<(&'a Binding, Request)>, CheckError> {
    let session = model.spec.session;
    let version = world.inputs.installed.get("grimshot");
    if quiet(config) || session == Session::Sway && version.is_none() {
        return Ok(Vec::new());
    }
    let path = model.wm_path();
    let older =
        |v: &str| version.is_some_and(|version| older_than(world.inputs.system, version, v));
    let mut judged = Vec::new();
    for binding in effective(config) {
        let Some(command) = exec_command(&binding.command) else {
            continue;
        };
        let command = command
            .strip_prefix("--no-startup-id")
            .and_then(|s| s.starts_with(char::is_whitespace).then(|| s.trim_start()))
            .unwrap_or(command);
        if command.contains([
            '\'', '"', '*', '?', '[', '\\', '$', '\x60', ';', '&', '|', '<', '>', '(', ')', '~',
            '#',
        ]) {
            continue;
        }
        let words = wm::program_words(command);
        let Some((program, args)) = words.split_first() else {
            continue;
        };
        let wanted = if session == Session::I3 {
            "regolith-i3-screenshot"
        } else {
            "grimshot"
        };
        if wm::base_name(program) != wanted || program.contains('/') && !program.starts_with('/') {
            continue;
        }
        if !resolves(world, program, path.as_deref())? {
            continue;
        }
        if let Some(request) = invocation(session, args, older) {
            judged.push((binding, request));
        }
    }
    Ok(judged)
}

pub(super) fn resolves(
    world: &World,
    program: &str,
    path: Option<&[String]>,
) -> Result<bool, CheckError> {
    let fs = &world.inputs.fs;
    if program.starts_with('/') {
        let canonical = fs.canonical(program)?;
        return Ok(canonical
            .and_then(|path| fs.stat(path).ok().flatten())
            .is_some_and(|stat| stat.is_executable_file()));
    }
    Ok(matches!(
        programs::resolve(fs, program, path)?,
        programs::Resolution::Found(_)
    ))
}

pub(super) fn has_implicit_save(world: &World, model: &SessionModel) -> Result<bool, CheckError> {
    let fs = &world.inputs.fs;
    let config = wm::World::read(fs, world.inputs.home.as_deref()).config(fs, Session::Sway);
    Ok(eligible(world, model, &config)?
        .into_iter()
        .any(|(_, request)| {
            matches!(
                request,
                Request::Capture {
                    implicit_save: true,
                    ..
                }
            )
        }))
}

pub(super) fn helpers(world: &World) -> Result<Vec<Finding>, CheckError> {
    let fs = &world.inputs.fs;
    let wm = wm::World::read(fs, world.inputs.home.as_deref());
    let mut findings = Vec::new();
    for model in &world.models {
        let session = model.spec.session;
        let config = wm.config(fs, session);
        let path = model.wm_path();
        for (binding, request) in eligible(world, model, &config)? {
            let place = || vec![at(&binding.origin.path, Some(binding.origin.line))];
            match request {
                Request::Unsupported => findings.push(finding(
                    CaptureHelpers::ID,
                    Severity::Warning,
                    &[session],
                    format!(
                        "Installed grimshot {} does not understand this action or subject",
                        world.inputs.installed["grimshot"]
                    ),
                    place(),
                    FixClass::ReportOnly,
                    "Choose an action and subject supported by the installed grimshot.",
                )),
                Request::Capture { helpers, .. } => {
                    for helper in helpers {
                        if matches!(
                            programs::resolve(fs, helper, path.as_deref())?,
                            programs::Resolution::Missing
                        ) {
                            findings.push(finding(
                            CaptureHelpers::ID,
                            if helper == "notify-send" { Severity::Info } else { Severity::Warning },
                            &[session], format!("The screenshot binding needs {helper}"), place(),
                            FixClass::ReportOnly, format!("Install {helper} or make it available on the window manager's PATH."),
                        ));
                        }
                    }
                }
            }
        }
    }
    Ok(findings)
}

pub(super) fn service(world: &World) -> Result<Vec<Finding>, CheckError> {
    let Some(model) = world.models.iter().find(|m| m.spec.session == Session::I3) else {
        return Ok(Vec::new());
    };
    let settings = Settings::load(&world.inputs.fs, world.inputs.home.as_deref())?;
    let Some((schema, key)) = settings.key(FLASHBACK, "screenshot") else {
        return Ok(Vec::new());
    };
    let Some(path) = schema.path.as_deref() else {
        return Ok(Vec::new());
    };
    let value = settings.resolve(schema, path, key, &model.desktops);
    if value.value != Value::Bool(false) {
        return Ok(Vec::new());
    }
    let source = value.origin.path();
    let mut advice = if matches!(value.origin, Origin::User { .. }) {
        format!("Remove the override in {source} with gsettings reset {FLASHBACK} screenshot.")
    } else {
        format!("Enable the screenshot setting in {source}.")
    };
    let lock = settings.profile.lock_level(&format!("{path}screenshot"));
    if lock > 0 {
        if let Some(path) = settings.profile.databases[lock].path.as_deref() {
            if path != source {
                advice.push_str(&format!(" The setting is locked by {path}."));
            }
        }
    }
    Ok(vec![finding(
        CaptureService::ID,
        Severity::Error,
        &[Session::I3],
        "GNOME Flashback cannot serve screenshot requests while its screenshot module is off"
            .into(),
        vec![at(source, value.origin.line())],
        FixClass::ReportOnly,
        advice,
    )])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::fixture::{HOME, builtin, context, package, regolith, run};
    use doctor_core::testutil::{gvdb, variant};

    #[test]
    fn old_grimshot_consumes_only_one_leading_notify() {
        let parse = |words: &str| {
            let args = words
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            invocation(Session::Sway, &args, |_| true)
        };
        assert!(parse("--notify --notify save screen").is_none());
        assert!(matches!(
            parse("--notify savecopy anything"),
            Some(Request::Unsupported)
        ));
        let Some(Request::Capture {
            helpers,
            implicit_save,
        }) = parse("--notify save screen")
        else {
            panic!("a single leading --notify is supported");
        };
        assert_eq!(helpers, ["grim", "notify-send"]);
        assert!(implicit_save);
    }

    #[test]
    fn window_manager_readers_enforce_their_byte_boundaries() {
        assert!(!ambiguous_file(b"bindsym Print \\\nexec grim"));
        assert!(ambiguous_file(b"# invalid UTF-8: \xff\nexec grim\n"));
        assert!(ambiguous_file(b"# embedded NUL: \0\nexec grim\n"));
        assert!(ambiguous_file(b"exec grim \\\n"));
        let mut joined = b"set $tool grim".to_vec();
        joined.resize(2_000, b' ');
        joined.extend_from_slice(b"\\\n");
        joined.resize(joined.len() + 1_999, b' ');
        assert!(!ambiguous_file(&joined));
        joined.push(b' ');
        assert!(ambiguous_file(&joined));
        joined.truncate(4000);
        joined.fill(b'x');
        joined.extend_from_slice(b"\\\nexec grim\n");
        assert!(ambiguous_file(&joined));
    }

    #[test]
    fn backslashes_in_window_manager_syntax_are_distinct_from_command_arguments() {
        for line in [
            r"set $tool gr\im",
            r"exec --no-startup\-id grim",
            r"bindsym --re\lease Print exec grim",
            r"bindsym Pr\int exec grim",
        ] {
            assert!(outside_command(line), "{line}");
        }
        for line in [
            r"# bind Pr\int",
            r"exec grim file\ name",
            r"bindsym Print exec grim file\ name",
        ] {
            assert!(!outside_command(line), "{line}");
        }
    }

    #[test]
    fn protocol_checks_use_effective_bindings_and_user_startup_commands() {
        let tree = regolith("");
        tree.file(
            &format!("{HOME}/.config/regolith3/sway/config"),
            "bindsym Print exec maim\nbindsym Print exec grim\nbindsym F2 exec scrot\nexec import\n",
        )
        .file(
            &format!("{HOME}/.config/regolith3/i3/config"),
            "bindsym Print exec wl-copy\nbindsym Print exec grimshot\nexec scrot\n",
        );
        let findings = run(&CaptureProtocol, &tree);
        assert_eq!(findings.len(), 3, "{findings:?}");
        assert!(findings.iter().any(|f| f.message.contains("wl-copy")));
        assert!(findings.iter().any(|f| f.message.contains("scrot")));
        assert!(findings.iter().any(|f| f.message.contains("import")));
    }

    #[test]
    fn builtin_sessions_judge_user_commands_and_leave_shipped_partials_alone() {
        const I3: &str = "/home/user/.config/regolith3/i3/config";
        const SWAY: &str = "/home/user/.config/regolith3/sway/config";
        for version in ["3.0.0", "3.1.0"] {
            let tree = builtin(version);
            tree.file(
                I3,
                "exec grim\nexec grimshot\nexec slurp\nexec wayshot\nexec wl-copy\nexec grim file\\ name\n",
            )
            .file(
                SWAY,
                "include /usr/share/regolith/sway/config.d/90_capture\n\
                 exec maim\nexec scrot\nexec import\n",
            )
            .file(
                "/usr/share/regolith/sway/config.d/90_capture",
                "exec import\n",
            );
            let findings = run(&CaptureProtocol, &tree);
            assert_eq!(findings.len(), 8, "{findings:?}");
            for (session, path, start, tools) in [
                (
                    Session::I3,
                    I3,
                    1,
                    ["grim", "grimshot", "slurp", "wayshot", "wl-copy"].as_slice(),
                ),
                (
                    Session::Sway,
                    SWAY,
                    2,
                    ["maim", "scrot", "import"].as_slice(),
                ),
            ] {
                for (line, tool) in (start..).zip(tools) {
                    assert!(
                        findings.iter().any(|f| {
                            f.sessions == [session]
                                && f.evidence == [at(path, Some(line))]
                                && f.message.starts_with(&format!("{tool} cannot capture"))
                        }),
                        "{version} {tool}: {findings:?}"
                    );
                }
            }

            tree.file(SWAY, b"exec maim\n# invalid UTF-8: \xff\n");
            let findings = run(&CaptureProtocol, &tree);
            assert_eq!(findings.len(), 5, "{findings:?}");
            assert!(findings.iter().all(|f| f.sessions == [Session::I3]));
        }
    }

    #[test]
    fn sway_actions_and_subjects_select_their_helpers() {
        for action in ["save", "copy", "savecopy"] {
            for (subject, subject_helpers) in [
                ("active", ["swaymsg", "jq"].as_slice()),
                ("screen", [].as_slice()),
                ("output", ["swaymsg", "jq"].as_slice()),
                ("area", ["slurp"].as_slice()),
                ("window", ["slurp", "swaymsg", "jq"].as_slice()),
                ("anything", ["slurp", "swaymsg", "jq"].as_slice()),
            ] {
                let mut helpers = vec!["grim"];
                helpers.extend_from_slice(subject_helpers);
                if action != "save" {
                    helpers.push("wl-copy");
                }
                assert_eq!(
                    invocation(Session::Sway, &[action.into(), subject.into()], |_| false),
                    Some(Request::Capture {
                        helpers,
                        implicit_save: action != "copy",
                    }),
                    "{action} {subject}",
                );
            }
        }
    }

    #[test]
    fn sway_option_parsing_follows_grimshot_releases() {
        let parse = |version, words: &str| {
            let args: Vec<_> = words.split_whitespace().map(str::to_owned).collect();
            invocation(Session::Sway, &args, |bound| {
                older_than(doctor_core::installed::PackageSystem::Dpkg, version, bound)
            })
        };
        let screenshot = |helpers| {
            Some(Request::Capture {
                helpers,
                implicit_save: true,
            })
        };
        assert_eq!(parse("1.7", "copy anything"), Some(Request::Unsupported));
        assert_eq!(
            parse("1.8", "savecopy anything"),
            screenshot(vec!["grim", "slurp", "swaymsg", "jq", "wl-copy"])
        );
        assert_eq!(
            parse("1.8", "--wait 2 save screen"),
            screenshot(vec!["grim"])
        );
        assert_eq!(parse("1.9", "save --wait 2 screen"), None);
        assert_eq!(
            parse("1.10", "save --wait 2 screen"),
            screenshot(vec!["grim"])
        );
        assert_eq!(parse("1.10", "save --wait screen"), None);
        assert_eq!(parse("1.10", "--freeze save screen"), None);
        assert_eq!(
            parse("1.12", "--freeze save screen"),
            screenshot(vec!["grim", "wayfreeze"])
        );
    }

    #[test]
    fn helpers_judge_only_supported_bindings_with_executable_scripts() {
        let tree = regolith("");
        tree.file("/etc/environment", "PATH=/usr/bin\n")
            .file(
                "/home/user/.config/regolith3/i3/config",
                "bindsym F1 exec --no-startup-id regolith-i3-screenshot copy active\n\
                 bindsym F2 exec /opt/regolith-i3-screenshot save screen\n\
                 bindsym F3 exec regolith-i3-screenshot savecopy anything\n\
                 bindsym F4 exec regolith-i3-screenshot save area\n\
                 bindsym F5 exec regolith-i3-screenshot save screen /tmp/*.png\n",
            )
            .file(
                "/home/user/.config/regolith3/sway/config",
                "bindsym Print exec grimshot save screen\n",
            )
            .file("/opt/regolith-i3-screenshot", "#!/bin/sh\n");
        tree.script("/usr/bin/regolith-i3-screenshot", "exit 0");
        tree.script("/usr/bin/grimshot", "exit 0");
        let helpers = || {
            run(&CaptureHelpers, &tree)
                .into_iter()
                .map(|f| {
                    assert_eq!(f.sessions, [Session::I3]);
                    (f.evidence[0].line.unwrap(), f.message)
                })
                .collect::<Vec<_>>()
        };
        let expected = [
            (1, "The screenshot binding needs gdbus"),
            (3, "The screenshot binding needs gdbus"),
            (3, "The screenshot binding needs slop"),
            (3, "The screenshot binding needs xclip"),
        ];
        assert_eq!(
            helpers(),
            expected.map(|(line, message)| (line, message.to_owned()))
        );
        tree.script("/opt/regolith-i3-screenshot", "exit 0");
        let found = helpers();
        assert_eq!(found.len(), 5, "{found:?}");
        assert_eq!(found[1], (2, "The screenshot binding needs gdbus".into()));

        for helper in ["/usr/bin/gdbus", "/usr/bin/slop", "/usr/bin/xclip"] {
            tree.script(helper, "exit 0");
        }
        assert!(helpers().is_empty());
    }

    #[test]
    fn helper_warnings_use_resolved_bindings_and_installed_grimshot_version() {
        let tree = regolith(&package("grimshot", "1.7"));
        tree.script("/usr/bin/grimshot", "exit 0");
        tree.script("/usr/bin/regolith-i3-screenshot", "exit 0");
        tree.file("/etc/environment", "PATH=/usr/bin\n").file(
            &format!("{HOME}/.config/regolith3/sway/config"),
            "bindsym F1 exec /usr/bin/grimshot savecopy anything\n\
             bindsym F2 exec /opt/grimshot save area\n\
             bindsym F3 exec local/grimshot save area\n\
             bindsym F4 exec grimshot save area 'two words'\n\
             bindsym F5 nop\n",
        ).file(
            &format!("{HOME}/.config/regolith3/i3/config"),
            "bindsym Print exec --no-startup-id regolith-i3-screenshot --notify savecopy anything\n",
        );
        let findings = run(&CaptureHelpers, &tree);
        assert_eq!(findings.len(), 5, "{findings:?}");
        assert!(
            findings
                .iter()
                .any(|f| f.message.contains("does not understand"))
        );
        for helper in ["gdbus", "slop", "xclip"] {
            assert!(
                findings
                    .iter()
                    .any(|f| f.message.ends_with(helper) && f.severity == Severity::Warning)
            );
        }
        assert!(
            findings
                .iter()
                .any(|f| f.message.ends_with("notify-send") && f.severity == Severity::Info)
        );
    }

    #[test]
    fn newer_grimshot_options_and_explicit_destinations() {
        let parse = |words: &str| {
            let args = words
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            invocation(Session::Sway, &args, |_| false)
        };
        assert_eq!(parse("save area --wait later"), None);
        assert_eq!(parse("save monitor"), None);
        assert_eq!(
            parse("savecopy --wait 2 -n --cursor window --freeze /shots/output.png"),
            Some(Request::Capture {
                helpers: vec![
                    "grim",
                    "slurp",
                    "swaymsg",
                    "jq",
                    "wl-copy",
                    "notify-send",
                    "wayfreeze"
                ],
                implicit_save: false,
            }),
        );
    }

    #[test]
    fn screenshot_service_reports_the_effective_setting_and_its_source() {
        let tree = regolith("");
        let directory = "/usr/share/glib-2.0/schemas";
        let path = "/org/gnome/gnome-flashback/screenshot";
        tree.file(&format!("{directory}/gschemas.compiled"), "")
            .file(
                &format!("{directory}/{FLASHBACK}.gschema.xml"),
                format!(
                    r#"<schemalist><schema id="{FLASHBACK}" path="/org/gnome/gnome-flashback/">
              <key name="screenshot" type="b"><default>true</default></key>
              </schema></schemalist>"#
                ),
            );
        assert!(run(&CaptureService, &tree).is_empty());
        tree.file(
            &format!("{HOME}/.config/dconf/user"),
            gvdb(&[(path, variant(&Value::Bool(false)))], &[]),
        );
        let findings = run(&CaptureService, &tree);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].severity, Severity::Error);
        assert!(findings[0].fixes[0].summary.contains("gsettings reset"));

        tree.file(
            "/etc/dconf/profile/user",
            "user-db:user\nsystem-db:site\nsystem-db:vendor\n",
        )
        .file("/etc/dconf/db/site", gvdb(&[], &[path]))
        .file(
            "/etc/dconf/db/vendor",
            gvdb(&[(path, variant(&Value::Bool(false)))], &[]),
        );
        let findings = run(&CaptureService, &tree);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(
            findings[0].evidence[0].path.as_deref(),
            Some("/etc/dconf/db/vendor")
        );
        assert_eq!(
            findings[0].fixes[0].summary,
            "Enable the screenshot setting in /etc/dconf/db/vendor. The setting is locked by /etc/dconf/db/site."
        );

        tree.file(
            "/etc/dconf/db/site",
            gvdb(&[(path, variant(&Value::Bool(false)))], &[path]),
        );
        let findings = run(&CaptureService, &tree);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].evidence, [at("/etc/dconf/db/site", None)]);
        assert_eq!(
            findings[0].fixes[0].summary,
            "Enable the screenshot setting in /etc/dconf/db/site."
        );
    }

    #[test]
    fn screenshot_service_requires_an_i3_session_and_a_fixed_schema_path() {
        let tree = regolith("");
        tree.file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
            .file(
                &format!("/usr/share/glib-2.0/schemas/{FLASHBACK}.gschema.xml"),
                format!(
                    r#"<schemalist><schema id="{FLASHBACK}">
                    <key name="screenshot" type="b"><default>false</default></key>
                    </schema></schemalist>"#,
                ),
            );
        assert!(run(&CaptureService, &tree).is_empty());
        let mut world = World::read(&context(&tree)).unwrap();
        world
            .models
            .retain(|model| model.spec.session == Session::Sway);
        assert_eq!(world.models.len(), 1);
        assert!(service(&world).unwrap().is_empty());
    }
}
