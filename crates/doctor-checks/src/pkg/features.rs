//! PKG-004: a Regolith feature that nothing in a session's effective
//! configuration provides any more.
//!
//! Each judged session (installed, with a root configuration, as the window
//! manager configuration checks judge them, and reading at least one shipped
//! partial, so that it builds on Regolith's configuration) is asked for six
//! features: a
//! bar, a launcher key, a terminal key, the settings keys, and on X11 a
//! compositor and the bar's clock. A feature counts as provided by what the
//! configuration does, never by which packages are installed, so a package
//! removed on purpose and replaced by the user's own partial draws nothing.
//!
//! - **Bindings.** Only the bindings of the `default` mode that keep their
//!   key count: under i3 the first binding of a key in reading order, under
//!   sway the last, with "same key" as the configuration model defines it.
//!   A binding whose key is `none` is switched off and provides nothing.
//! - **What a binding runs.** Its command is cut at `;` and `,` outside
//!   double quotes; each part, trimmed and without a leading `[criteria]`,
//!   that starts with the word `exec` runs the rest (without the double
//!   quotes around it when it lies wholly inside one pair). The program is
//!   found as for exec lines ([`wm::program_words`]); the words after it are
//!   its arguments. A program word holding `$` or a backquote runs nothing.
//!   Wrappers that run another program unchanged (`timeout`, `env`, `nice`,
//!   with their options) are passed over, and a program named after a
//!   launcher (`ulauncher-toggle`) counts as that launcher.
//! - **Exec lines and autostart.** Every word of an `exec` or `exec_always`
//!   line, cut at blanks and at `;`, `&` and `|`, counts as started, and so
//!   does the program of each autostart entry the session starts.
//! - **The user's program.** A shipped binding in force (or, for the
//!   compositor, a shipped exec line) that still runs the feature's
//!   `wm.program.*` resource (`launcher.app`, `terminal`, `settings`,
//!   `compositor`) provides the feature when the user's own resources set
//!   that resource to any program: the user chose what it runs.
//!
//! The provider names come from `data/packages.toml`. The check reads files
//! only; notifications, the polkit agent, lid handling, the session's
//! window manager and the touchpad driver belong to other checks.
//!
//! - **Package systems.** On a dpkg system the installed packages and
//!   their `Recommends` come from dpkg's status file, and the fix installs
//!   with apt. On an rpm system they come from rpm's database, a
//!   recommender is cited at the database file, and the fix installs with
//!   dnf; a root without the database has nothing to report. A rich
//!   `Recommends` names the provider where it is one choice of an `or`, an
//!   operand of `and` or `with`, the left side of `without`, or the result
//!   or `else` result of `if`/`unless`, never in a condition
//!   ([`names_package`]).

use std::cell::OnceCell;
use std::path::Path;
use std::sync::Arc;

use doctor_core::fix::{Command, Proposal, Repair};
use doctor_core::installed::{self, InstalledSet, PackageSystem};
use doctor_core::resources::Resources;
use doctor_core::rpmdb::{self, RpmPackage};
use doctor_core::rpmdep::{self, Expr};
use doctor_core::session::{Inputs, SessionModel, autostart};
use doctor_core::wm::lines::first_word;
use doctor_core::wm::{self, Binding, Config, Role as FileRole, SkipReason, Wm};
use doctor_core::xres::session as xsession;
use doctor_core::{CheckError, Context, Evidence, Finding, Session, Severity};

use super::{MissingProvider, at_stanza, is_rpm, of_package, read_status};
use crate::bar;
use crate::compositor_exec::{INIT as COMPOSITOR_INIT, exec_programs};
use crate::data::{self, Feature};
use crate::packager::Packager;
use crate::wm::{Facts, is_none_key, session_name};

/// Bars an exec line or an autostart entry may start instead of a
/// `bar {}` block.
const BARS: [&str; 6] = ["waybar", "polybar", "yambar", "lemonbar", "eww", "ironbar"];

/// Launchers that count with any arguments.
const LAUNCHERS: [&str; 9] = [
    "fuzzel",
    "tofi-drun",
    "tofi-run",
    "bemenu-run",
    "dmenu_run",
    "j4-dmenu-desktop",
    "ulauncher",
    "albert",
    "walker",
];

/// Terminals.
const TERMINALS: [&str; 25] = [
    "x-terminal-emulator",
    "xdg-terminal-exec",
    "foot",
    "footclient",
    "alacritty",
    "kitty",
    "wezterm",
    "ghostty",
    "gnome-terminal",
    "ptyxis",
    "kgx",
    "konsole",
    "xfce4-terminal",
    "mate-terminal",
    "lxterminal",
    "qterminal",
    "terminator",
    "tilix",
    "terminology",
    "sakura",
    "xterm",
    "uxterm",
    "urxvt",
    "urxvtc",
    "st",
];

/// The settings applications; the settings keys are looked for only while
/// one of them is installed.
const SETTINGS_APPS: [&str; 2] = ["regolith-control-center", "gnome-control-center"];

/// Regolith's own settings application.
const REGOLITH_SETTINGS: &str = "regolith-control-center";

/// Compositors an exec line or an autostart entry may start.
const COMPOSITORS: [&str; 3] = ["picom", "compton", "xcompmgr"];

/// The compositor package that provides by running nothing.
const NO_COMPOSITOR: &str = "regolith-compositor-none";

/// The resource naming the session's terminal.
const TERMINAL_RESOURCE: &str = "wm.program.terminal";

/// The resources naming the program a shipped binding or exec line runs
/// for a feature.
const LAUNCHER_RESOURCE: &str = "wm.program.launcher.app";
const SETTINGS_RESOURCE: &str = "wm.program.settings";
const COMPOSITOR_RESOURCE: &str = "wm.program.compositor";

/// The block name of the X11 bar's clock.
const CLOCK_BLOCK: &str = "time";

/// One feature looked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Bar,
    Launcher,
    Terminal,
    Settings,
    Compositor,
    Clock,
}

impl Role {
    const ALL: [Role; 6] = [
        Role::Bar,
        Role::Launcher,
        Role::Terminal,
        Role::Settings,
        Role::Compositor,
        Role::Clock,
    ];

    /// The role's word, the note of the first evidence entry.
    fn word(self) -> &'static str {
        match self {
            Role::Bar => "bar",
            Role::Launcher => "launcher",
            Role::Terminal => "terminal",
            Role::Settings => "settings",
            Role::Compositor => "compositor",
            Role::Clock => "clock",
        }
    }

    /// What the user misses, for the message.
    fn missing(self) -> &'static str {
        match self {
            Role::Bar => "no bar",
            Role::Launcher => "no key that opens the application launcher",
            Role::Terminal => "no key that opens a terminal",
            Role::Settings => "no keys that open the settings application",
            Role::Compositor => "no compositor (shadows and transparency are drawn solid)",
            Role::Clock => "no clock in the bar",
        }
    }

    fn severity(self) -> Severity {
        match self {
            Role::Clock => Severity::Info,
            _ => Severity::Warning,
        }
    }

    fn feature(self) -> &'static Feature {
        let features = &data::packages().features;
        match self {
            Role::Bar => &features.bar,
            Role::Launcher => &features.launcher,
            Role::Terminal => &features.terminal,
            Role::Settings => &features.settings,
            Role::Compositor => &features.compositor,
            Role::Clock => &features.clock,
        }
    }
}

/// A program a binding runs, with its arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Run {
    program: String,
    args: Vec<String>,
}

pub(super) fn run(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    Ok(fixes(cx)?.into_iter().map(|p| p.finding).collect())
}

/// Every finding with its manual item: the install command and its undo
/// when the provider is not installed, nothing otherwise.
pub(super) fn fixes(cx: &Context) -> Result<Vec<Proposal>, CheckError> {
    let rpm = if is_rpm(cx)? {
        match rpm_database(cx)? {
            Some(database) => Some(database),
            None => return Ok(Vec::new()),
        }
    } else {
        None
    };
    let facts = Facts::gather(cx);
    if facts.configs.is_empty() {
        return Ok(Vec::new());
    }
    let packages = match rpm {
        Some(_) => Vec::new(),
        None => read_status(cx)?,
    };
    let set = InstalledSet::new(&packages);
    let installed = |name: &str| match &rpm {
        Some((_, rpms)) => rpms.iter().any(|p| p.name == name),
        None => set.packages().iter().any(|p| p.name() == name),
    };
    let packager = Packager(match rpm {
        Some(_) => PackageSystem::Rpm,
        None => PackageSystem::Dpkg,
    });
    let home = cx
        .home
        .as_deref()
        .and_then(Path::to_str)
        .map(|h| h.trim_end_matches('/').to_owned());
    let autostart = OnceCell::new();
    let started_by = |session: Session| -> Result<Vec<String>, CheckError> {
        if autostart.get().is_none() {
            let _ = autostart.set(started_programs(cx)?);
        }
        let all: &Vec<(Session, Vec<String>)> = autostart.get().expect("just set");
        Ok(all
            .iter()
            .filter(|(s, _)| *s == session)
            .flat_map(|(_, programs)| programs.iter().cloned())
            .collect())
    };
    let mut proposals = Vec::new();
    for config in facts.configs.iter().filter(|c| builds_on_regolith(c)) {
        let session = config.session;
        let wm = Wm::of(session);
        let bindings = in_force(config);
        let runs: Vec<Run> = bindings
            .iter()
            .flat_map(|b| binding_runs(&b.command))
            .collect();
        let chosen = |key: &str| user_chose(&facts, config, &bindings, key);
        let words: Vec<String> = config
            .execs
            .iter()
            .flat_map(|e| exec_words(&e.command))
            .collect();
        let starts = |names: &[&str]| -> Result<bool, CheckError> {
            if words.iter().any(|w| names.iter().any(|n| is_program(w, n))) {
                return Ok(true);
            }
            Ok(started_by(session)?
                .iter()
                .any(|p| names.iter().any(|n| is_program(p, n))))
        };
        for role in Role::ALL {
            let feature = role.feature();
            let Some(mut provider) = (match wm {
                Wm::I3 => feature.i3.clone(),
                Wm::Sway => feature.sway.clone(),
            }) else {
                continue;
            };
            let provided = match role {
                Role::Bar => !config.bars.is_empty() || starts(&BARS)?,
                Role::Launcher => runs.iter().any(is_launcher) || chosen(LAUNCHER_RESOURCE),
                Role::Terminal => {
                    runs.iter().any(|r| TERMINALS.contains(&r.program.as_str()))
                        || chosen(TERMINAL_RESOURCE)
                        || {
                            let own = user_terminal(cx, &facts, session);
                            own.is_some_and(|own| runs.iter().any(|r| r.program == own))
                        }
                }
                Role::Settings => {
                    if !SETTINGS_APPS.iter().any(|app| installed(app)) {
                        continue;
                    }
                    if !installed(REGOLITH_SETTINGS) {
                        let gnome = match wm {
                            Wm::I3 => feature.gnome_i3.clone(),
                            Wm::Sway => feature.gnome_sway.clone(),
                        };
                        provider = gnome.unwrap_or(provider);
                    }
                    runs.iter()
                        .any(|r| SETTINGS_APPS.contains(&r.program.as_str()))
                        || chosen(SETTINGS_RESOURCE)
                }
                Role::Compositor => {
                    let programs: Vec<_> = config
                        .execs
                        .iter()
                        .flat_map(|exec| exec_programs(&exec.command))
                        .map(|(program, _)| program)
                        .collect();
                    let init_word = programs.iter().any(|p| is_program(p, COMPOSITOR_INIT));
                    let init_exists = cx.fs.canonical(COMPOSITOR_INIT)?.is_some();
                    if init_word && !init_exists {
                        if let Some(init) = &feature.init {
                            provider = init.clone();
                        }
                    }
                    installed(NO_COMPOSITOR)
                        || chosen(COMPOSITOR_RESOURCE)
                        || (init_word && init_exists)
                        || programs
                            .iter()
                            .any(|p| COMPOSITORS.iter().any(|name| is_program(p, name)))
                        || started_by(session)?
                            .iter()
                            .any(|p| COMPOSITORS.iter().any(|name| is_program(p, name)))
                }
                Role::Clock => {
                    let resources = Resources::load(&cx.fs, home.as_deref())?;
                    let Some(model) = bar::i3_bar(&cx.fs, &resources, home.as_deref())? else {
                        continue;
                    };
                    let shipped_read = model.bar.read.contains(&model.bar.package_dir);
                    if !shipped_read {
                        continue;
                    }
                    model.bar.blocks.iter().any(|b| b.name == CLOCK_BLOCK)
                }
            };
            if provided {
                continue;
            }
            let provider_installed = installed(&provider);
            let mut evidence = vec![Evidence {
                package: Some(provider.clone()),
                note: Some(role.word().to_owned()),
                ..Evidence::default()
            }];
            if provider_installed {
                evidence.extend(held_back(config, feature));
            }
            match &rpm {
                Some((database, rpms)) => {
                    evidence.extend(rpm_recommenders(database, rpms, &provider));
                }
                None => evidence.extend(recommenders(&set, &provider)),
            }
            proposals.push(proposal(
                role,
                session,
                &provider,
                provider_installed,
                packager,
                evidence,
            ));
        }
    }
    Ok(proposals)
}

type RpmDatabase = (&'static str, Arc<Vec<RpmPackage>>);

/// rpm's database: the path it was found at and its packages; `None` when
/// the root has none.
fn rpm_database(cx: &Context) -> Result<Option<RpmDatabase>, CheckError> {
    let Some(path) = rpmdb::locate(&cx.fs)? else {
        return Ok(None);
    };
    Ok(installed::rpm_packages(&cx.fs)?.map(|packages| (path, packages)))
}

/// Whether a session builds on Regolith's configuration: its configuration
/// reads at least one shipped partial (a file under `/usr/share/regolith`).
/// An empty root configuration, or one that reads only the user's own
/// files, provides every feature itself or on purpose not at all.
fn builds_on_regolith(config: &Config) -> bool {
    config.files.iter().any(|f| f.kind == FileRole::Shipped)
}

/// The finding and its manual item.
fn proposal(
    role: Role,
    session: Session,
    provider: &str,
    provider_installed: bool,
    packager: Packager,
    evidence: Vec<Evidence>,
) -> Proposal {
    let name = session_name(session);
    let word = role.word();
    let (state, fix, repair) = if provider_installed {
        (
            format!(
                "{provider}, which usually provides it, is installed but provides nothing here"
            ),
            format!(
                "Bring the {word} back where {provider} would provide it: remove or fill the user file that switches its partial off or replaces it, or provide the {word} in your own partial."
            ),
            Repair::None,
        )
    } else {
        let command = packager.install(&[provider]);
        let undo = packager.remove(provider);
        (
            format!("{provider}, which usually provides it, is not installed"),
            format!(
                "Install {provider} (`{command}`; `{undo}` undoes it), or provide the {word} in your own partial."
            ),
            Repair::Command(Command {
                command,
                undo: Some(undo),
            }),
        )
    };
    let message = format!(
        "The {name} session has {} (the {word} feature): nothing in its configuration provides it, and {state}",
        role.missing()
    );
    let finding = evidence
        .into_iter()
        .fold(
            Finding::new(MissingProvider::ID, role.severity(), message),
            Finding::with_evidence,
        )
        .with_sessions(&[session])
        .with_fix(MissingProvider::FIX_CLASS, fix);
    Proposal { finding, repair }
}

/// The user files that keep a provider's partial out of the replacement
/// model: the user partial that replaces it, or the switch-off that turns
/// it off, each once, in reading order.
fn held_back(config: &Config, feature: &Feature) -> Vec<Evidence> {
    let mut out: Vec<Evidence> = Vec::new();
    for skipped in &config.skipped {
        let note = match skipped.reason {
            SkipReason::Replaced => "replaced",
            SkipReason::SwitchedOff => "switched-off",
            _ => continue,
        };
        if !feature
            .partials
            .iter()
            .any(|p| p == wm::base_name(&skipped.path))
        {
            continue;
        }
        let by = match skipped.reason {
            SkipReason::Replaced => config
                .files
                .iter()
                .find(|f| f.replaces.contains(&skipped.path))
                .map(|f| f.path.clone()),
            _ => config
                .switch_offs
                .iter()
                .find(|s| s.replaces.contains(&skipped.path))
                .map(|s| s.path.clone()),
        };
        let Some(path) = by else {
            continue;
        };
        let entry = Evidence::file(path).with_note(note);
        if !out.contains(&entry) {
            out.push(entry);
        }
    }
    out
}

/// Each installed package whose `Recommends` names the provider itself in
/// one of its alternatives, by package name: its stanza in the status
/// file. A name the provider merely provides does not count.
fn recommenders(set: &InstalledSet<'_>, provider: &str) -> Vec<Evidence> {
    let mut found: Vec<&doctor_core::dpkg::Package> = set
        .packages()
        .iter()
        .map(|p| p.stanza)
        .filter(|stanza| {
            stanza
                .relations("Recommends")
                .iter()
                .any(|group| group.iter().any(|alt| alt.name == provider))
        })
        .collect();
    found.sort_by(|a, b| a.name.cmp(&b.name).then(a.line.cmp(&b.line)));
    found.dedup_by(|a, b| a.name == b.name);
    found
        .into_iter()
        .map(|stanza| of_package(at_stanza(stanza), &stanza.name).with_note("recommends"))
        .collect()
}

/// Each installed package whose `Recommends` names the provider itself
/// ([`recommends_package`]), by name: rpm's database file, without a
/// line, once per name, in name order.
fn rpm_recommenders(database: &str, packages: &[RpmPackage], provider: &str) -> Vec<Evidence> {
    let mut names: Vec<&str> = packages
        .iter()
        .filter(|p| p.recommends.iter().any(|r| recommends_package(r, provider)))
        .map(|p| p.name.as_str())
        .collect();
    names.sort_unstable();
    names.dedup();
    names
        .into_iter()
        .map(|name| of_package(Evidence::file(database), name).with_note("recommends"))
        .collect()
}

/// Whether one `Recommends` entry, as rpm records it (a name, a path or a
/// rich expression; versions are kept apart), names the package `name`.
/// A path never does, nor does a name the package only provides.
pub(crate) fn recommends_package(entry: &str, name: &str) -> bool {
    if entry.starts_with('(') {
        return rpmdep::parse_rich(entry).is_some_and(|expr| names_package(&expr, name));
    }
    entry == name
}

/// Whether a rich expression names the package `name` as something to
/// install: a choice of `or`, either side of `and` or `with`, the left
/// side of `without`, the result or the `else` result of `if` and
/// `unless`. The condition of `if`/`unless` and the right side of
/// `without` name what decides or what must be absent, not what is
/// recommended.
fn names_package(expr: &Expr, name: &str) -> bool {
    match expr {
        Expr::Atom(atom) => atom.name == name,
        Expr::Or(a, b) | Expr::And(a, b) | Expr::With(a, b) => {
            names_package(a, name) || names_package(b, name)
        }
        Expr::Without(a, _) => names_package(a, name),
        Expr::If(result, _, otherwise) | Expr::Unless(result, _, otherwise) => {
            names_package(result, name)
                || otherwise.as_deref().is_some_and(|e| names_package(e, name))
        }
    }
}

/// The bindings of the `default` mode that keep their key and are not
/// switched off: under i3 the first of each key, under sway the last.
fn in_force(config: &Config) -> Vec<&Binding> {
    let wm = Wm::of(config.session);
    let defaults: Vec<&Binding> = config
        .bindings
        .iter()
        .filter(|b| b.mode == "default")
        .collect();
    defaults
        .iter()
        .enumerate()
        .filter(|(i, binding)| {
            !defaults.iter().enumerate().any(|(j, other)| {
                let beats = match wm {
                    Wm::I3 => j < *i,
                    Wm::Sway => j > *i,
                };
                beats && binding.same_key(other, wm)
            })
        })
        .map(|(_, binding)| *binding)
        .filter(|binding| !is_none_key(&binding.key))
        .collect()
}

/// What a binding's command runs.
fn binding_runs(command: &str) -> Vec<Run> {
    split_commands(command)
        .into_iter()
        .filter_map(|part| {
            let part = drop_criteria(part.trim())?;
            let (word, rest) = first_word(part);
            if word != "exec" {
                return None;
            }
            let words = wm::program_words(unquote_whole(rest.trim()));
            let (program, args) = without_wrappers(&words).split_first()?;
            if program.is_empty() || program.contains(['$', '`']) {
                return None;
            }
            Some(Run {
                program: wm::base_name(program).to_owned(),
                args: args.to_vec(),
            })
        })
        .collect()
}

/// A command cut at every `;` and `,` outside double quotes.
pub(crate) fn split_commands(command: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    let mut escaped = false;
    for (index, c) in command.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => quoted = !quoted,
            ';' | ',' if !quoted => {
                parts.push(&command[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(&command[start..]);
    parts
}

/// A command without its leading `[criteria]`; `None` when the criteria
/// never close.
pub(crate) fn drop_criteria(command: &str) -> Option<&str> {
    if !command.starts_with('[') {
        return Some(command);
    }
    let mut quoted = false;
    for (index, c) in command.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ']' if !quoted => return Some(command[index + 1..].trim_start()),
            _ => {}
        }
    }
    None
}

/// The text inside one pair of double quotes that holds all of it, or the
/// text itself.
pub(crate) fn unquote_whole(text: &str) -> &str {
    if text.len() >= 2 && text.starts_with('"') && text.ends_with('"') {
        let inner = &text[1..text.len() - 1];
        let mut escaped = false;
        for c in inner.chars() {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => return text,
                _ => {}
            }
        }
        return inner;
    }
    text
}

/// Every word of an exec line's command, cut at blanks and at `;`, `&`
/// and `|`, with the quotes around it removed.
fn exec_words(command: &str) -> Vec<String> {
    command
        .split(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|'))
        .map(|w| w.trim_matches(['"', '\'']))
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Whether a word starts the program `name`: the same base name, or the
/// same path when `name` is a full path.
fn is_program(word: &str, name: &str) -> bool {
    if name.starts_with('/') {
        word == name
    } else {
        wm::base_name(word) == name
    }
}

/// Whether a run opens the application launcher.
fn is_launcher(run: &Run) -> bool {
    match run.program.as_str() {
        "ilia" => matches!(ilia_page_option(&run.args), None | Some("apps")),
        "rofi" => matches!(
            last_option(&run.args, &["-show"], &[], None),
            Some("drun" | "run" | "combi")
        ),
        "wofi" => matches!(
            last_option(&run.args, &["--show", "-S"], &["--show="], None),
            Some("drun" | "run")
        ),
        // A wrapper named after its launcher (`ulauncher-toggle`) opens it.
        program => LAUNCHERS.iter().any(|name| program.starts_with(name)),
    }
}

/// The words of a command from its program on, past the wrappers that run
/// another program unchanged: `timeout` with its options and duration,
/// `env` with its options and `NAME=value` words, and `nice` with its
/// adjustment, each as often as they come.
fn without_wrappers(words: &[String]) -> &[String] {
    let mut rest = words;
    loop {
        let Some(first) = rest.first() else {
            return rest;
        };
        // Options that take the next word as their value.
        let (with_value, value_after): (&[&str], bool) = match wm::base_name(first) {
            "timeout" => (&["-s", "--signal", "-k", "--kill-after"], true),
            "env" => (&["-u", "--unset", "-C", "--chdir"], false),
            "nice" => (&["-n", "--adjustment"], false),
            _ => return rest,
        };
        let env = wm::base_name(first) == "env";
        rest = &rest[1..];
        while let Some(word) = rest
            .first()
            .filter(|w| w.starts_with('-') || (env && w.contains('=')))
        {
            let skip = if with_value.contains(&word.as_str()) {
                2
            } else {
                1
            };
            rest = &rest[skip.min(rest.len())..];
        }
        // `timeout` takes its duration before the program.
        if value_after && !rest.is_empty() {
            rest = &rest[1..];
        }
    }
}

/// Whether a shipped binding in force, or a shipped exec line, still runs
/// the program the resource `key` names, and the user's own resources (a
/// file in the home) set that resource to a program: the feature runs the
/// program the user chose, whatever it is.
fn user_chose(facts: &Facts, config: &Config, bindings: &[&Binding], key: &str) -> bool {
    let chosen = |uses: &[usize]| {
        uses.iter().any(|&index| {
            let variable = &config.variables[index];
            variable.resource.as_ref().is_some_and(|resource| {
                resource.key == key
                    && !resource.uses_default
                    && resource
                        .source
                        .as_ref()
                        .is_some_and(|source| facts.world.in_home(&source.path))
            }) && !variable.value.trim().is_empty()
        })
    };
    let shipped = |file: usize| config.files[file].kind == FileRole::Shipped;
    bindings
        .iter()
        .any(|binding| shipped(binding.file) && chosen(&binding.uses))
        || config.execs.iter().any(|exec| {
            shipped(exec.file)
                && config
                    .statements
                    .iter()
                    .find(|s| s.file == exec.file && s.line == exec.line)
                    .is_some_and(|statement| chosen(&statement.uses))
        })
}

fn ilia_page_option(args: &[String]) -> Option<&str> {
    last_option(args, &["-p", "--page"], &["--page="], Some("-p"))
}

#[cfg(test)]
mod ilia_option_tests {
    use super::ilia_page_option;

    #[test]
    fn ilia_uses_the_last_page_option() {
        for (args, expected) in [
            ("", None),
            ("-a", None),
            ("-p audio", Some("audio")),
            ("--page audio", Some("audio")),
            ("--page=audio", Some("audio")),
            ("-paudio", Some("audio")),
            ("--page=audio -ppower --page Bluetooth", Some("Bluetooth")),
            ("-paudio -p", Some("")),
        ] {
            let args = args
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            assert_eq!(ilia_page_option(&args), expected);
        }
    }
}

/// Named ilia pages opened by a binding in force and the binding/resource
/// lines that give it that command.
pub(crate) fn bound_ilia_pages(config: &Config) -> Vec<(String, Vec<Evidence>)> {
    let mut pages = Vec::new();
    for binding in in_force(config) {
        let mut evidence = vec![Evidence::file(&binding.origin.path).at_line(binding.origin.line)];
        for variable in binding.uses.iter().map(|&index| &config.variables[index]) {
            if let Some(resource) = &variable.resource {
                let source = resource.source.as_ref().unwrap_or(&variable.origin);
                evidence.push(
                    Evidence::file(&source.path)
                        .at_line(source.line)
                        .with_note(format!("Effective {} resource", resource.key)),
                );
            }
        }
        for run in binding_runs(&binding.command) {
            if run.program == "ilia"
                && !run
                    .args
                    .iter()
                    .any(|arg| matches!(arg.as_str(), "-a" | "--apps"))
            {
                if let Some(page) = ilia_page_option(&run.args).filter(|page| !page.is_empty()) {
                    pages.push((page.to_ascii_lowercase(), evidence.clone()));
                }
            }
        }
    }
    pages
}

/// The value of the last of an option's spellings: `separate` take the next
/// argument, `joined` carry the value after them, and `attached` (`-pVALUE`)
/// carries it right after the option. An option at the end without its
/// value gives an empty value.
fn last_option<'a>(
    args: &'a [String],
    separate: &[&str],
    joined: &[&str],
    attached: Option<&str>,
) -> Option<&'a str> {
    let mut value = None;
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        if separate.contains(&arg) {
            value = Some(args.get(index + 1).map_or("", String::as_str));
            index += 2;
            continue;
        }
        if let Some(rest) = joined.iter().find_map(|j| arg.strip_prefix(j)) {
            value = Some(rest);
        } else if let Some(rest) = attached
            .filter(|_| !arg.starts_with("--"))
            .and_then(|a| arg.strip_prefix(a))
            .filter(|rest| !rest.is_empty())
        {
            value = Some(rest);
        }
        index += 1;
    }
    value
}

/// The program of the session's terminal resource when the user's own
/// resources set it.
fn user_terminal(cx: &Context, facts: &Facts, session: Session) -> Option<String> {
    let home = facts.world.home()?;
    let resolved = xsession::resolve(&cx.fs, Some(home), session);
    let entry = resolved.lookup(TERMINAL_RESOURCE.as_bytes())?;
    if !home.contains(&entry.definition.path) {
        return None;
    }
    let value = String::from_utf8_lossy(&entry.definition.value);
    let program = wm::program(&value);
    (!program.is_empty() && !program.contains(['$', '`'])).then_some(program)
}

/// The base names of the programs each session's autostart starts.
fn started_programs(cx: &Context) -> Result<Vec<(Session, Vec<String>)>, CheckError> {
    let inputs = Inputs::read(cx)?;
    let mut out = Vec::new();
    for model in SessionModel::all(&inputs)? {
        let programs = autostart::evaluate(&inputs, &model)?
            .iter()
            .filter(|item| item.started())
            .filter_map(|item| item.winner.as_ref()?.program())
            .map(|program| wm::base_name(&program).to_owned())
            .collect();
        out.push((model.spec.session, programs));
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
