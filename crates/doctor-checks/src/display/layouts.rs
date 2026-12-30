//! DISP-008, DISP-009 and DISP-010: the layout sources that compete with
//! the kanshi Regolith starts itself in the sway session.
//!
//! All three speak only when Regolith starts kanshi: DISP-001's run gate
//! is met and the user unit `regolith-init-kanshi.service` is a real unit
//! file where the user manager looks for it first.
//!
//! - DISP-008: error, an `exec`/`exec_always` line of a file sway loads,
//!   or an autostart entry started in the sway session, whose program is
//!   `kanshi`; warning, kanshi's default configuration file
//!   (`$XDG_CONFIG_HOME/kanshi/config`) exists and is none of the files
//!   Regolith's configuration makes kanshi read.
//! - DISP-009 (no refusal): warning, a profile that an earlier profile
//!   shadows, judged on the outputs in the order kanshi stores them.
//! - DISP-010 (no refusal, the reload hook in place): warning, a user
//!   `output NAME …` line setting a parameter that a profile output for
//!   NAME sets too.

use doctor_core::dpkg::filter::has_wildcard;
use doctor_core::fix::Proposal;
use doctor_core::kanshi::{Kanshi, KanshiVersion, Profile, ProfileOutput, Setting};
use doctor_core::session::desktop::unescape;
use doctor_core::session::env::{Scope, Value};
use doctor_core::session::{Inputs, SessionModel, Spec, autostart, dir_list, join};
use doctor_core::wm::lines::{split_args, strip_quotes};
use doctor_core::wm::partials;
use doctor_core::wm::{self, Config, ExecKind, Role, World};
use doctor_core::{CheckError, FileKind, FixClass, FsError, RootFs, Session, Severity};

use super::{KanshiLaunches, KanshiShadowed, Setup, SwayOutputOverridden};
use crate::desktop::{Desktop, at, finding};
use crate::power::units::{self, Unit};

const SWAY: &[Session] = &[Session::Sway];

/// The unit Regolith starts kanshi with.
pub(super) const KANSHI_UNIT: &str = "regolith-init-kanshi.service";

/// The shipped sway partial whose `exec_always` line reloads kanshi.
pub(super) const RELOAD_HOOK: &str = "/usr/share/regolith/sway/config.d/81_gsd_integrations";

/// kanshi's own configuration file, inside `$XDG_CONFIG_HOME`.
const DEFAULT_CONFIG: &str = "kanshi/config";

/// The setup of the sway session's kanshi when DISP-001's run gate is met
/// and Regolith's kanshi unit is a real unit file.
fn gated(desktop: &Desktop<'_>) -> Result<Option<Setup>, CheckError> {
    let Some(setup) = Setup::of(desktop)? else {
        return Ok(None);
    };
    let unit = units::find(&desktop.cx.fs, Some(&setup.home), KANSHI_UNIT)?;
    Ok(matches!(unit, Unit::Real { .. }).then_some(setup))
}

/// `$XDG_CONFIG_HOME` as the session model has it in a scope of the
/// session: its first absolute entry, else `~/.config`; `None` when a line
/// the model cannot follow sets it, or when there is no home to fall back
/// on.
pub(super) fn config_home(
    model: &SessionModel,
    scope: Scope,
    home: Option<&str>,
) -> Option<String> {
    let default = || home.map(|home| join(home, ".config"));
    match model
        .env
        .scope(scope)
        .get("XDG_CONFIG_HOME")
        .map(|v| &v.value)
    {
        Some(Value::Unknown) => None,
        Some(Value::Set(text)) => dir_list(text).into_iter().next().or_else(default),
        None => default(),
    }
}

/// The model of an installed session.
pub(super) fn session_model(
    inputs: &Inputs,
    session: Session,
) -> Result<Option<SessionModel>, FsError> {
    match Spec::of(session) {
        Some(spec) => Ok(Some(SessionModel::build(inputs, spec)?)),
        None => Ok(None),
    }
}

/// Where a path leads once every link is followed; `None` when it leads
/// nowhere (a dangling link, or links that never settle).
fn resolved(fs: &RootFs, path: &str) -> Result<Option<std::path::PathBuf>, FsError> {
    match fs.canonical(path) {
        Ok(real) => Ok(real),
        Err(FsError::TooManyLinks(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// DISP-008: a second kanshi, and kanshi's own file nobody reads.
pub(super) fn launches(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    let Some(setup) = gated(desktop)? else {
        return Ok(Vec::new());
    };
    let fs = &desktop.cx.fs;
    let mut out = Vec::new();
    let second = |what: &str, always: bool, evidence| {
        let tail = if always {
            "; every sway reload starts one more"
        } else {
            ""
        };
        Proposal::manual(finding(
            KanshiLaunches::ID,
            Severity::Error,
            FixClass::ReportOnly,
            SWAY,
            format!(
                "a second kanshi is launched next to Regolith's: {what} starts kanshi, which Regolith already starts through {KANSHI_UNIT}, and kanshi has no single-instance guard{tail}"
            ),
            vec![evidence],
            "Drop this launch: Regolith starts kanshi itself through regolith-init-kanshi.service, and two kanshi instances compete for the same outputs.",
        ))
    };

    let world = World::read(fs, Some(&setup.home));
    let config = world.config(fs, Session::Sway);
    for exec in config.execs.iter().filter(|e| e.program == "kanshi") {
        let note = match exec.kind {
            ExecKind::Exec => format!("exec {}", exec.command),
            ExecKind::ExecAlways => format!("exec_always {}", exec.command),
        };
        out.push(second(
            "this line",
            exec.kind == ExecKind::ExecAlways,
            at(&exec.origin.path, Some(exec.origin.line), note),
        ));
    }

    let inputs = Inputs::read(desktop.cx)?;
    let Some(model) = session_model(&inputs, Session::Sway)? else {
        return Ok(out);
    };
    for item in autostart::evaluate(&inputs, &model)? {
        let Some(entry) = item.winner.as_ref().filter(|_| item.started()) else {
            continue;
        };
        let Some(exec) = entry.keys.get("Exec") else {
            continue;
        };
        if wm::program(&unescape(&exec.value)) != "kanshi" {
            continue;
        }
        let name = entry.keys.string("Name").unwrap_or_else(|| item.id.clone());
        out.push(second(
            &format!("autostart entry \"{name}\""),
            false,
            at(&entry.path, Some(exec.line), format!("Exec={}", exec.value)),
        ));
    }

    // kanshi's own file, as a kanshi started without `-c` from the sway
    // configuration finds it: in the window manager's environment.
    if let Some(dir) = config_home(&model, Scope::WindowManager, Some(&setup.home)) {
        let default = join(&dir, DEFAULT_CONFIG);
        let regular = match fs.kind(&default) {
            Ok(kind) => kind == FileKind::File,
            Err(FsError::TooManyLinks(_)) => false,
            Err(e) => return Err(e.into()),
        };
        if regular {
            let real = resolved(fs, &default)?;
            let kanshi = setup.read_installed(fs)?;
            let mut read = false;
            for file in kanshi.iter().flat_map(|k| k.files.iter()) {
                if real.is_some() && resolved(fs, file)? == real {
                    read = true;
                    break;
                }
            }
            if !read {
                out.push(Proposal::manual(finding(
                    KanshiLaunches::ID,
                    Severity::Warning,
                    FixClass::ReportOnly,
                    SWAY,
                    format!(
                        "kanshi's own configuration file {default} is never read: Regolith's kanshi reads {} and its includes only, so the profiles in {default} do nothing",
                        setup.config
                    ),
                    vec![
                        at(&default, None, "kanshi's own configuration file"),
                        at(&setup.config, None, "the configuration Regolith's kanshi reads"),
                    ],
                    format!(
                        "Move the profiles into {}/profiles/, the folder Regolith's configuration includes, or include {default} from {}.",
                        setup.folder, setup.config
                    ),
                )));
            }
        }
    }
    Ok(out)
}

/// A profile output in the order kanshi stores it, its criterion with
/// `$alias` resolved.
#[derive(Debug, Clone)]
struct Stored<'k> {
    output: &'k ProfileOutput,
    criterion: String,
}

impl Stored<'_> {
    fn star(&self) -> bool {
        self.criterion == "*"
    }
}

/// How the installed kanshi reads and matches profiles.
#[derive(Debug, Clone, Copy)]
struct Rules {
    level: KanshiVersion,
}

impl Rules {
    /// Whether criteria are `fnmatch(3)` patterns (1.8 and later).
    fn globs(self) -> bool {
        self.level >= KanshiVersion::V1_8
    }

    /// Whether a resolved criterion is glob-bearing, as DISP-007 sees it:
    /// only from 1.8, and never the standalone `*`.
    fn glob(self, criterion: &str) -> bool {
        self.globs() && criterion != "*" && has_wildcard(criterion)
    }

    /// The outputs of `profile` in the order kanshi stores them, aliases
    /// resolved against the global outputs (from 1.7).
    fn stored<'k>(self, kanshi: &'k Kanshi, profile: &'k Profile) -> Vec<Stored<'k>> {
        let resolve = |output: &'k ProfileOutput| {
            let token = &output.criterion;
            let target = (self.level >= KanshiVersion::V1_7 && token.starts_with('$'))
                .then(|| {
                    kanshi
                        .globals
                        .iter()
                        .find(|g| g.alias.as_deref() == Some(token.as_str()))
                })
                .flatten();
            Stored {
                output,
                criterion: target.map_or_else(|| token.clone(), |g| g.name.clone()),
            }
        };
        let outputs = &profile.outputs;
        // The group of each output is decided on the token as written.
        let mut order: Vec<&ProfileOutput> = Vec::new();
        if self.level >= KanshiVersion::V1_9 {
            let star = |o: &ProfileOutput| o.criterion.contains('*');
            order.extend(outputs.iter().filter(|o| !o.flexible && !star(o)));
            order.extend(outputs.iter().filter(|o| !o.flexible && star(o)));
            order.extend(outputs.iter().filter(|o| o.flexible && !star(o)));
            order.extend(outputs.iter().filter(|o| o.flexible && star(o)));
        } else {
            let lone = |o: &ProfileOutput| o.criterion == "*";
            order.extend(outputs.iter().rev().filter(|o| !lone(o)));
            order.extend(outputs.iter().filter(|o| lone(o)));
        }
        order.into_iter().map(resolve).collect()
    }
}

/// Whether the fixed outputs `q` of profile Q stand position by position
/// for the outputs `p` (equal text, or Q's standalone `*`), and no `*` of
/// Q that stands for another criterion could take a head a later fixed
/// output of Q needs. Q's flexible outputs follow its fixed ones and may
/// claim no head, so they never starve.
fn positional(q: &[Stored<'_>], p: &[Stored<'_>]) -> bool {
    q.iter().zip(p).enumerate().all(|(k, (qs, ps))| {
        if qs.criterion == ps.criterion {
            return true;
        }
        qs.star() && q[k + 1..].iter().all(Stored::star)
    })
}

/// Whether the earlier profile `q` matches every monitor set the later
/// profile `p` matches, by what the stored order proves.
fn shadows(q: &[Stored<'_>], p: &[Stored<'_>]) -> bool {
    let fixed = |s: &[Stored<'_>]| -> usize { s.iter().filter(|e| !e.output.flexible).count() };
    let (qn, pn) = (fixed(q), fixed(p));
    let (q_flexible, p_flexible) = (qn < q.len(), pn < p.len());
    let (qf, pf) = (&q[..qn], &p[..pn]);
    if !q_flexible {
        return !p_flexible && qn == pn && positional(qf, pf);
    }
    if q[qn..].iter().any(Stored::star) {
        return qn <= pn && positional(qf, &pf[..qn]);
    }
    !p_flexible && qn == pn && positional(qf, pf)
}

/// The profiles of a configuration kanshi accepts, and which earlier
/// profile shadows each shadowed one.
struct Analysis<'k> {
    rules: Rules,
    kanshi: &'k Kanshi,
    /// For each profile, the index of the earliest profile shadowing it.
    shadowed_by: Vec<Option<usize>>,
}

impl<'k> Analysis<'k> {
    fn new(kanshi: &'k Kanshi, level: KanshiVersion) -> Analysis<'k> {
        let rules = Rules { level };
        let stored: Vec<Option<Vec<Stored<'k>>>> = kanshi
            .profiles
            .iter()
            .map(|profile| {
                let outputs = rules.stored(kanshi, profile);
                let judged =
                    !outputs.is_empty() && !outputs.iter().any(|s| rules.glob(&s.criterion));
                judged.then_some(outputs)
            })
            .collect();
        let shadowed_by = (0..stored.len())
            .map(|j| {
                let p = stored[j].as_ref()?;
                (0..j).find(|&i| stored[i].as_ref().is_some_and(|q| shadows(q, p)))
            })
            .collect();
        Analysis {
            rules,
            kanshi,
            shadowed_by,
        }
    }
}

/// The configuration the installed kanshi reads, with its release line,
/// when it reads one and accepts it.
fn accepted(
    desktop: &Desktop<'_>,
    setup: &Setup,
) -> Result<Option<(Kanshi, KanshiVersion)>, CheckError> {
    let (level, _) = setup.installed.reading();
    Ok(setup
        .read_installed(&desktop.cx.fs)?
        .filter(|kanshi| !kanshi.refused())
        .map(|kanshi| (kanshi, level)))
}

/// DISP-009: profiles an earlier profile shadows.
pub(super) fn shadowed(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    let Some(setup) = gated(desktop)? else {
        return Ok(Vec::new());
    };
    let Some((kanshi, level)) = accepted(desktop, &setup)? else {
        return Ok(Vec::new());
    };
    let analysis = Analysis::new(&kanshi, level);
    let mut out = Vec::new();
    for (j, by) in analysis.shadowed_by.iter().enumerate() {
        let Some(i) = *by else { continue };
        let (p, q) = (&kanshi.profiles[j], &kanshi.profiles[i]);
        out.push(Proposal::manual(finding(
            KanshiShadowed::ID,
            Severity::Warning,
            FixClass::ReportOnly,
            SWAY,
            format!(
                "kanshi profile {} is never picked by kanshi's automatic matching: the earlier profile {} matches every monitor set it matches, and kanshi applies the first matching profile",
                p.name, q.name
            ),
            vec![
                at(&p.path, Some(p.line), format!("profile {}", p.name)),
                at(&q.path, Some(q.line), format!("profile {}, read earlier", q.name)),
            ],
            format!(
                "Remove or rename the profile file holding {} so that the saved profile {} comes first; regolith-displayd names the files it writes so that profiles naming monitors by description sort last, and an upgrade can leave old-named files next to new ones.",
                q.name, p.name
            ),
        )));
    }
    Ok(out)
}

/// A layout parameter, as both sway and kanshi name it in messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Parameter {
    Mode,
    Position,
    Scale,
    Transform,
    AdaptiveSync,
    OnOff,
    ColorProfile,
}

impl Parameter {
    fn name(self) -> &'static str {
        match self {
            Parameter::Mode => "mode",
            Parameter::Position => "position",
            Parameter::Scale => "scale",
            Parameter::Transform => "transform",
            Parameter::AdaptiveSync => "adaptive_sync",
            Parameter::OnOff => "on/off",
            Parameter::ColorProfile => "color_profile",
        }
    }

    /// The parameter a kanshi layout directive sets (`enable` and
    /// `disable` aside).
    fn of_layout(setting: Setting) -> Option<Parameter> {
        match setting {
            Setting::Mode => Some(Parameter::Mode),
            Setting::Position => Some(Parameter::Position),
            Setting::Scale => Some(Parameter::Scale),
            Setting::Transform => Some(Parameter::Transform),
            Setting::AdaptiveSync => Some(Parameter::AdaptiveSync),
            Setting::Enable | Setting::Disable => None,
        }
    }
}

/// What a profile output sets for DISP-010: with `enable` last of its
/// state directives, the on/off state and every layout directive it
/// carries; with `disable` last, the on/off state alone; without either,
/// nothing.
pub(crate) fn sets(output: &ProfileOutput) -> Vec<Parameter> {
    let last = output
        .settings
        .iter()
        .rev()
        .find(|s| matches!(s, Setting::Enable | Setting::Disable));
    match last {
        Some(Setting::Enable) => std::iter::once(Parameter::OnOff)
            .chain(
                output
                    .settings
                    .iter()
                    .filter_map(|s| Parameter::of_layout(*s)),
            )
            .collect(),
        Some(_) => vec![Parameter::OnOff],
        None => Vec::new(),
    }
}

/// The parameters sway output subcommands set, in order, each once: the
/// words after `output NAME`, or the lines of its block.
#[cfg(test)]
fn sway_parameters(words: &[String], found: &mut Vec<Parameter>) {
    parse_sway_parameters(words, found, false, |_| {});
}

/// The subcommands of the words after `output NAME` (or of a line of its
/// block), as the parameter readers step through them: for each, its
/// index in `words` and how many of the following words it takes (which
/// may run past the end). A word no reader knows takes none, so the next
/// word is read as a subcommand again.
pub(crate) fn sway_subcommands<S: AsRef<str>>(words: &[S], monitor: bool) -> Vec<(usize, usize)> {
    let mut steps = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let word = words[i].as_ref().to_ascii_lowercase();
        let rest = &words[i + 1..];
        let at = |k: usize| rest.get(k).map(AsRef::as_ref);
        let taken = match word.as_str() {
            "color_profile" if monitor => 1 + usize::from(at(0) == Some("icc")),
            "mode" | "resolution" | "res" => {
                let custom = usize::from(at(0) == Some("--custom"));
                match at(custom) {
                    Some(size) if size.contains('x') => custom + 1,
                    Some(_) => custom + 2,
                    None => custom,
                }
            }
            "position" | "pos" => {
                if at(0).is_some_and(|w| w.contains(',')) {
                    1
                } else {
                    2
                }
            }
            "transform" => 1 + usize::from(matches!(at(1), Some("clockwise" | "anticlockwise"))),
            "enable" | "disable" => 0,
            "bg" | "background" => match at(1) {
                Some("solid_color") => 2,
                _ => 2 + usize::from(at(2).is_some_and(|w| w.starts_with('#'))),
            },
            "scale" | "adaptive_sync" | "scale_filter" | "subpixel" | "dpms" | "power"
            | "max_render_time" | "render_bit_depth" | "allow_tearing" | "hdr" => 1,
            _ => 0,
        };
        steps.push((i, taken));
        i += 1 + taken;
    }
    steps
}

/// The index of the `split` subcommand among the words after
/// `output NAME`, when the statement has one; the words after it are the
/// split's.
pub(crate) fn split_index<S: AsRef<str>>(words: &[S]) -> Option<usize> {
    sway_subcommands(words, false)
        .into_iter()
        .map(|(i, _)| i)
        .find(|&i| words[i].as_ref().eq_ignore_ascii_case("split"))
}

fn parse_sway_parameters(
    words: &[String],
    found: &mut Vec<Parameter>,
    monitor: bool,
    mut scale: impl FnMut(&str),
) {
    let mut add = |parameter: Parameter| {
        if !found.contains(&parameter) {
            found.push(parameter);
        }
    };
    for (i, _) in sway_subcommands(words, monitor) {
        match words[i].to_ascii_lowercase().as_str() {
            "color_profile" if monitor => add(Parameter::ColorProfile),
            "mode" | "resolution" | "res" => add(Parameter::Mode),
            "position" | "pos" => add(Parameter::Position),
            "scale" => {
                add(Parameter::Scale);
                if let Some(value) = words.get(i + 1) {
                    scale(value);
                }
            }
            "transform" => add(Parameter::Transform),
            "adaptive_sync" => add(Parameter::AdaptiveSync),
            "enable" | "disable" => add(Parameter::OnOff),
            _ => {}
        }
    }
}

/// The monitor parameters set by a sway output statement or its block line.
pub(crate) fn monitor_parameters(words: &[String]) -> Vec<Parameter> {
    let mut found = Vec::new();
    parse_sway_parameters(words, &mut found, true, |_| {});
    found
}

/// A user `output NAME …` line of the sway session, with the parameters
/// it sets.
pub(crate) struct SwayLine {
    /// The file.
    pub path: String,
    /// The line of the statement (of the block's opening line).
    pub line: u32,
    /// The output name, quotes removed.
    pub name: String,
    /// The parameters it sets, in order, each once.
    pub parameters: Vec<Parameter>,
    /// Its scale values as written, inline then in its block.
    pub scales: Vec<String>,
}

/// Whether a file of `config` lives in the home.
fn user_file(config: &Config, file: usize) -> bool {
    let file = &config.files[file];
    file.kind == Role::User
        || (file.kind == Role::Root && config.root.as_ref().is_some_and(|r| r.user))
}

/// The `output` lines of the user's sway files, one-line and block forms.
pub(crate) fn sway_lines(config: &Config) -> Vec<SwayLine> {
    let mut lines: Vec<SwayLine> = Vec::new();
    // The block being read: its index in `lines`.
    let mut block: Option<usize> = None;
    for statement in &config.statements {
        let words: Vec<String> = split_args(&statement.text)
            .iter()
            .map(|w| strip_quotes(w).to_owned())
            .collect();
        if statement.in_block {
            if let Some(index) = block {
                let line = &mut lines[index];
                parse_sway_parameters(&words, &mut line.parameters, false, |value| {
                    line.scales.push(value.to_owned());
                });
            }
            continue;
        }
        block = None;
        if statement.keyword != "output" || !user_file(config, statement.file) {
            continue;
        }
        let Some(name) = words.get(1) else {
            continue;
        };
        let origin = config.origin(statement.file, statement.line);
        let mut parameters = Vec::new();
        let mut scales = Vec::new();
        let mut rest = &words[2..];
        if statement.opens {
            rest = rest.strip_suffix(&["{".to_owned()]).unwrap_or(rest);
            block = Some(lines.len());
        }
        parse_sway_parameters(rest, &mut parameters, false, |value| {
            scales.push(value.to_owned());
        });
        lines.push(SwayLine {
            path: origin.path,
            line: origin.line,
            name: name.clone(),
            parameters,
            scales,
        });
    }
    lines
}

/// Scale values on user output directives, including block settings.
pub(crate) fn sway_scales(config: &Config) -> impl Iterator<Item = String> {
    sway_lines(config).into_iter().flat_map(|line| line.scales)
}

/// Whether the shipped reload hook is loaded and no user partial of its
/// name replaces or switches it off.
fn hook_in_place(world: &World, fs: &RootFs, config: &Config) -> bool {
    let loaded = config
        .files
        .iter()
        .any(|f| f.kind == Role::Shipped && (f.path == RELOAD_HOOK || f.entry == RELOAD_HOOK));
    if !loaded {
        return false;
    }
    let selection = partials::select(fs, &world.folders(wm::Wm::Sway));
    selection.in_force.iter().any(|f| f.path == RELOAD_HOOK)
}

/// The kanshi profile outputs DISP-010 holds against the sway
/// configuration, with that configuration.
pub(crate) struct Candidates {
    /// The sway session's configuration.
    pub config: Config,
    /// The profile outputs that count, in reading order, each with its
    /// criterion (`$alias` resolved).
    pub outputs: Vec<(String, ProfileOutput)>,
}

impl Candidates {
    /// The candidates whose criterion is exactly `name` and which set the
    /// output's mode, as DISP-010 reads what a profile output sets.
    pub(crate) fn setting_mode<'c>(&'c self, name: &str) -> Vec<&'c ProfileOutput> {
        self.outputs
            .iter()
            .filter(|(criterion, output)| {
                criterion == name && sets(output).contains(&Parameter::Mode)
            })
            .map(|(_, output)| output)
            .collect()
    }
}

/// DISP-010's view of the session's kanshi: its run gate (DISP-001's
/// gate, Regolith's kanshi unit a real unit file, the shipped reload hook
/// in force, a configuration the installed kanshi accepts), then the
/// fixed entries of profiles nothing shadows whose criterion is neither
/// the standalone `*` nor glob-bearing nor a global output's name.
/// `None` when the gate is not met.
pub(crate) fn kanshi_candidates(desktop: &Desktop<'_>) -> Result<Option<Candidates>, CheckError> {
    let Some(setup) = gated(desktop)? else {
        return Ok(None);
    };
    let fs = &desktop.cx.fs;
    let world = World::read(fs, Some(&setup.home));
    let config = world.config(fs, Session::Sway);
    if !hook_in_place(&world, fs, &config) {
        return Ok(None);
    }
    let Some((kanshi, level)) = accepted(desktop, &setup)? else {
        return Ok(None);
    };
    let analysis = Analysis::new(&kanshi, level);
    let rules = analysis.rules;
    let mut outputs: Vec<(String, ProfileOutput)> = Vec::new();
    for (index, profile) in analysis.kanshi.profiles.iter().enumerate() {
        if analysis.shadowed_by[index].is_some() {
            continue;
        }
        let stored = rules.stored(&kanshi, profile);
        for output in &profile.outputs {
            let Some(entry) = stored.iter().find(|s| std::ptr::eq(s.output, output)) else {
                continue;
            };
            let criterion = &entry.criterion;
            if output.flexible
                || entry.star()
                || rules.glob(criterion)
                || kanshi.globals.iter().any(|g| &g.name == criterion)
            {
                continue;
            }
            outputs.push((criterion.clone(), output.clone()));
        }
    }
    Ok(Some(Candidates { config, outputs }))
}

/// DISP-010: user sway output lines kanshi writes over.
pub(super) fn overridden(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    let Some(Candidates {
        config,
        outputs: candidates,
    }) = kanshi_candidates(desktop)?
    else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for line in sway_lines(&config) {
        if line.name == "*" || line.parameters.is_empty() {
            continue;
        }
        let found = candidates.iter().find_map(|(criterion, output)| {
            if *criterion != line.name {
                return None;
            }
            let set = sets(output);
            let overlap: Vec<Parameter> = line
                .parameters
                .iter()
                .copied()
                .filter(|p| set.contains(p))
                .collect();
            (!overlap.is_empty()).then_some((output, overlap))
        });
        let Some((output, overlap)) = found else {
            continue;
        };
        let names: Vec<&str> = overlap.iter().map(|p| p.name()).collect();
        let name = &line.name;
        out.push(Proposal::manual(finding(
            SwayOutputOverridden::ID,
            Severity::Warning,
            FixClass::ReportOnly,
            SWAY,
            format!(
                "sway output line for {name} sets {} here, but the kanshi profile output for {name} sets them too, and kanshi writes its values over the line's whenever that profile applies and that output is connected",
                names.join(", ")
            ),
            vec![
                at(&line.path, Some(line.line), format!("output {name}")),
                at(&output.path, Some(output.line), format!("output {}", output.criterion)),
            ],
            "Move the setting into the kanshi profile (Settings ▸ Displays saves layouts there) or drop the line from the sway configuration.",
        )));
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
