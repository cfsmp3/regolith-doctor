//! Keyboard capture by remote desktop viewers and virtual machines under sway.

use doctor_core::installed::PackageSystem;
use doctor_core::registry::CheckRun;
use doctor_core::session::apps::{self, Verdict};
use doctor_core::wm::bind::BindKind;
use doctor_core::wm::commands::Criterion;
use doctor_core::wm::commands::sway::{command_parts, rule_criteria};
use doctor_core::wm::lines::{first_word, split_args, strip_quotes};
use doctor_core::wm::xwayland::{Mode, Xwayland};
use doctor_core::wm::{self, Config, Statement};
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Evidence, Finding, FixClass, Judged,
    Session, Severity, dpkg, rpmdb,
};

use super::{SWAY, World, at, xwayland};
use crate::wm::{Marker, SWAY_BINARY, SwayBuild, SwayCapability};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Protocol {
    X11,
    Wayland,
}

struct Program {
    name: &'static str,
    protocol: Protocol,
    window: &'static str,
    deb: &'static [&'static str],
    rpm: &'static [&'static str],
    binaries: &'static [&'static str],
}

impl Program {
    fn packages(&self, family: PackageSystem) -> &[&str] {
        match family {
            PackageSystem::Dpkg => self.deb,
            PackageSystem::Rpm => self.rpm,
        }
    }
}

const FREERDP_X11: usize = 1;
const FREERDP_WAYLAND: usize = 5;
const PROGRAMS: [Program; 6] = [
    Program {
        name: "TigerVNC viewer",
        protocol: Protocol::X11,
        window: "Vncviewer",
        deb: &["tigervnc-viewer"],
        rpm: &["tigervnc"],
        binaries: &["xtigervncviewer", "vncviewer"],
    },
    Program {
        name: "FreeRDP X11 client",
        protocol: Protocol::X11,
        window: "xfreerdp",
        deb: &["freerdp-x11", "freerdp3-x11"],
        rpm: &["freerdp"],
        binaries: &["xfreerdp", "xfreerdp3"],
    },
    Program {
        name: "rdesktop",
        protocol: Protocol::X11,
        window: "rdesktop",
        deb: &["rdesktop"],
        rpm: &["rdesktop"],
        binaries: &["rdesktop"],
    },
    Program {
        name: "VirtualBox VM window",
        protocol: Protocol::X11,
        window: "VirtualBox Machine",
        deb: &["virtualbox-qt"],
        rpm: &[],
        binaries: &["VirtualBoxVM", "VirtualBox"],
    },
    Program {
        name: "Remmina",
        protocol: Protocol::Wayland,
        window: "org.remmina.Remmina",
        deb: &["remmina"],
        rpm: &["remmina"],
        binaries: &["remmina", "remmina-file-wrapper"],
    },
    Program {
        name: "FreeRDP Wayland client",
        protocol: Protocol::Wayland,
        window: "wlfreerdp",
        deb: &["freerdp-wayland", "freerdp3-wayland"],
        rpm: &["freerdp"],
        binaries: &["wlfreerdp", "wlfreerdp3"],
    },
];

type Presence = [Vec<Evidence>; PROGRAMS.len()];

struct Shared {
    world: World,
    config: Config,
    xwayland: bool,
    marker: Marker,
    presence: Option<Presence>,
}

impl Shared {
    fn read(cx: &Context) -> Result<Option<Self>, CheckError> {
        let world = match World::read(cx) {
            Ok(world) => world,
            Err(_) if !xwayland::has_installed_session(cx, SWAY) => return Ok(None),
            Err(error) => return Err(error),
        };
        if !world
            .models
            .iter()
            .any(|model| model.spec.session == Session::Sway)
        {
            return Ok(None);
        }
        let config = xwayland::config(&world, Session::Sway);
        Ok(Some(Self {
            world,
            xwayland: Xwayland::read(&config).mode != Mode::Disabled,
            marker: SwayBuild::read(&cx.fs).marker(SwayCapability::XwaylandKeyboardGrab),
            config,
            presence: None,
        }))
    }

    fn presence(&mut self) -> Result<&Presence, CheckError> {
        if self.presence.is_none() {
            self.presence = Some(discover(&self.world, &self.config)?);
        }
        Ok(self
            .presence
            .as_ref()
            .expect("presence has been initialized"))
    }
}

fn discover(world: &World, config: &Config) -> Result<Presence, CheckError> {
    let inputs = &world.inputs;
    let model = world
        .models
        .iter()
        .find(|model| model.spec.session == Session::Sway)
        .expect("the sway session is installed");
    let family = PackageSystem::of(&inputs.fs)?;
    let database = match family {
        PackageSystem::Dpkg => Some(dpkg::STATUS),
        PackageSystem::Rpm => rpmdb::locate(&inputs.fs)?,
    };
    let mut present: Presence = std::array::from_fn(|_| Vec::new());
    if let Some(database) = database {
        for (program, sources) in PROGRAMS.iter().zip(&mut present) {
            for &package in program.packages(family) {
                if inputs.is_installed(package) {
                    sources.push(
                        Evidence::file(database).with_note(format!("Installed package {package}")),
                    );
                }
            }
        }
    }
    for app in apps::evaluate(inputs, model)? {
        if app.verdict == Verdict::Listed {
            if let Some(command) = app.entry.keys.string("Exec") {
                record_program(&mut present, &command, &app.entry.path, None, "Launcher");
            }
        }
    }
    xwayland::visit_startup(world, model, config, None, |command, path, line, _| {
        let source = if line.is_some() {
            "Configuration"
        } else {
            "Autostart"
        };
        record_program(&mut present, command, path, line, source);
        Ok(())
    })?;
    Ok(present)
}

fn record_program(
    present: &mut Presence,
    command: &str,
    path: &str,
    line: Option<u32>,
    source: &str,
) {
    let words = wm::program_words(command);
    let Some(word) = words.first() else {
        return;
    };
    let binary = wm::base_name(word);
    if let Some(index) = PROGRAMS
        .iter()
        .position(|program| program.binaries.contains(&binary))
    {
        let evidence = at(path, line).with_note(format!("{source} runs {binary}"));
        if !present[index].contains(&evidence) {
            present[index].push(evidence);
        }
    }
}

fn marker_evidence(marker: Marker) -> Evidence {
    let state = match marker {
        Marker::Present => "present",
        Marker::Missing(_) => "absent",
        Marker::NoBinary | Marker::Unknown => "unknown",
    };
    Evidence::file(SWAY_BINARY).with_note(format!("Xwayland keyboard grab marker: {state}"))
}

#[derive(Clone, Copy)]
enum KeyboardCapture {
    Grab = 5,
    Policy,
    Inhibited,
}

pub(super) fn checks() -> Vec<Box<dyn Check>> {
    [
        KeyboardCapture::Grab,
        KeyboardCapture::Policy,
        KeyboardCapture::Inhibited,
    ]
    .into_iter()
    .map(|check| Box::new(check) as Box<dyn Check>)
    .collect()
}

impl KeyboardCapture {
    fn id(self) -> CheckId {
        CheckId::new(Area::Xwl, self as u16)
    }

    fn evaluate(self, cx: &Context, run: &mut CheckRun) -> Result<Vec<Finding>, CheckError> {
        let Some(shared) = run.model(|| Shared::read(cx))? else {
            return Ok(Vec::new());
        };
        match self {
            Self::Grab => ignored_grabs(shared),
            Self::Policy => policy(shared),
            Self::Inhibited => Ok(inhibited_bindings(shared)),
        }
    }
}

impl Check for KeyboardCapture {
    fn info(&self) -> CheckInfo {
        CheckInfo {
            id: self.id(),
            title: match self {
                Self::Grab => "X11 viewers lose keyboard grabs under sway",
                Self::Policy => "Sway policy switches off keyboard capture",
                Self::Inhibited => "Sway keeps a shortcut during keyboard capture",
            },
            sessions: SWAY,
            fix_class: FixClass::ReportOnly,
        }
    }

    fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
        self.evaluate(cx, &mut CheckRun::default())
    }

    fn judge_in(&self, cx: &Context, run: &mut CheckRun) -> Result<Judged, CheckError> {
        Ok(Judged {
            findings: self.evaluate(cx, run)?,
            ..Judged::default()
        })
    }
}

fn note(text: &str) -> Evidence {
    Evidence::default().with_note(text)
}

fn ignored_grabs(shared: &mut Shared) -> Result<Vec<Finding>, CheckError> {
    if !shared.xwayland || !matches!(shared.marker, Marker::Missing(_)) {
        return Ok(Vec::new());
    }
    let marker = marker_evidence(shared.marker);
    let present = shared.presence()?;
    let mut out = Vec::new();
    let report = |index: usize, kind, severity, message| {
        let mut finding = Finding::new(KeyboardCapture::Grab.id(), severity, message)
            .with_sessions(SWAY)
            .with_evidence(note(kind))
            .with_evidence(note(PROGRAMS[index].name));
        finding.evidence.extend(present[index].iter().cloned());
        finding.evidence.push(marker.clone());
        finding
    };
    for (index, program) in PROGRAMS.iter().enumerate() {
        if program.protocol == Protocol::X11 && !present[index].is_empty() {
            out.push(report(index, "grab-ignored", Severity::Warning, format!(
                "Sway keeps its shortcuts while {} requests a keyboard grab. The grab only receives keys routed through a focused X11 window",
                program.name,
            )));
            if index == FREERDP_X11 && !present[FREERDP_WAYLAND].is_empty() {
                out.push(report(FREERDP_WAYLAND, "wayland-mode", Severity::Info,
                    "Use the FreeRDP Wayland client to capture the keyboard even on this sway build".to_owned()));
            }
        }
    }
    Ok(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Policy {
    Enable,
    Disable,
}

fn inhibitor(args: &[String]) -> Option<Policy> {
    let [keyword, value] = args else {
        return None;
    };
    if !keyword.eq_ignore_ascii_case("shortcuts_inhibitor") {
        return None;
    }
    match strip_quotes(value) {
        "enable" => Some(Policy::Enable),
        "disable" => Some(Policy::Disable),
        _ => None,
    }
}

/// The subset of sway's case-sensitive criteria decidable from a listed window name.
fn pattern_matches(pattern: &str, window: &str) -> bool {
    let from_start = pattern.starts_with('^');
    let to_end = pattern.ends_with('$');
    let pattern = pattern.strip_prefix('^').unwrap_or(pattern);
    let pattern = pattern.strip_suffix('$').unwrap_or(pattern);
    let mut chars = pattern.chars();
    let mut pieces = Vec::new();
    while let Some(ch) = chars.next() {
        match ch {
            '.' => pieces.push(None),
            '\\' if chars.next() == Some('.') => pieces.push(Some('.')),
            '\\' | '^' | '$' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' => {
                return false;
            }
            ch => pieces.push(Some(ch)),
        }
    }
    let window: Vec<_> = window.chars().collect();
    let Some(last) = window.len().checked_sub(pieces.len()) else {
        return false;
    };
    (0..=last).any(|start| {
        (!from_start || start == 0)
            && (!to_end || start == last)
            && pieces
                .iter()
                .zip(&window[start..])
                .all(|(piece, ch)| piece.is_none_or(|value| value == *ch))
    })
}

fn criteria_match(criteria: &[Criterion<'_>], program: &Program) -> bool {
    let attribute = match program.protocol {
        Protocol::X11 => "class",
        Protocol::Wayland => "app_id",
    };
    criteria.iter().all(|criterion| {
        criterion.name == attribute
            && criterion
                .value
                .as_deref()
                .is_some_and(|pattern| pattern_matches(pattern, program.window))
    })
}

#[derive(Clone, Copy)]
struct Setting<'a> {
    value: Policy,
    statement: &'a Statement,
}

fn window_settings(config: &Config) -> [Option<Setting<'_>>; PROGRAMS.len()] {
    let mut settings = [None; PROGRAMS.len()];
    for statement in &config.statements {
        if statement.in_block || statement.opens || statement.keyword != "for_window" {
            continue;
        }
        let rest = first_word(&statement.text).1;
        let Some((end, criteria)) = rule_criteria(rest) else {
            continue;
        };
        let Some(value) = command_parts(&rest[end..])
            .filter_map(|part| inhibitor(&split_args(part)))
            .last()
        else {
            continue;
        };
        for (program, setting) in PROGRAMS.iter().zip(&mut settings) {
            if criteria_match(&criteria, program) {
                *setting = Some(Setting { value, statement });
            }
        }
    }
    settings
}

fn seat_name(args: &[String]) -> Option<&str> {
    let [keyword, seat] = args else {
        return None;
    };
    keyword
        .eq_ignore_ascii_case("seat")
        .then(|| strip_quotes(seat))
}

fn seat_setting(config: &Config) -> Option<Setting<'_>> {
    config.statements.iter().rev().find_map(|statement| {
        if statement.opens {
            return None;
        }
        let args = split_args(&statement.text);
        let value = if let Some(header) = statement.block_header {
            let header = &config.statements[header];
            if header.in_block {
                return None;
            }
            let words = split_args(header.text.trim_end_matches('{').trim_end());
            if !matches!(seat_name(&words), Some("*" | "seat0")) {
                return None;
            }
            inhibitor(&args)?
        } else {
            let (seat, command) = args.split_at_checked(2)?;
            if !matches!(seat_name(seat), Some("*" | "seat0")) {
                return None;
            }
            inhibitor(command)?
        };
        Some(Setting { value, statement })
    })
}

fn line_evidence(config: &Config, file: usize, line: usize) -> Evidence {
    let origin = config.origin(file, line);
    at(&origin.path, Some(origin.line)).with_note(config.files[file].lines[line].text.trim())
}

fn policy(shared: &mut Shared) -> Result<Vec<Finding>, CheckError> {
    if seat_setting(&shared.config).is_some_and(|setting| setting.value == Policy::Disable) {
        shared.presence()?;
    }
    let config = &shared.config;
    let seats = seat_setting(config);
    let windows = window_settings(config);
    let x11_allowed = shared.xwayland && shared.marker == Marker::Present;
    let mut out = Vec::new();
    let report = |kind, message| {
        Finding::new(KeyboardCapture::Policy.id(), Severity::Warning, message)
            .with_sessions(SWAY)
            .with_evidence(note(kind))
    };
    let line = |statement: &Statement| line_evidence(config, statement.file, statement.line);
    let mut affected = Vec::new();
    for (index, (program, setting)) in PROGRAMS.iter().zip(windows).enumerate() {
        if program.protocol == Protocol::X11 && !x11_allowed {
            continue;
        }
        if let Some(window) = setting.filter(|window| window.value == Policy::Disable) {
            out.push(
                report(
                    "window",
                    format!(
                        "A sway window rule refuses keyboard capture for {}",
                        program.name
                    ),
                )
                .with_evidence(note(program.name))
                .with_evidence(line(window.statement)),
            );
        }
        if !setting.is_some_and(|window| window.value == Policy::Enable)
            && shared
                .presence
                .as_ref()
                .is_some_and(|sources| !sources[index].is_empty())
        {
            affected.push(program.name);
        }
    }
    if let Some(seat) =
        seats.filter(|setting| setting.value == Policy::Disable && !affected.is_empty())
    {
        let mut finding = report(
            "seat",
            format!(
                "Sway seat0 refuses keyboard capture for {}",
                affected.join(", ")
            ),
        )
        .with_evidence(line(seat.statement));
        if let Some(header) = seat.statement.block_header {
            finding.evidence.push(line(&config.statements[header]));
        }
        finding.evidence.extend(affected.into_iter().map(note));
        out.push(finding);
    }
    Ok(out)
}

fn release_only(command: &str) -> bool {
    let mut parts = command_parts(command).peekable();
    parts.peek().is_some()
        && parts.all(|part| {
            let args = split_args(part);
            let Some((seat, rest)) = args.split_at_checked(2) else {
                return false;
            };
            let [keyword, action] = rest else {
                return false;
            };
            seat_name(seat).is_some_and(|name| !name.is_empty())
                && keyword.eq_ignore_ascii_case("shortcuts_inhibitor")
                && matches!(strip_quotes(action), "deactivate" | "toggle")
        })
}

fn inhibited_bindings(shared: &Shared) -> Vec<Finding> {
    let mut seen = std::collections::HashSet::new();
    shared.config.bindings.iter()
        .filter(|binding| matches!(binding.kind, BindKind::Bindsym | BindKind::Bindcode)
            && binding.has_flag("--inhibited") && !release_only(&binding.command))
        .filter(|binding| seen.insert(&binding.origin))
        .map(|binding| {
            Finding::new(
                KeyboardCapture::Inhibited.id(),
                Severity::Info,
                "During keyboard capture this shortcut runs in sway instead of reaching the viewer. In i3 the viewer receives the key",
            )
            .with_sessions(SWAY)
            .with_evidence(note("inhibited-binding"))
            .with_evidence(line_evidence(&shared.config, binding.file, binding.line))
            .with_evidence(marker_evidence(shared.marker))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::fixture;

    #[test]
    fn matching_is_case_sensitive_and_only_accepts_the_supported_pattern_subset() {
        for pattern in ["viewer", "^Vnc", "viewer$", "^Vncviewer$", "^Vn.viewer$"] {
            assert!(pattern_matches(pattern, "Vncviewer"), "{pattern}");
        }
        for pattern in [
            r"Vn\.viewer",
            "^vnc",
            "Vn.*",
            "Vnc(viewer)",
            r"Vnc\w+",
            "Vnc[av]",
            "Vnc|viewer",
        ] {
            assert!(!pattern_matches(pattern, "Vncviewer"), "{pattern}");
        }
        assert!(pattern_matches(
            r"^org\.remmina\.Remmina$",
            "org.remmina.Remmina"
        ));
        assert!(pattern_matches(
            "R.mmina",
            "Ré mmina".replace(' ', "").as_str()
        ));

        for (rule, x11, wayland) in [
            (r#"[class="Vncviewer"]"#, true, false),
            (r#"[app_id="Remmina"]"#, false, true),
            (r#"[class="Remmina"]"#, false, false),
            (r#"[app_id="Vncviewer"]"#, false, false),
            (r#"[class="Vncviewer" title="Viewer"]"#, false, false),
        ] {
            let (_, criteria) = rule_criteria(rule).unwrap();
            assert_eq!(criteria_match(&criteria, &PROGRAMS[0]), x11, "{rule}");
            assert_eq!(criteria_match(&criteria, &PROGRAMS[4]), wayland, "{rule}");
        }
    }

    fn config(text: &str) -> Config {
        let tree = fixture::regolith("");
        tree.file("/etc/regolith/sway/config", text);
        Shared::read(&fixture::context(&tree))
            .unwrap()
            .unwrap()
            .config
    }

    #[test]
    fn seat_defaults_merge_in_config_order() {
        for (text, expected) in [
            (
                "seat seat0 shortcuts_inhibitor enable\nseat * shortcuts_inhibitor disable\n",
                Some(Policy::Disable),
            ),
            (
                "seat * shortcuts_inhibitor disable\nseat seat0 shortcuts_inhibitor enable\n",
                Some(Policy::Enable),
            ),
            (
                "seat * {\n shortcuts_inhibitor disable\n}\nseat remote shortcuts_inhibitor enable\n",
                Some(Policy::Disable),
            ),
            (
                "seat seat0\n{\n shortcuts_inhibitor disable\n}\nseat remote shortcuts_inhibitor enable\n",
                Some(Policy::Disable),
            ),
            (
                "seat remote shortcuts_inhibitor disable\nseat seat0 shortcuts_inhibitor toggle\n",
                None,
            ),
            (
                "mode resize {\n seat seat0 {\n shortcuts_inhibitor disable\n }\n}\n",
                None,
            ),
        ] {
            assert_eq!(
                seat_setting(&config(text)).map(|setting| setting.value),
                expected,
                "{text}"
            );
        }
    }

    #[test]
    fn last_window_rule_and_last_policy_command_decide() {
        let config = config(
            "for_window [app_id=\"Remmina\"] shortcuts_inhibitor disable; shortcuts_inhibitor enable\n\
             for_window [app_id=\"Remmina\"] shortcuts_inhibitor enable, shortcuts_inhibitor disable\n\
             for_window [app_id=\"Remmina\"] floating enable\n\
             for_window [app_id=\"Remmina\"] shortcuts_inhibitor\n\
             for_window [app_id=\"Remmina\" shortcuts_inhibitor enable\n\
             for_window [app_id=\"wlfreerdp\"] shortcuts_inhibitor disable; shortcuts_inhibitor enable\n",
        );
        let windows = window_settings(&config);
        let remmina = windows[4].unwrap();
        assert_eq!(remmina.value, Policy::Disable);
        assert_eq!(
            config
                .origin(remmina.statement.file, remmina.statement.line)
                .line,
            2
        );
        assert_eq!(windows[FREERDP_WAYLAND].unwrap().value, Policy::Enable);
    }

    #[test]
    fn only_release_commands_make_an_escape_binding() {
        assert_eq!(seat_name(&["seat".to_owned()]), None);
        assert!(release_only(
            "seat - shortcuts_inhibitor deactivate; seat * shortcuts_inhibitor toggle, seat remote shortcuts_inhibitor deactivate"
        ));
        for command in [
            "",
            "seat * shortcuts_inhibitor toggle, focus next",
            "seat - shortcuts_inhibitor activate",
            "exec echo 'seat - shortcuts_inhibitor deactivate; seat * shortcuts_inhibitor toggle'",
        ] {
            assert!(!release_only(command), "{command}");
        }
    }

    #[test]
    fn package_names_follow_the_selected_family() {
        let tree = fixture::regolith("");
        let cx = fixture::context(&tree);
        let x11 = &PROGRAMS[FREERDP_X11];
        let wayland = &PROGRAMS[FREERDP_WAYLAND];
        let dpkg = PackageSystem::of(&cx.fs).unwrap();
        assert_eq!(x11.packages(dpkg), ["freerdp-x11", "freerdp3-x11"]);
        assert_eq!(
            wayland.packages(dpkg),
            ["freerdp-wayland", "freerdp3-wayland"]
        );
        tree.file(
            "/etc/os-release",
            "ID=downstream\nID_LIKE=\"linux fedora\"\n",
        );
        let rpm = PackageSystem::of(&cx.fs).unwrap();
        assert_eq!(x11.packages(rpm), ["freerdp"]);
        assert_eq!(wayland.packages(rpm), ["freerdp"]);
        assert!(PROGRAMS[3].packages(rpm).is_empty());
    }

    #[test]
    fn only_the_sway_binary_decides_the_marker_state() {
        let tree = fixture::regolith("");
        std::fs::remove_file(tree.path(SWAY_BINARY)).unwrap();
        let marker = "zwp_xwayland_keyboard_grab_manager_v1";
        tree.file("/usr/bin/Xwayland", marker);
        let cx = fixture::context(&tree);
        let build = || Shared::read(&cx).unwrap().unwrap().marker;
        assert_eq!(build(), Marker::NoBinary);
        tree.file(SWAY_BINARY, "binary without the protocol");
        assert_eq!(build(), Marker::Missing(SWAY_BINARY));
        tree.file(SWAY_BINARY, marker);
        assert_eq!(build(), Marker::Present);
    }

    #[test]
    fn startup_discovery_keeps_unique_origins_when_the_package_database_disappears() {
        use doctor_core::testutil::{Rpm, rpm_database};

        let database = "/usr/lib/sysimage/rpm/rpmdb.sqlite";
        let tree = fixture::regolith("");
        tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=45\n")
            .file(
                "/etc/regolith/sway/config",
                "exec vncviewer first\nexec vncviewer second\nexec env\n",
            )
            .file(
                "/usr/share/applications/org.example.Viewer.desktop",
                "[Desktop Entry]\nType=Application\nName=Viewer\nDBusActivatable=true\n",
            )
            .file(
                database,
                rpm_database(&[
                    Rpm::regolith("regolith-session-sway"),
                    Rpm::regolith("tigervnc"),
                ]),
            );
        let mut shared = Shared::read(&fixture::context(&tree)).unwrap().unwrap();
        std::fs::remove_file(tree.path(database)).unwrap();
        let start = shared.config.startup[0].clone();
        shared.config.startup.push(start);
        let evidence = &shared.presence().unwrap()[0];
        assert_eq!(evidence.len(), 2, "{evidence:?}");
        assert_eq!(evidence[0].line, Some(1));
        assert_eq!(evidence[1].line, Some(2));

        shared.config.startup.clear();
        assert_eq!(shared.presence().unwrap()[0].len(), 2);
    }

    #[test]
    fn repeated_bindings_at_the_same_origin_find_one_shortcut() {
        let tree = fixture::regolith("");
        tree.file("/etc/regolith/sway/config", "bindsym --inhibited F2 nop\n");
        let cx = fixture::context(&tree);
        assert_eq!(KeyboardCapture::Inhibited.run(&cx).unwrap().len(), 1);

        let mut shared = Shared::read(&cx).unwrap().unwrap();
        let binding = shared.config.bindings[0].clone();
        shared.config.bindings.push(binding);
        assert_eq!(inhibited_bindings(&shared).len(), 1);
    }

    #[test]
    fn unreadable_session_inputs_fail_only_with_sway_installed() {
        let tree = fixture::regolith("");
        std::fs::remove_file(tree.path("/etc/passwd")).unwrap();
        tree.link("/etc/passwd", "/etc/passwd-loop");
        tree.link("/etc/passwd-loop", "/etc/passwd");
        let cx = fixture::context(&tree);
        assert!(KeyboardCapture::Grab.run(&cx).is_err());
        std::fs::remove_file(tree.path(dpkg::STATUS)).unwrap();
        std::fs::remove_file(tree.path("/usr/share/wayland-sessions/regolith-wayland.desktop"))
            .unwrap();
        assert!(KeyboardCapture::Grab.run(&cx).unwrap().is_empty());
    }
}
