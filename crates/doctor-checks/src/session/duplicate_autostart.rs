//! A program launched by two or more session startup mechanisms.

use std::collections::{BTreeMap, BTreeSet};

use doctor_core::fix::{FileEdit, Proposal};
use doctor_core::session::autostart;
use doctor_core::session::desktop::DesktopEntry;
use doctor_core::session::{Inputs, SessionModel, dex, join};
use doctor_core::wm::{self, Config, Role};
use doctor_core::{CheckError, Evidence, FixClass, RootFs, Severity};

use super::autostart::AutostartCheck;
use super::{World, at, compositor, cotenants, ses, xwayland};
use crate::pkg::features::{drop_criteria, split_commands};
use crate::power::units;
use crate::wm::{comment_out, proposal};

const LEGACY_PARTIAL: &str = "90_user-programs";
const LEGACY_KEYS: [&str; 3] = ["wm.program.1", "wm.program.2", "wm.program.3"];
const HANDOVER: &[&str] = &[
    "nm-applet",
    "blueman-applet",
    "nextcloud",
    "owncloud",
    "flameshot",
    "copyq",
    "syncthing-gtk",
    "solaar",
    "diodon",
    "gpaste-daemon",
    "kdeconnect-indicator",
    "keepassxc",
    "gnome-keyring-daemon",
];
const OTHER_OWNERS: &[&str] = &[
    // AUD-002
    "pulseaudio",
    // BAR-012
    "waybar",
    "polybar",
    "yambar",
    "lemonbar",
    "eww",
    "ironbar",
    // INPUT-009
    "xinput",
    "xsetwacom",
    // MEDIA-003
    "udiskie",
    "devmon",
    "pcmanfm",
    // NOTIF-001
    "rofication-daemon",
    "dunst",
    "mako",
    "swaync",
    "fnott",
    "xfce4-notifyd",
    "notify-osd",
    // SES-019
    "ssh-agent",
    // KBD-007, KBD-009
    "ibus-daemon",
    "ibus",
    "fcitx",
    "fcitx5",
    "fcitx-autostart",
    "fcitx5-autostart",
    // PWR-004, PWR-005
    "xss-lock",
    "xautolock",
    "xidlehook",
    "xscreensaver",
    "light-locker",
    "swayidle",
    // PWR-012
    "xfce4-power-manager",
    "mate-power-manager",
    "cbatticon",
    "batsignal",
    "poweralertd",
    "i3-battery-popup",
    // PWR-016
    "sway-audio-idle-inhibit",
];

fn excluded(program: &str) -> bool {
    program.starts_with("gnome-flashback-")
        || [
            HANDOVER,
            OTHER_OWNERS,
            &compositor::COMPOSITORS,
            &cotenants::WINDOW_MANAGERS,
            &cotenants::DOCKS,
            &cotenants::NIGHT_LIGHTS,
            &ses::POLKIT_AGENTS,
            xwayland::MANAGERS,
        ]
        .iter()
        .any(|set| set.contains(&program))
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Program {
    name: String,
    args: Vec<String>,
}

impl Program {
    fn new(word: &str, args: &[String]) -> Option<Self> {
        Self::identify(word, args).filter(|program| !excluded(&program.name))
    }

    fn identify(word: &str, args: &[String]) -> Option<Self> {
        let name = wm::base_name(word);
        (!name.is_empty() && name != ":").then(|| Self {
            name: name.to_owned(),
            args: if wm::GENERIC_LAUNCHERS.contains(&name) {
                args.to_vec()
            } else {
                Vec::new()
            },
        })
    }

    fn from_words(words: &[String]) -> Option<Self> {
        let (program, args) = words.split_first()?;
        Self::new(program, args)
    }

    /// The program a command starts, including programs other checks own.
    fn any_from_words(words: &[String]) -> Option<Self> {
        let (program, args) = words.split_first()?;
        Self::identify(program, args)
    }

    fn gesture(word: &str, args: &[String]) -> Option<Self> {
        let name = match wm::base_name(word) {
            name @ ("libinput-gestures" | "touchegg" | "fusuma" | "gebaar" | "lisgd") => name,
            "libinput-gestures-setup"
                if args
                    .first()
                    .is_some_and(|arg| matches!(arg.as_str(), "start" | "autostart")) =>
            {
                "libinput-gestures"
            }
            _ => return None,
        };
        Self::new(name, args)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Mechanism {
    Autostart,
    Exec,
    Resource,
    Unit,
    Dex,
}

impl Mechanism {
    fn name(self) -> &'static str {
        match self {
            Self::Autostart => "session autostart",
            Self::Exec => "window manager exec",
            Self::Resource => "legacy Xresources",
            Self::Unit => "systemd user units",
            Self::Dex => "dex autostart",
        }
    }
}

#[derive(Default)]
struct Starts {
    mechanisms: BTreeSet<Mechanism>,
    evidence: BTreeMap<(Option<String>, Option<u32>), Evidence>,
    edits: BTreeMap<(String, u32), FileEdit>,
    user_entries: BTreeSet<String>,
    user_dex: bool,
    ordered: LaunchEvidence,
}

impl Starts {
    fn record(&mut self, mechanism: Mechanism, evidence: Evidence) {
        self.mechanisms.insert(mechanism);
        self.evidence
            .entry((evidence.path.clone(), evidence.line))
            .or_insert_with(|| {
                self.ordered.push((mechanism, evidence.clone()));
                evidence
            });
    }

    fn advice(&self) -> (FixClass, String) {
        if !self.edits.is_empty() {
            (
                FixClass::Guided,
                "Comment out the duplicate program's exec lines in your configuration.".to_owned(),
            )
        } else if self.user_dex {
            (
                FixClass::ReportOnly,
                "Review which entries dex starts and keep one launch path for this program."
                    .to_owned(),
            )
        } else if !self.user_entries.is_empty() {
            let files = self
                .user_entries
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            (
                FixClass::ReportOnly,
                format!(
                    "Check which launch paths use {files}. To disable an entry, set Hidden=true in its file."
                ),
            )
        } else {
            (
                FixClass::ReportOnly,
                "Review the sources and keep only one launch path for this program.".to_owned(),
            )
        }
    }
}

#[derive(Default)]
struct Programs {
    items: BTreeMap<Program, Starts>,
    gestures: bool,
}

impl Programs {
    fn program(&self, word: &str, args: &[String]) -> Option<Program> {
        if self.gestures {
            Program::gesture(word, args)
        } else {
            Program::new(word, args)
        }
    }

    fn command(&self, words: &[String]) -> Option<Program> {
        let (word, args) = words.split_first()?;
        self.program(word, args)
    }
}

pub(crate) fn desktop_start(entry: &DesktopEntry) -> Option<(Vec<String>, Evidence)> {
    let exec = entry.keys.get("Exec")?;
    let mut words = vec![entry.program()?];
    words.extend(
        wm::lines::split_args(&exec.value)
            .into_iter()
            .skip(1)
            .map(|arg| wm::lines::strip_quotes(&arg).to_owned()),
    );
    Some((words, at(&entry.path, Some(exec.line))))
}

fn record_desktop<'a>(
    programs: &'a mut Programs,
    entry: &DesktopEntry,
    mechanism: Mechanism,
    user_dir: Option<&str>,
) -> Option<&'a mut Starts> {
    let (words, evidence) = desktop_start(entry)?;
    let program = programs.command(&words)?;
    let starts = programs.items.entry(program).or_default();
    starts.record(mechanism, evidence.with_note(mechanism.name()));
    if user_dir.is_some_and(|dir| {
        entry
            .path
            .rsplit_once('/')
            .is_some_and(|(parent, _)| parent == dir)
    }) {
        starts.user_entries.insert(entry.path.clone());
    }
    Some(starts)
}

fn legacy_variables<'a>(config: &'a Config, programs: &mut Programs) -> BTreeSet<(usize, &'a str)> {
    let mut variables = BTreeSet::new();
    for var in &config.variables {
        let file = &config.files[var.file];
        let Some(resource) = &var.resource else {
            continue;
        };
        if file.kind != Role::Shipped
            || file.name() != LEGACY_PARTIAL
            || !LEGACY_KEYS.contains(&resource.key.as_str())
        {
            continue;
        }
        variables.insert((var.file, var.name.as_str()));
        if let Some(program) = Program::from_words(&wm::program_words(&var.value)) {
            let source = resource.source.as_ref().unwrap_or(&var.origin);
            programs.items.entry(program).or_default().record(
                Mechanism::Resource,
                at(&source.path, Some(source.line)).with_note(resource.key.clone()),
            );
        }
    }
    variables
}

fn configured_execs<'a>(
    config: &'a Config,
    legacy: &'a BTreeSet<(usize, &'a str)>,
) -> impl Iterator<Item = &'a wm::Exec> {
    config.execs.iter().filter(|exec| {
        let raw = config.raw(exec.file, exec.line);
        let (_, command) = wm::lines::first_word(raw.trim_start());
        !wm::program_words(command)
            .first()
            .and_then(|word| word.strip_prefix('$'))
            .is_some_and(|variable| legacy.contains(&(exec.file, variable)))
    })
}

fn record_execs(
    world: &World,
    model: &SessionModel,
    config: &Config,
    programs: &mut Programs,
    user_dir: Option<&str>,
    in_home: impl Fn(&str) -> bool,
) -> Result<(), CheckError> {
    let legacy = if programs.gestures {
        BTreeSet::new()
    } else {
        legacy_variables(config, programs)
    };
    for exec in configured_execs(config, &legacy) {
        let file = &config.files[exec.file];
        let words = wm::program_words(&exec.command);
        let user = in_home(&file.path)
            && (file.kind == Role::User
                || (file.kind == Role::Root && config.root.as_ref().is_some_and(|root| root.user)));
        let evidence = at(&exec.origin.path, Some(exec.origin.line));
        if let Some(dex) = dex::Invocation::from_words(&words) {
            for entry in dex.select(&world.inputs, model)? {
                if let Some(starts) = record_desktop(programs, &entry, Mechanism::Dex, user_dir) {
                    starts.record(Mechanism::Dex, evidence.clone().with_note("dex invocation"));
                    starts.user_dex |= user;
                }
            }
        } else if let Some(program) = programs.command(&words) {
            let starts = programs.items.entry(program).or_default();
            starts.record(Mechanism::Exec, evidence.with_note(Mechanism::Exec.name()));
            if user {
                starts
                    .edits
                    .entry((exec.origin.path.clone(), exec.origin.line))
                    .or_insert_with(|| comment_out(file, &file.lines[exec.line]));
            }
        }
    }
    if programs.gestures {
        for binding in &config.bindings {
            let (keyword, command) = wm::lines::first_word(&binding.command);
            if !keyword.eq_ignore_ascii_case("exec") {
                continue;
            }
            if let Some(program) = programs.command(&wm::program_words(command)) {
                programs.items.entry(program).or_default().record(
                    Mechanism::Exec,
                    at(&binding.origin.path, Some(binding.origin.line))
                        .with_note("Window manager exec binding"),
                );
            }
        }
    }
    Ok(())
}

/// An enabled user unit: its name, the link that enables it, the unit file
/// the link resolves to, and that file's `ExecStart=` line.
pub(crate) struct HomeUnit {
    pub name: String,
    pub link: String,
    pub path: String,
    pub exec: units::ExecStart,
}

fn enabled_unit(
    fs: &RootFs,
    name: String,
    link: String,
    reject_conditions: bool,
) -> Result<Option<HomeUnit>, CheckError> {
    let Some(path) = fs.canonical(&link)? else {
        return Ok(None);
    };
    let path = path.to_string_lossy().into_owned();
    let Some(text) = fs.read_to_string(&path)? else {
        return Ok(None);
    };
    if reject_conditions
        && text.lines().any(|line| {
            line.split_once('=')
                .is_some_and(|(key, _)| key.trim() == "ExecCondition")
        })
    {
        return Ok(None);
    }
    Ok(units::exec_start(&text).map(|exec| HomeUnit {
        name,
        link,
        path,
        exec,
    }))
}

/// User units enabled for the graphical session, in home then system order.
pub(crate) fn graphical_units(
    fs: &RootFs,
    home: Option<&str>,
) -> Result<Vec<HomeUnit>, CheckError> {
    let mut dirs = Vec::new();
    if let Some(home) = home {
        dirs.push(join(home, ".config/systemd/user"));
    }
    dirs.push(units::SYSTEM_DIRS[0].to_owned());
    let mut found = Vec::<HomeUnit>::new();
    for dir in &dirs {
        let wants = join(dir, "graphical-session.target.wants");
        for name in fs.read_dir(&wants)? {
            let link = join(&wants, &name);
            if found.iter().any(|unit| unit.name == name) || !fs.is_link(&link)? {
                continue;
            }
            let mut masked = units::links_to_null(fs, &link)?;
            for dir in &dirs {
                masked |= units::links_to_null(fs, &join(dir, &name))?;
            }
            if masked {
                continue;
            }
            if let Some(unit) = enabled_unit(fs, name, link, true)? {
                found.push(unit);
            }
        }
    }
    Ok(found)
}

/// The enabled user units of the home, in folder and file name order.
pub(crate) fn home_units(inputs: &Inputs) -> Result<Vec<HomeUnit>, CheckError> {
    enabled_units(&inputs.fs, inputs.home.as_deref(), false)
}

/// Commands and locations of enabled user units.
pub(crate) fn unit_starts(
    fs: &RootFs,
    home: Option<&str>,
    include_system: bool,
    mut record: impl FnMut(Vec<String>, Evidence, Evidence),
) -> Result<(), CheckError> {
    for unit in enabled_units(fs, home, include_system)? {
        record(
            unit.exec.words,
            at(&unit.path, Some(unit.exec.line)),
            at(&unit.link, None),
        );
    }
    Ok(())
}

/// The units enabled through a `default.target.wants` or
/// `graphical-session.target.wants` link in the home's
/// `.config/systemd/user`; with `include_system`, also in the home's
/// `.local/share/systemd/user` and the system unit folder, leaving out
/// masked units.
fn enabled_units(
    fs: &RootFs,
    home: Option<&str>,
    include_system: bool,
) -> Result<Vec<HomeUnit>, CheckError> {
    let mut found = Vec::new();
    let mut dirs = Vec::new();
    if let Some(home) = home {
        dirs.push(join(home, ".config/systemd/user"));
        if include_system {
            dirs.push(join(home, ".local/share/systemd/user"));
        }
    }
    if include_system {
        dirs.push(units::SYSTEM_DIRS[0].to_owned());
    }
    for dir in dirs {
        for target in ["default.target.wants", "graphical-session.target.wants"] {
            let wants = join(&dir, target);
            for name in fs.read_dir(&wants)? {
                let link = join(&wants, &name);
                if !fs.is_link(&link)? {
                    continue;
                }
                if include_system
                    && (units::links_to_null(fs, &link)? || units::mask(fs, home, &name)?.is_some())
                {
                    continue;
                }
                if let Some(unit) = enabled_unit(fs, name, link, false)? {
                    found.push(unit);
                }
            }
        }
    }
    Ok(found)
}

fn record_units(world: &World, programs: &mut Programs) -> Result<(), CheckError> {
    unit_starts(
        &world.inputs.fs,
        world.inputs.home.as_deref(),
        false,
        |words, command, link| {
            if let Some(program) = programs.command(&words) {
                let starts = programs.items.entry(program).or_default();
                starts.record(Mechanism::Unit, link.with_note("Enabled user unit"));
                starts.record(Mechanism::Unit, command.with_note("ExecStart"));
            }
        },
    )
}

/// Direct exec lines and commands invoked by window-manager bindings.
pub(crate) fn wm_starts(config: &Config, mut record: impl FnMut(Vec<String>, Evidence)) {
    for exec in &config.execs {
        record(
            wm::program_words(&exec.command),
            at(&exec.origin.path, Some(exec.origin.line)),
        );
    }
    for binding in &config.bindings {
        for part in split_commands(&binding.command) {
            if let Some((verb, command)) =
                drop_criteria(part.trim()).and_then(|s| s.split_once(char::is_whitespace))
            {
                if matches!(verb, "exec" | "exec_always") {
                    record(
                        wm::program_words(command),
                        at(&binding.origin.path, Some(binding.origin.line)),
                    );
                }
            }
        }
    }
}

fn enumerate(
    world: &World,
    model: &SessionModel,
    config: &Config,
    gestures: bool,
    in_home: impl Fn(&str) -> bool,
) -> Result<Programs, CheckError> {
    let user_dir = world.inputs.in_home(".config/autostart");
    let mut programs = Programs {
        gestures,
        ..Programs::default()
    };
    for item in autostart::evaluate(&world.inputs, model)?
        .into_iter()
        .filter(autostart::Item::started)
    {
        if let Some(entry) = item.winner {
            record_desktop(
                &mut programs,
                &entry,
                Mechanism::Autostart,
                user_dir.as_deref(),
            );
        }
    }
    record_execs(
        world,
        model,
        config,
        &mut programs,
        user_dir.as_deref(),
        in_home,
    )?;
    record_units(world, &mut programs)?;
    Ok(programs)
}

pub(super) type LaunchEvidence = Vec<(Mechanism, Evidence)>;

pub(super) fn gesture_starts(
    world: &World,
    model: &SessionModel,
    config: &Config,
) -> Result<BTreeMap<String, LaunchEvidence>, CheckError> {
    Ok(enumerate(world, model, config, true, |_| false)?
        .items
        .into_iter()
        .map(|(program, starts)| (program.name, starts.ordered))
        .collect())
}

/// The `ExecStart=` value of a unit as written, for evidence notes.
fn unit_command(fs: &RootFs, unit: &HomeUnit) -> Result<String, CheckError> {
    Ok(fs
        .read_to_string(&unit.path)?
        .and_then(|text| {
            text.lines()
                .nth(unit.exec.line as usize - 1)
                .and_then(|line| line.split_once('='))
                .map(|(_, command)| command.trim().to_owned())
        })
        .unwrap_or_default())
}

fn desktop_launches(
    inputs: &Inputs,
    model: &SessionModel,
) -> Result<impl Iterator<Item = DesktopEntry>, CheckError> {
    Ok(autostart::evaluate(inputs, model)?
        .into_iter()
        .filter(autostart::Item::started)
        .filter_map(|item| item.winner))
}

/// The commands the session starts from its desktop entries, WM and user units.
pub(crate) fn commands(
    inputs: &Inputs,
    model: &SessionModel,
    configs: &wm::World,
    mut visit: impl FnMut(&str, &[String], Evidence),
) -> Result<(), CheckError> {
    let mut record = |command: &str, words: &[String], evidence: Evidence| {
        if let Some(program) = Program::any_from_words(words) {
            visit(
                &program.name,
                &words[1..],
                evidence.with_note(format!("Command: {command}")),
            );
        }
    };
    let record_desktop =
        |entry: &DesktopEntry, record: &mut dyn FnMut(&str, &[String], Evidence)| {
            if let Some(exec) = entry.keys.get("Exec") {
                let command = doctor_core::session::desktop::unescape(&exec.value);
                record(
                    &command,
                    &wm::program_words(&command),
                    at(&entry.path, Some(exec.line)),
                );
            }
        };
    for entry in desktop_launches(inputs, model)? {
        record_desktop(&entry, &mut record);
    }
    let config = configs.config(&inputs.fs, model.spec.session);
    // Only the variable names are needed here; AUTO-002 records the programs.
    let legacy = legacy_variables(&config, &mut Programs::default());
    for exec in configured_execs(&config, &legacy) {
        let words = wm::program_words(&exec.command);
        if let Some(dex) = dex::Invocation::from_words(&words) {
            for entry in dex.select(inputs, model)? {
                record_desktop(&entry, &mut record);
            }
        } else {
            record(
                &exec.command,
                &words,
                at(&exec.origin.path, Some(exec.origin.line)),
            );
        }
    }
    for binding in &config.bindings {
        let (keyword, command) = wm::lines::first_word(&binding.command);
        if keyword.eq_ignore_ascii_case("exec") {
            record(
                command,
                &wm::program_words(command),
                at(&binding.origin.path, Some(binding.origin.line)),
            );
        }
    }
    for unit in home_units(inputs)? {
        // The unit parser already undid the ExecStart quoting and prefixes.
        let words = wm::without_exec_prefixes(&unit.exec.words);
        record(
            &unit_command(&inputs.fs, &unit)?,
            words,
            at(&unit.path, Some(unit.exec.line)),
        );
    }
    Ok(())
}

/// AUTO-002 with its fixes: per session, every program that two or more
/// mechanisms start. A user's direct exec lines are commented out.
pub(super) fn fixes(world: &World) -> Result<Vec<Proposal>, CheckError> {
    let inputs = &world.inputs;
    let configs = wm::World::read(&inputs.fs, inputs.home.as_deref());
    let mut findings = Vec::new();
    for model in &world.models {
        let config = configs.config(&inputs.fs, model.spec.session);
        for (program, starts) in
            enumerate(world, model, &config, false, |path| configs.in_home(path))?
                .items
                .into_iter()
                .filter(|(_, starts)| starts.mechanisms.len() > 1)
        {
            let (class, advice) = starts.advice();
            let mechanisms = starts
                .mechanisms
                .iter()
                .map(|kind| kind.name())
                .collect::<Vec<_>>()
                .join(", ");
            let finding = super::finding(
                AutostartCheck::Duplicate.id(),
                Severity::Warning,
                &[model.spec.session],
                format!(
                    "{} starts through multiple mechanisms: {mechanisms}",
                    program.name
                ),
                starts.evidence.into_values().collect(),
                class,
                advice,
            );
            let edits = (!starts.edits.is_empty()).then(|| starts.edits.into_values().collect());
            findings.push(proposal(finding, edits));
        }
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::fixture::{HOME, app, context, regolith};
    use doctor_core::Check;
    use doctor_core::fix::Repair;

    const SHIPPED: &str = "/usr/share/regolith/i3/config.d/10-badge";
    const LEGACY: &str = "/usr/share/regolith/common/config.d/90_user-programs";
    const WANTS_SUFFIX: &str = ".config/systemd/user/default.target.wants/badge.service";
    const UNIT: &str = "/etc/systemd/user/badge.service";

    #[test]
    fn graphical_units_prefer_home_links_and_ignore_masks_and_nonlinks() {
        let tree = regolith("");
        let home = format!("{HOME}/.config/systemd/user");
        let system = "/etc/systemd/user";
        let wants = "graphical-session.target.wants";
        let exec = "[Service]\nExecStart=-/usr/bin/polybar main\n";
        for (dir, name) in [
            (home.as_str(), "both.service"),
            (system, "both.service"),
            (system, "system.service"),
        ] {
            let unit = join(dir, name);
            tree.file(&unit, exec)
                .link(&format!("{dir}/{wants}/{name}"), &unit);
        }
        for (name, mask) in [
            ("home-mask.service", format!("{home}/home-mask.service")),
            (
                "system-mask.service",
                format!("{system}/system-mask.service"),
            ),
            (
                "link-mask.service",
                format!("{system}/{wants}/link-mask.service"),
            ),
        ] {
            let target = format!("/usr/lib/systemd/user/{name}");
            tree.file(&target, exec).link(&mask, "/dev/null");
            if name != "link-mask.service" {
                tree.link(&format!("{system}/{wants}/{name}"), target);
            }
        }
        tree.file(&format!("{system}/{wants}/regular.service"), exec);

        let fs = RootFs::new(tree.root()).unwrap();
        let found = graphical_units(&fs, Some(HOME)).unwrap();
        assert_eq!(found.len(), 2);
        for (unit, dir, name) in [
            (&found[0], home.as_str(), "both.service"),
            (&found[1], system, "system.service"),
        ] {
            assert_eq!(unit.name, name);
            assert_eq!(unit.link, format!("{dir}/{wants}/{name}"));
            assert_eq!(unit.path, join(dir, name));
            assert_eq!(unit.exec.line, 2);
            assert_eq!(
                wm::without_exec_prefixes(&unit.exec.words),
                ["/usr/bin/polybar", "main"]
            );
        }
        let system_units = graphical_units(&fs, None).unwrap();
        assert_eq!(system_units[0].path, "/etc/systemd/user/both.service");
    }

    #[test]
    fn enabled_units_need_a_readable_target_and_only_graphical_units_reject_conditions() {
        let tree = regolith("");
        let unit = "/etc/systemd/user/panel.service";
        let link =
            &format!("{HOME}/.config/systemd/user/graphical-session.target.wants/panel.service");
        tree.link(link, unit);
        let fs = RootFs::new(tree.root()).unwrap();
        let load =
            |reject| enabled_unit(&fs, "panel.service".into(), link.clone(), reject).unwrap();
        assert!(load(true).is_none());
        tree.dir(unit);
        assert!(load(true).is_none());
        std::fs::remove_dir(tree.path(unit)).unwrap();
        tree.file(unit, "[Service]\nExecStop=/usr/bin/panel --quit\n");
        assert!(load(true).is_none());
        tree.file(
            unit,
            "[Service]\nExecCondition = /usr/bin/check-panel\nExecStart=/usr/bin/panel\n",
        );
        assert!(load(true).is_none());
        assert!(graphical_units(&fs, Some(HOME)).unwrap().is_empty());
        let found = enabled_units(&fs, Some(HOME), false).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].exec.line, 3);
        assert_eq!(found[0].exec.words, ["/usr/bin/panel"]);
    }

    #[test]
    fn enabled_unit_surfaces_permission_errors_at_the_unit_file() {
        use std::fs::{File, Permissions, set_permissions};
        use std::os::unix::fs::PermissionsExt;

        let tree = regolith("");
        let unit = "/etc/systemd/user/panel.service";
        let link =
            &format!("{HOME}/.config/systemd/user/graphical-session.target.wants/panel.service");
        tree.file(unit, "[Service]\nExecStart=/usr/bin/panel\n")
            .link(link, unit);
        set_permissions(tree.path(unit), Permissions::from_mode(0o000)).unwrap();
        if File::open(tree.path(unit)).is_err() {
            let fs = RootFs::new(tree.root()).unwrap();
            assert!(matches!(
                enabled_unit(&fs, "panel.service".into(), link.clone(), true),
                Err(CheckError::Fs(doctor_core::FsError::Io { path, source }))
                    if path == std::path::Path::new(unit)
                        && source.kind() == std::io::ErrorKind::PermissionDenied
            ));
        }
    }

    #[test]
    fn bar_duplicates_own_polybar_started_by_exec_and_autostart() {
        let tree = regolith("");
        let config = "/etc/regolith/i3/config";
        let entry = &format!("{HOME}/.config/autostart/panel.desktop");
        tree.file(config, "exec polybar main\n")
            .file(entry, app("").replace("Exec=app", "Exec=polybar main"));
        let cx = context(&tree);
        assert!(AutostartCheck::Duplicate.run(&cx).unwrap().is_empty());

        tree.file(config, "exec panel-clock\n")
            .file(entry, app("").replace("Exec=app", "Exec=panel-clock"));
        let found = AutostartCheck::Duplicate.run(&cx).unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].message.starts_with("panel-clock "));
    }

    #[test]
    fn media_commands_include_programs_owned_elsewhere() {
        let words = ["/usr/bin/pcmanfm".to_owned(), "--desktop".to_owned()];
        assert!(Program::new(&words[0], &words[1..]).is_none());
        let program = Program::any_from_words(&words).unwrap();
        assert_eq!(program.name, "pcmanfm");
        assert!(program.args.is_empty());
        assert!(Program::any_from_words(&[]).is_none());
        assert!(Program::identify(":", &[]).is_none());
        let launcher = Program::new("/bin/sh", &["app.sh".to_owned()]).unwrap();
        assert_eq!(launcher.name, "sh");
        assert_eq!(launcher.args, ["app.sh"]);
    }

    #[test]
    fn command_evidence_tolerates_a_unit_disappearing_after_discovery() {
        let tree = regolith("");
        let path = join(HOME, ".config/systemd/user/badge.service");
        tree.file(&path, "[Service]\nExecStart=  -/usr/bin/badge-pulse  \n")
            .link(&join(HOME, WANTS_SUFFIX), &path);
        let inputs = Inputs::read(&context(&tree)).unwrap();
        let units = home_units(&inputs).unwrap();
        assert_eq!(
            unit_command(&inputs.fs, &units[0]).unwrap(),
            "-/usr/bin/badge-pulse"
        );
        std::fs::remove_file(tree.path(&path)).unwrap();
        assert!(unit_command(&inputs.fs, &units[0]).unwrap().is_empty());
    }

    #[test]
    fn home_unit_walk_keeps_system_activation_and_masks_optional() {
        let tree = regolith("");
        let home = format!("{HOME}/.config/systemd/user");
        let local = format!("{HOME}/.local/share/systemd/user");
        let system = "/etc/systemd/user";
        let exec = "[Service]\nExecStart=-/usr/bin/badge-pulse\n";
        for (dir, name) in [
            (home.as_str(), "badge.service"),
            (local.as_str(), "local.service"),
            (system, "system.service"),
            (system, "masked.service"),
        ] {
            let unit = join(dir, name);
            tree.file(&unit, exec)
                .link(&join(dir, &format!("default.target.wants/{name}")), &unit);
        }
        tree.link(&join(&home, "masked.service"), "/dev/null");
        let inputs = Inputs::read(&context(&tree)).unwrap();
        let units = home_units(&inputs).unwrap();
        assert_eq!(units.len(), 1);
        let unit = &units[0];
        assert_eq!(unit.name, "badge.service");
        assert_eq!(unit.path, join(&home, "badge.service"));
        assert_eq!(unit.link, join(HOME, WANTS_SUFFIX));
        assert_eq!(unit.exec.line, 2);
        let starts = |include_system| {
            let mut paths = Vec::new();
            unit_starts(
                &inputs.fs,
                Some(HOME),
                include_system,
                |words, exec, link| {
                    assert_eq!(wm::without_exec_prefixes(&words), ["/usr/bin/badge-pulse"]);
                    assert_eq!(exec.line, Some(2));
                    assert_eq!(link.line, None);
                    paths.push(exec.path.unwrap());
                },
            )
            .unwrap();
            paths
        };
        assert_eq!(starts(false), std::slice::from_ref(&unit.path));
        assert_eq!(
            starts(true),
            [
                unit.path.clone(),
                join(&local, "local.service"),
                join(system, "system.service")
            ],
        );
    }

    #[test]
    fn sources_are_grouped_by_mechanism_and_only_direct_user_exec_is_guided() {
        let tree = regolith("");
        let user = format!("{HOME}/.config/regolith3/i3/config.d/10-badge");
        let desktop = format!("{HOME}/.config/autostart/badge.desktop");
        let wants = format!("{HOME}/{WANTS_SUFFIX}");
        let resources = format!("{HOME}/.config/regolith3/Xresources");
        tree.file(
            "/etc/regolith/i3/config",
            format!(
                "include /usr/share/regolith/i3/config.d/*\n\
             include /usr/share/regolith/common/config.d/*\n\
             include {HOME}/.config/regolith3/i3/config.d/*\n"
            ),
        )
        .file(
            &desktop,
            "[Desktop Entry]\nType=Application\nName=Badge\nExec=badge-pulse\n",
        )
        .file(SHIPPED, "exec --no-startup-id badge-pulse\n")
        .file(&user, "exec --autostart-id sidestart\nexec dex -a\n")
        .file(
            LEGACY,
            "set_from_resource $wm.program.1 wm.program.1 :\nexec $wm.program.1\n",
        )
        .file(&resources, "wm.program.1: badge-pulse\n")
        .file(UNIT, "[Service]\nExecStart=-/usr/bin/badge-pulse\n")
        .link(&wants, UNIT);
        let inspect = || {
            AutostartCheck::Duplicate
                .fixes(&context(&tree))
                .unwrap()
                .into_iter()
                .find(|proposal| proposal.finding.sessions == [doctor_core::Session::I3])
                .unwrap()
        };
        let report = inspect();
        assert!(matches!(report.repair, Repair::None));
        assert!(
            report.finding.fixes[0]
                .summary
                .contains("which entries dex starts")
        );
        let evidence: BTreeSet<_> = report
            .finding
            .evidence
            .into_iter()
            .map(|item| (item.path.unwrap(), item.line))
            .collect();
        for (path, line) in [
            (desktop.as_str(), Some(4)),
            (user.as_str(), Some(2)),
            (SHIPPED, Some(1)),
            (wants.as_str(), None),
            (UNIT, Some(2)),
            (resources.as_str(), Some(1)),
        ] {
            assert!(
                evidence.contains(&(path.to_owned(), line)),
                "{path}:{line:?}"
            );
        }
        assert!(!evidence.iter().any(|(path, _)| path == LEGACY));

        tree.file(
            &user,
            "exec dex --autostart\nexec_always env KEY=value /usr/bin/badge-pulse\n",
        );
        let report = inspect();
        let Repair::Edits(edits) = report.repair else {
            panic!("no edit for the user launch")
        };
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].path, user);

        tree.file(&user, "");
        let report = inspect();
        assert!(matches!(report.repair, Repair::None));
        assert!(report.finding.fixes[0].summary.contains(&desktop));
        assert!(report.finding.fixes[0].summary.contains("Hidden=true"));
    }

    #[test]
    fn dedicated_programs_are_ignored_in_legacy_resources() {
        let tree = regolith("");
        tree.file(
            "/etc/regolith/i3/config",
            "include /usr/share/regolith/common/config.d/*\nexec nm-applet\n",
        )
        .file(
            LEGACY,
            "set_from_resource $wm.program.1 wm.program.1 :\nexec $wm.program.1\n",
        )
        .file(
            &format!("{HOME}/.config/regolith3/Xresources"),
            "wm.program.1: nm-applet\n",
        );
        let cx = context(&tree);
        let configs = wm::World::read(&cx.fs, Some(HOME));
        let config = configs.config(&cx.fs, doctor_core::Session::I3);
        let mut programs = Programs::default();
        let variables = legacy_variables(&config, &mut programs);
        assert_eq!(variables.len(), 1);
        assert!(programs.items.is_empty());
    }

    #[test]
    fn system_sources_compare_without_a_home() {
        let tree = regolith("");
        tree.file(
            "/etc/regolith/i3/config",
            "include /usr/share/regolith/i3/config.d/*\n",
        )
        .file(SHIPPED, "exec badge-pulse\n")
        .file(
            "/etc/xdg/autostart/vendor-badge.desktop",
            "[Desktop Entry]\nType=Application\nExec=badge-pulse\n",
        )
        .file(&format!("{HOME}/.config/autostart/badge.desktop"), app(""))
        .file(UNIT, "[Service]\nExecStart=/usr/bin/badge-pulse\n")
        .link(&format!("{HOME}/{WANTS_SUFFIX}"), UNIT);
        let mut cx = context(&tree);
        cx.home = None;
        let mut proposals = AutostartCheck::Duplicate.fixes(&cx).unwrap();
        assert_eq!(proposals.len(), 1);
        let report = proposals.pop().unwrap();
        assert_eq!(report.finding.evidence.len(), 2);
        assert!(matches!(report.repair, Repair::None));
    }

    #[test]
    fn wants_entries_only_contribute_when_they_link_to_a_program_with_no_dedicated_check() {
        let tree = regolith("");
        let wants = format!("{HOME}/.config/systemd/user/graphical-session.target.wants");
        tree.file(
            "/etc/regolith/sway/config",
            "set $badge badge-pulse\nexec $badge\nexec nm-applet\nexec dex -a\n",
        )
        .file(
            &format!("{HOME}/.config/autostart/network.desktop"),
            app("").replace("Exec=app", "Exec=nm-applet"),
        )
        .file(
            &format!("{wants}/copy.service"),
            "[Service]\nExecStart=badge-pulse\n",
        )
        .link(&format!("{wants}/missing.service"), "/does-not-exist")
        .file(
            "/etc/systemd/user/empty.service",
            "[Unit]\nDescription=Empty\n",
        )
        .link(
            &format!("{wants}/empty.service"),
            "/etc/systemd/user/empty.service",
        )
        .file(
            "/etc/systemd/user/network.service",
            "[Service]\nExecStart=nm-applet\n",
        )
        .link(
            &format!("{wants}/network.service"),
            "/etc/systemd/user/network.service",
        );
        let cx = context(&tree);
        assert!(AutostartCheck::Duplicate.run(&cx).unwrap().is_empty());

        let link = format!("{wants}/badge.service");
        tree.file(UNIT, "[Service]\nExecStart=badge-pulse\n")
            .link(&link, UNIT);
        let findings = AutostartCheck::Duplicate.run(&cx).unwrap();
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].sessions, [doctor_core::Session::Sway]);
        let paths: BTreeSet<_> = findings[0]
            .evidence
            .iter()
            .map(|item| item.path.as_deref().unwrap())
            .collect();
        assert_eq!(
            paths,
            BTreeSet::from(["/etc/regolith/sway/config", link.as_str(), UNIT])
        );
    }

    #[test]
    fn audio_owns_pulseaudio_started_by_exec_and_autostart() {
        let tree = regolith("");
        let config = "/etc/regolith/sway/config";
        tree.file(config, "exec pulseaudio\n").file(
            &format!("{HOME}/.config/autostart/acoustic-node.desktop"),
            app("").replace("Exec=app", "Exec=pulseaudio"),
        );
        let cx = context(&tree);
        assert!(AutostartCheck::Duplicate.run(&cx).unwrap().is_empty());

        tree.file(config, "exec pulseaudio\nexec prism-ticker\n")
            .file(
                &format!("{HOME}/.config/autostart/prism-ticker.desktop"),
                app("").replace("Exec=app", "Exec=prism-ticker"),
            );
        let findings = AutostartCheck::Duplicate.run(&cx).unwrap();
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].message.starts_with("prism-ticker "));
    }

    #[test]
    fn input_owns_device_commands_started_by_exec_and_autostart() {
        let tree = regolith("");
        let touch = "xinput map-to-output 71 HDMI-7";
        let pen = "xsetwacom set 72 Mode Absolute";
        tree.file(
            "/etc/regolith/i3/config",
            format!("exec {touch}\nexec {pen}\n"),
        )
        .file(
            &format!("{HOME}/.config/autostart/touch-surface.desktop"),
            app("").replace("Exec=app", &format!("Exec={touch}")),
        )
        .file(
            &format!("{HOME}/.config/autostart/stylus-mode.desktop"),
            app("").replace("Exec=app", &format!("Exec={pen}")),
        );
        assert!(
            AutostartCheck::Duplicate
                .run(&context(&tree))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn dedicated_checks_and_single_instance_programs_keep_their_scope() {
        for name in [
            "nm-applet",
            "picom",
            "marco",
            "plank",
            "redshift",
            "mako",
            "mate-polkit",
            "ssh-agent",
            "fcitx5",
            "xsettingsd",
            "xautolock",
            "swayidle",
            "gnome-flashback-testpanel",
        ] {
            assert!(Program::new(name, &[]).is_none(), "{name}");
        }
        assert!(Program::new("badge-pulse", &[]).is_some());
        assert!(Program::new("media-monitor", &[]).is_some());
        assert!(
            Program::from_words(&wm::program_words("/bin/sh -c badge-on"))
                != Program::from_words(&wm::program_words("sh -c badge-off"))
        );
        assert!(
            Program::from_words(&wm::program_words("theme-switch light"))
                == Program::from_words(&wm::program_words("theme-switch dark"))
        );
    }
}
