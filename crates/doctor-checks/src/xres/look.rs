//! XRES-006: the look or a wallpaper file cannot load.
//!
//! Reported for the sessions concerned:
//!
//! - `regolith.look.path` set to something that is not an existing
//!   directory (missing, empty, starting with `~`; a relative path is read
//!   from the home): the session uses the default look instead (a
//!   warning);
//! - a look whose `root` holds an `#include` the preprocessor cannot
//!   find: the session's resource step fails and the session stops at
//!   login (an error; the fix rewrites the include targets), or, with a
//!   session script that leaves such a file out, the session loads the
//!   other resource files without the look's (a warning);
//! - a setting only i3 can read (a quoted value or a loose pattern): sway
//!   uses the default look (a warning);
//! - `regolith.look.path` set to a folder without a `root` file: the
//!   session loads no look at all (an error);
//! - no look folder at all (an error);
//! - `regolith.wallpaper.file` or `regolith.lockscreen.wallpaper.file`
//!   set in the home to a path where nothing exists: the session logs
//!   that the path is invalid and shows no picture from it (a warning);
//! - another resource that names a file (a stylesheet, a theme, a
//!   compositor configuration, the look loader) set in the home to a path
//!   inside another user's home where nothing exists, as copied from
//!   someone else's files: what reads it cannot load it (a warning).
//!
//! The session scripts fall back to the default look when the setting
//! names no directory, so the session still looks like Regolith: the user
//! only misses the look they chose. When no look loads, the window manager
//! and the bar run on their built-in defaults.

use std::cell::OnceCell;

use doctor_core::installed::PackageSystem;
use doctor_core::xres::db::Definition;
use doctor_core::xres::session::{self, LOOK_KEY, LOOK_ROOT, LookChoice};
use doctor_core::xres::xrm;
use doctor_core::{CheckError, Context, Evidence, FileKind, Finding, FixClass, Session, Severity};

use super::{Facts, LookProblem, finding, proposal, splice, text, value_start};
use crate::offer::{Offer, Offered};
use crate::packager::Packager;
use doctor_core::apt_state;
use doctor_core::fix::Proposal;
use doctor_core::rootfs::RootFs;
use doctor_core::xres::cpp::{self, Event};
use doctor_core::xres::session::Merge;
use std::collections::BTreeSet;

/// What is wrong with one setting.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Problem {
    NotAbsolute,
    NoDirectory,
    NoRoot,
    OnlyI3,
}

impl Problem {
    /// A fallback to the default look is a warning; no look at all is an
    /// error.
    fn severity(&self) -> Severity {
        match self {
            Problem::NotAbsolute | Problem::NoDirectory | Problem::OnlyI3 | Problem::NoRoot => {
                Severity::Warning
            }
        }
    }
}

/// The look packages apt's downloaded lists hold
/// (`/var/lib/apt/lists/*_Packages`), or `None` when the system is not
/// apt's or has no list, so nothing can be told.
fn listed_looks(fs: &RootFs, packager: Packager) -> Option<BTreeSet<String>> {
    if packager.0 != PackageSystem::Dpkg {
        return None;
    }
    let lists: Vec<String> = fs
        .read_dir(apt_state::LISTS_DIR)
        .unwrap_or_default()
        .into_iter()
        .filter(|name| name.ends_with("_Packages"))
        .collect();
    if lists.is_empty() {
        return None;
    }
    let mut looks = BTreeSet::new();
    for name in lists {
        let path = format!("{}/{name}", apt_state::LISTS_DIR);
        let Ok(Some(text)) = fs.read_to_string(&path) else {
            continue;
        };
        looks.extend(
            text.lines()
                .filter_map(|l| l.strip_prefix("Package: "))
                .filter(|p| p.starts_with("regolith-look-"))
                .map(|p| p.trim().to_owned()),
        );
    }
    Some(looks)
}

/// The advice for a look path: `regolith-look set`, and the package for a
/// folder of the shipped looks. The package is named only when the
/// enabled Regolith repositories offer it (`offer` tells: apt's downloaded
/// lists, or the rpm repositories); a look installed by hand, such as one
/// of the catppuccin flavours, has none. When the doctor cannot know, the
/// advice says how to check.
fn advice(path: &str, packager: Packager, offer: &dyn Fn(&str) -> Offered) -> String {
    let name = path
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default();
    let shipped = path
        .strip_prefix(LOOK_ROOT)
        .is_some_and(|rest| rest.trim_matches('/') == name && !name.is_empty());
    if !shipped {
        return "Choose an installed look with `regolith-look set <name>`.".to_owned();
    }
    let package = format!("regolith-look-{name}");
    let install = packager.install(&[&package]);
    let offered = offer(&package);
    match offered {
        Offered::Yes => format!(
            "Install the look with `{install}`, or choose an installed one with `regolith-look set <name>`."
        ),
        Offered::No => format!(
            "The enabled Regolith repositories have no {package}: choose an installed look with `regolith-look set <name>`, or put the look's files into ~/.config/regolith3/looks/{name}."
        ),
        Offered::Unknown => format!(
            "`dnf list 'regolith-look-*'` lists the looks the repositories offer: if {package} is among them, install it with `{install}`; otherwise choose an installed look with `regolith-look set <name>`."
        ),
    }
}

pub(super) fn run(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    Ok(fixes(cx)?.into_iter().map(|p| p.finding).collect())
}

/// XRES-006 with its repairs: only a look's `root` that stops the session
/// gets one (its include targets rewritten); the rest is report-only.
pub(super) fn fixes(cx: &Context) -> Result<Vec<Proposal>, CheckError> {
    let Some(facts) = Facts::gather(cx)? else {
        return Ok(Vec::new());
    };
    let mut proposals = stopping_roots(&cx.fs, &facts);
    proposals.extend(findings(cx, &facts));
    Ok(proposals)
}

fn findings(cx: &Context, facts: &Facts) -> Vec<Proposal> {
    // (setting, problem, path as read) → sessions.
    let mut problems: Vec<(Definition, Problem, String, Vec<Session>)> = Vec::new();
    let mut note =
        |def: &Definition, problem: Problem, path: String, session: Session| match problems
            .iter_mut()
            .find(|(d, p, _, _)| d.path == def.path && d.line == def.line && *p == problem)
        {
            Some((_, _, _, sessions)) => {
                if !sessions.contains(&session) {
                    sessions.push(session);
                }
            }
            None => problems.push((def.clone(), problem, path, vec![session])),
        };
    let judge = |choice: &LookChoice| -> Option<(Definition, Problem, String)> {
        let def = choice.setting.clone()?;
        let path = text(choice.setting_path.as_deref().unwrap_or_default());
        if !choice.from_setting {
            let resolved_path = if path.starts_with('/') {
                Some(path.clone())
            } else {
                facts
                    .home
                    .as_ref()
                    .map(|home| doctor_core::session::join(&home.home, &path))
            };
            let problem = if !path.is_empty()
                && resolved_path.is_some_and(|path| cx.fs.kind(path).ok() == Some(FileKind::Dir))
            {
                Problem::NoRoot
            } else if path.starts_with('/') {
                Problem::NoDirectory
            } else {
                Problem::NotAbsolute
            };
            return Some((def, problem, path));
        }
        choice
            .root
            .is_none()
            .then_some((def, Problem::NoRoot, path))
    };
    for choice in &facts.i3.looks {
        if let Some((def, problem, path)) = judge(choice) {
            note(&def, problem, path, Session::I3);
        }
    }
    let i3_usable = facts
        .i3
        .look()
        .setting
        .clone()
        .filter(|_| facts.i3.look().from_setting && facts.i3.look().root.is_some());
    // A setting i3 reads as a usable look although it is quoted or a loose
    // pattern: sway, which reads exactly `regolith.look.path` as stored,
    // cannot use it.
    let only_i3 = i3_usable.filter(|def| {
        def.value.first() == Some(&b'"')
            || (def.name != LOOK_KEY.as_bytes() && xrm::is_pattern(&def.name))
    });
    if let Some(def) = &only_i3 {
        let path = text(&xrm::xlib_value(&def.value));
        note(def, Problem::OnlyI3, path, Session::Sway);
    }
    for choice in &facts.sway.looks {
        if let Some((def, problem, path)) = judge(choice) {
            let same = only_i3
                .as_ref()
                .is_some_and(|d| d.path == def.path && d.line == def.line);
            if !same {
                note(&def, problem, path, Session::Sway);
            }
        }
    }
    let packager = Packager::of(&cx.fs);
    let offer: OnceCell<Offer> = OnceCell::new();
    let listed: OnceCell<Option<BTreeSet<String>>> = OnceCell::new();
    let offered = |package: &str| match packager.0 {
        PackageSystem::Rpm => offer.get_or_init(|| Offer::read(cx)).offers(package),
        // apt: what its downloaded lists hold; without any list, nothing
        // tells against the package.
        PackageSystem::Dpkg => match listed.get_or_init(|| listed_looks(&cx.fs, packager)) {
            Some(looks) if !looks.contains(package) => Offered::No,
            _ => Offered::Yes,
        },
    };
    let mut findings = Vec::new();
    for (def, problem, path, sessions) in problems {
        let name = text(&def.name);
        let message = match problem {
            Problem::NotAbsolute => format!(
                "`{name}` is `{path}`, which is not an absolute path to a folder, so the default look loads instead"
            ),
            Problem::NoDirectory => format!(
                "`{name}` names {path}, which is not an existing folder, so the default look loads instead"
            ),
            Problem::NoRoot => format!(
                "`{name}` names {path}, a folder without a readable `root` file, so the default look loads instead"
            ),
            Problem::OnlyI3 => format!(
                "only i3 can read `{name}` (a quoted value or a pattern), so sway loads the default look instead"
            ),
        };
        let fix = match problem {
            Problem::OnlyI3 => format!(
                "Write the setting as `regolith.look.path: {}` without quotes, or use `regolith-look set <name>`.",
                xrm::xlib_value(&def.value).escape_ascii()
            ),
            _ => advice(&path, packager, &offered),
        };
        findings.push(finding(
            LookProblem::ID,
            problem.severity(),
            &sessions,
            message,
            Evidence::file(&def.path)
                .at_line(def.line)
                .with_note(format!("{name}: {}", text(&def.value))),
            FixClass::ReportOnly,
            fix,
        ));
    }
    if session::look_folders(&cx.fs, LOOK_ROOT).is_empty() {
        let sessions: Vec<Session> = [Session::I3, Session::Sway]
            .into_iter()
            .filter(|s| facts.session(*s).look().root.is_none())
            .filter(|s| {
                facts.session(*s).layers.priority().all(|(dir, _)| {
                    session::look_folders(&cx.fs, &format!("{dir}/looks")).is_empty()
                })
            })
            .collect();
        if !sessions.is_empty() {
            let exists = cx.fs.kind(LOOK_ROOT).ok() == Some(FileKind::Dir);
            findings.push(finding(
                LookProblem::ID,
                Severity::Error,
                &sessions,
                format!(
                    "no look is installed: {LOOK_ROOT} {} no look folder",
                    if exists {
                        "holds"
                    } else {
                        "is missing, so there is"
                    }
                ),
                Evidence::file(LOOK_ROOT),
                FixClass::ReportOnly,
                format!(
                    "Install a look, for example `{}`, then run `regolith-look set default`.",
                    Packager::of(&cx.fs).install(&["regolith-look-default"])
                ),
            ));
        }
    }
    let mut proposals: Vec<Proposal> = findings.into_iter().map(Proposal::manual).collect();
    proposals.extend(missing_wallpapers(cx, facts));
    proposals.extend(
        paths_in_other_homes(cx, facts)
            .into_iter()
            .map(Proposal::manual),
    );
    proposals
}

/// The file a quoted `#include` target names, as the preprocessor looks
/// for it: next to the including file, then in the `-I` folder, each path
/// resolved as the kernel does ([`cpp::resolve`]). With `physical` false,
/// `..` is taken lexically instead, as a reader of the line would.
fn include_target(
    fs: &RootFs,
    dir: &str,
    include_dir: &str,
    target: &str,
    physical: bool,
) -> Option<String> {
    let candidates = if target.starts_with('/') {
        vec![target.to_owned()]
    } else {
        vec![format!("{dir}/{target}"), format!("{include_dir}/{target}")]
    };
    candidates.into_iter().find_map(|path| {
        let path = if physical {
            cpp::resolve(fs, &path)?
        } else {
            cpp::normalize(&path)?
        };
        (fs.kind(&path).ok() == Some(FileKind::File)).then_some(path)
    })
}

/// The quoted target of an `#include` line, with its byte range in the
/// line.
fn quoted_include(line: &[u8]) -> Option<(std::ops::Range<usize>, String)> {
    let start = line.iter().position(|&b| b != b' ' && b != b'\t')?;
    let rest = line[start..].strip_prefix(b"#")?;
    let gap = rest
        .iter()
        .take_while(|&&b| b == b' ' || b == b'\t')
        .count();
    let rest = rest[gap..].strip_prefix(b"include")?;
    let open = rest.iter().position(|&b| b != b' ' && b != b'\t')?;
    if rest[open] != b'"' {
        return None;
    }
    let from = line.len() - rest.len() + open + 1;
    let length = line[from..].iter().position(|&b| b == b'"')?;
    let target = std::str::from_utf8(&line[from..from + length]).ok()?;
    Some((from..from + length, target.to_owned()))
}

/// An include that stops a look's `root`: the setting that selected the
/// look, the file and line of the include, its target as written, the
/// sessions, and the merge it ended.
struct Stop<'m> {
    def: Definition,
    path: String,
    line: u32,
    target: String,
    sessions: Vec<Session>,
    merge: &'m Merge,
    fatal: bool,
}

/// The session script library both Regolith sessions load the look with.
const SESSION_COMMON: &str = "/usr/lib/regolith/regolith-session-common.sh";

/// Whether `session`'s start script stops when the look's `root` fails to
/// preprocess. Up to Regolith 3.5 the script merges the root with
/// `xrdb -merge` (i3) or `trawldb --merge` (sway) under `set -e`: the
/// preprocessor's fatal error fails the merge, and with it the script, so
/// no session starts. A script that reads the settings layers merges the
/// root through `xrdb_merge_file` or `trawl_merge_file`, which preprocess
/// it first, leave it out when that fails and go on with the other files.
/// A script the doctor cannot read counts as the released one.
fn root_failure_stops(fs: &RootFs, session: Session) -> bool {
    let helper = match session {
        Session::Sway => "trawl_merge_file",
        _ => "xrdb_merge_file",
    };
    let Ok(Some(script)) = fs.read(SESSION_COMMON) else {
        return true;
    };
    !String::from_utf8_lossy(&script).lines().any(|line| {
        line.trim_start()
            .strip_prefix(helper)
            .is_some_and(|rest| rest.trim_start().starts_with("\"$LOOK_STYLE_ROOT_FILE\""))
    })
}

/// XRES-006 for a look whose `root` (or a file it includes) has an
/// `#include` target the preprocessor cannot find: cpp stops with a fatal
/// error, xrdb or trawldb fails, and with it the session start script
/// (`set -e`): the session stops at login (an error). A start script that
/// leaves a failed file out ([`root_failure_stops`]) loads the other
/// resource files instead (a warning). The fix rewrites, in the file
/// that holds the include, every quoted target the preprocessor cannot
/// find but a reader would (its `..` taken lexically, as from the `-I`
/// folder when that folder is missing), to that file: relative to the
/// including file when it lies below its folder, else as an absolute path.
fn stopping_roots(fs: &RootFs, facts: &Facts) -> Vec<Proposal> {
    let Some(home) = &facts.home else {
        return Vec::new();
    };
    let mut stops: Vec<Stop> = Vec::new();
    for session in [Session::I3, Session::Sway] {
        let resolved = facts.session(session);
        for choice in &resolved.looks {
            let (Some(def), Some(root), true) =
                (&choice.setting, &choice.root, choice.from_setting)
            else {
                continue;
            };
            let Some(merge) = resolved.merges.iter().find(|m| &m.path == root) else {
                continue;
            };
            let Some(loc) = merge.output.fatal else {
                continue;
            };
            let Some(target) = merge.output.events.iter().find_map(|e| match e {
                Event::Include {
                    at,
                    target,
                    found: None,
                    angled,
                } if *at == loc => Some(if *angled {
                    format!("<{target}>")
                } else {
                    format!("\"{target}\"")
                }),
                _ => None,
            }) else {
                continue;
            };
            let path = merge.output.path(loc).to_owned();
            let fatal = root_failure_stops(fs, session);
            match stops.iter_mut().find(|s| {
                s.path == path
                    && s.line == loc.line
                    && s.def.path == def.path
                    && s.def.line == def.line
                    && s.fatal == fatal
            }) {
                Some(stop) => {
                    if !stop.sessions.contains(&session) {
                        stop.sessions.push(session);
                    }
                }
                None => stops.push(Stop {
                    def: def.clone(),
                    path,
                    line: loc.line,
                    target,
                    sessions: vec![session],
                    merge,
                    fatal,
                }),
            }
        }
    }
    let mut proposals = Vec::new();
    for Stop {
        def,
        path,
        line,
        target,
        sessions,
        merge,
        fatal,
    } in stops
    {
        let name = text(&def.name);
        let value = text(&def.value);
        let relative = if value.trim_start_matches('"').starts_with('/') {
            ""
        } else {
            " (the session reads a relative path from the home folder)"
        };
        let dir = path.rsplit_once('/').map_or("/", |p| p.0).to_owned();
        let include_dir = home.include_dir();
        let source = merge
            .output
            .files
            .iter()
            .find(|f| f.path == path)
            .map(|f| f.source.clone());
        let mut edits = Vec::new();
        let mut fixed_stop = None;
        if let Some(source) =
            source.filter(|_| facts.in_home(&path) && !facts.administrator(&sessions, &path))
        {
            for number in 1..=source.line_count() {
                let Some((range, written)) = quoted_include(source.line(number)) else {
                    continue;
                };
                if include_target(fs, &dir, &include_dir, &written, true).is_some() {
                    continue;
                }
                let Some(meant) = include_target(fs, &dir, &include_dir, &written, false) else {
                    continue;
                };
                let new = match meant.strip_prefix(&format!("{dir}/")) {
                    Some(below) => below.to_owned(),
                    None => meant.clone(),
                };
                let start = source.line_range(number).start;
                edits.push(splice(
                    &path,
                    &source,
                    start + range.start..start + range.end,
                    new.as_bytes().to_vec(),
                ));
                if number == line {
                    fixed_stop = Some(new);
                }
            }
        }
        let outcome = if fatal {
            "so it stops with a fatal error, the session's resource step fails, and the session stops at login: no session starts"
        } else {
            "so the session skips this look's resource file and keeps the other resource files"
        };
        let message = format!(
            "`{name}` selects {}{relative}, but `#include {target}` at {path}:{line} names no file the preprocessor finds (it looks next to the including file and in {}), {outcome}",
            dir_of_root(&merge.path),
            home.tilde(&include_dir),
        );
        let (class, fix, edits) = match fixed_stop {
            Some(new) => (
                FixClass::Guided,
                format!(
                    "Name the files the look's includes mean relative to the including file (`#include \"{new}\"`), so that the preprocessor finds them."
                ),
                Some(edits),
            ),
            None => (
                FixClass::ReportOnly,
                format!(
                    "Correct the include target so that it names an existing file next to {path} or in {}, or choose another look with `regolith-look set <name>`.",
                    home.tilde(&include_dir)
                ),
                None,
            ),
        };
        let finding = finding(
            LookProblem::ID,
            if fatal {
                Severity::Error
            } else {
                Severity::Warning
            },
            &sessions,
            message,
            Evidence::file(&def.path)
                .at_line(def.line)
                .with_note(format!("{name}: {value}")),
            class,
            fix,
        )
        .with_evidence(
            Evidence::file(&path)
                .at_line(line)
                .with_note(format!("#include {target}")),
        );
        proposals.push(proposal(finding, edits));
    }
    proposals
}

/// The look folder of a `root` file's path.
fn dir_of_root(root: &str) -> &str {
    root.rsplit_once('/').map_or(root, |p| p.0)
}

/// The resources the look loader (`default_loader.sh`) and the sway
/// background and lock screen scripts read as a picture file, with what
/// the picture is for.
const WALLPAPER_KEYS: &[(&str, &str)] = &[
    ("regolith.wallpaper.file", "the wallpaper"),
    (
        "regolith.lockscreen.wallpaper.file",
        "the lock screen picture",
    ),
];

/// Wallpaper settings in the home that name a path where nothing exists.
///
/// Each session reads the value as its loader does: i3 as `xrescat`
/// prints it ([`xrm::xlib_value`]), sway exactly as stored. A leading `~`
/// (alone or before `/`) stands for the home, as the loader expands it.
/// No variable is expanded: a value starting with `$` is a path relative
/// to the home, where the session starts (`$HOME/a.png` is the file
/// `a.png` in a folder named `$HOME` there). Any other relative path, and
/// an empty value, are not judged. A folder exists: the sway session and
/// the i3 wallpaper-folder helper show its pictures in turn.
///
/// A value starting with `$HOME/` or `${HOME}/` gets a guided fix that
/// writes `~` in place of the variable, when every session that reads it
/// would then find something at the path.
fn missing_wallpapers(cx: &Context, facts: &Facts) -> Vec<Proposal> {
    let Some(home) = &facts.home else {
        return Vec::new();
    };
    let home_dir = home.home.trim_end_matches('/');
    let mut missing: Vec<MissingWallpaper> = Vec::new();
    for (key, _) in WALLPAPER_KEYS {
        for session in [Session::I3, Session::Sway] {
            let Some(entry) = facts.session(session).lookup(key.as_bytes()) else {
                continue;
            };
            let def = &entry.definition;
            if !facts.in_home(&def.path) {
                continue;
            }
            let value = match session {
                Session::Sway => text(&def.value),
                _ => text(&xrm::xlib_value(&def.value)),
            };
            let path = match value.strip_prefix('~') {
                Some(rest) if rest.is_empty() || rest.starts_with('/') => {
                    format!("{home_dir}{rest}")
                }
                Some(_) => continue,
                None if value.starts_with('$') => format!("{home_dir}/{value}"),
                None => value.clone(),
            };
            if !path.starts_with('/') {
                continue;
            }
            if cx.fs.kind(&path).ok() != Some(FileKind::Missing) {
                continue;
            }
            let tilde = home_variable(&def.value).is_some()
                && home_rest(&value).is_some_and(|rest| {
                    !rest.is_empty()
                        && cx.fs.kind(format!("{home_dir}/{rest}")).ok() != Some(FileKind::Missing)
                });
            match missing
                .iter_mut()
                .find(|(d, k, ..)| d.path == def.path && d.line == def.line && k == key)
            {
                Some((.., fixable, sessions)) => {
                    *fixable &= tilde;
                    sessions.push(session);
                }
                None => missing.push((def.clone(), key, value, path, tilde, vec![session])),
            }
        }
    }
    let sources = facts.home_sources();
    missing
        .into_iter()
        .map(|(def, key, value, path, fixable, sessions)| {
            let what = WALLPAPER_KEYS
                .iter()
                .find(|(k, _)| *k == key)
                .map_or("the picture", |(_, what)| what);
            let file = home.tilde(&def.path);
            // `~` in place of the variable, as the value starts on its line.
            let administrator = facts.administrator(&sessions, &def.path);
            let edits = if administrator {
                home_rest(&value).filter(|_| fixable).and_then(|rest| {
                    facts.overrides(&sessions, &[(key, &format!("~/{rest}"))])
                })
            } else { sources
                .get(&def.path)
                .zip(home_variable(&def.value))
                .filter(|_| fixable)
                .and_then(|(source, variable)| {
                    let start = value_start(source, def.line, &def.name)?;
                    let range = start..start + variable.len();
                    (source.bytes.get(range.clone()) == Some(variable))
                        .then(|| vec![splice(&def.path, source, range, b"~".to_vec())])
                }) };
            let (message, fix) = if value.starts_with('$') {
                let fix = match home_rest(&value) {
                    Some(rest) if edits.is_some() => format!(
                        "Write the path as `~/{rest}`, which the session expands to {home_dir}/{rest}, where the picture is."
                    ),
                    Some(rest) => format!(
                        "Write the path as `~/{rest}` in {file}, which the session expands, or remove the line."
                    ),
                    None => format!(
                        "Write the full path in {file} instead of the variable, or remove the line."
                    ),
                };
                (
                    format!(
                        "`{key}` names {value}, but the session expands no variable there (only a leading `~`), so it looks for {path}, where nothing exists, and cannot show {what}: it logs that the path is invalid"
                    ),
                    fix,
                )
            } else {
                let shown = if value == path {
                    path.clone()
                } else {
                    format!("{value} ({path})")
                };
                (
                    format!(
                        "`{key}` names {shown}, where nothing exists, so the session cannot show {what}: it logs that the path is invalid"
                    ),
                    format!("Correct the path in {file} to a picture that exists, or remove the line."),
                )
            };
            let class = match edits {
                Some(_) => FixClass::Guided,
                None => FixClass::ReportOnly,
            };
            proposal(
                finding(
                    LookProblem::ID,
                    Severity::Warning,
                    &sessions,
                    message,
                    Evidence::file(&def.path)
                        .at_line(def.line)
                        .with_note(format!("{}: {}", text(&def.name), text(&def.value))),
                    class,
                    fix,
                ),
                edits,
            )
        })
        .collect()
}

/// A wallpaper setting where nothing exists: the setting, the key, the
/// path as written, the path in the root, whether `~` in place of the
/// variable names something for every session, and the sessions.
type MissingWallpaper = (Definition, &'static str, String, String, bool, Vec<Session>);

/// The `$HOME` or `${HOME}` a value starts with, before a `/`.
fn home_variable(value: &[u8]) -> Option<&'static [u8]> {
    [b"$HOME".as_slice(), b"${HOME}".as_slice()]
        .into_iter()
        .find(|v| value.strip_prefix(*v).is_some_and(|r| r.starts_with(b"/")))
}

/// The path after a leading `$HOME/` or `${HOME}/`.
fn home_rest(value: &str) -> Option<&str> {
    value
        .strip_prefix("$HOME/")
        .or_else(|| value.strip_prefix("${HOME}/"))
}

/// Which sessions read a resource that names a file.
#[derive(Debug, Clone, Copy)]
enum ReadBy {
    /// The sessions whose window manager configuration reads it with
    /// `set_from_resource` (the catalogue).
    Catalogue,
    /// Programs of these sessions, which read it with `xrescat` or
    /// `trawlcat`.
    Programs(&'static [Session]),
}

/// A resource whose value is the path of a file, besides the look and the
/// wallpapers judged above.
struct PathKey {
    key: &'static str,
    /// What goes wrong when nothing is at the path.
    effect: &'static str,
    read_by: ReadBy,
    /// A file in the home that, when it exists, is read instead of the
    /// resource.
    own_file: Option<&'static str>,
}

/// The resources Regolith 3.5 reads as the path of a file:
/// `ilia.stylesheet` (20_ilia of both sessions and regolith-ftue),
/// `rofi.theme` (20_rofi of regolith-i3-rofi), the compositor
/// configurations (the `init` scripts of regolith-compositor-picom-glx and
/// regolith-compositor-compton-glx, which read their own file in the home
/// first) and `regolith.look.loader` (the session scripts and
/// `regolith-look`).
const PATH_KEYS: &[PathKey] = &[
    PathKey {
        key: "ilia.stylesheet",
        effect: "ilia, the launcher, cannot load that stylesheet",
        read_by: ReadBy::Programs(&[Session::I3, Session::Sway]),
        own_file: None,
    },
    PathKey {
        key: "rofi.theme",
        effect: "rofi cannot load that theme",
        read_by: ReadBy::Catalogue,
        own_file: None,
    },
    PathKey {
        key: "regolith.compositor.picom.config",
        effect: "picom cannot read that configuration",
        read_by: ReadBy::Programs(&[Session::I3]),
        own_file: Some(".config/regolith3/picom/config"),
    },
    PathKey {
        key: "regolith.compositor.compton.config",
        effect: "compton cannot read that configuration",
        read_by: ReadBy::Programs(&[Session::I3]),
        own_file: Some(".config/regolith3/compton/config"),
    },
    PathKey {
        key: "regolith.look.loader",
        effect: "the session and `regolith-look` cannot run that look loader",
        read_by: ReadBy::Programs(&[Session::I3, Session::Sway]),
        own_file: None,
    },
];

/// The other user's home `path` lies in: with the home `/home/user`, a
/// path `/home/<name>/...` whose `<name>` is not `user` lies in
/// `/home/<name>`. `None` for a home directly under `/`, whose siblings
/// are system folders, not homes.
pub(super) fn other_home(home: &str, path: &str) -> Option<String> {
    let (parent, _) = home.rsplit_once('/')?;
    if parent.is_empty() {
        return None;
    }
    let (name, _) = path
        .strip_prefix(parent)?
        .strip_prefix('/')?
        .split_once('/')?;
    let other = format!("{parent}/{name}");
    (!name.is_empty() && other != home).then_some(other)
}

/// Resources of [`PATH_KEYS`] set in the home to a path inside another
/// user's home where nothing exists. Such a value comes from someone
/// else's files, and it cannot resolve for this user.
///
/// A key counts in the sessions that read it ([`ReadBy`]), and not while
/// its own file in the home exists. Each session reads the value as with
/// the wallpapers: i3 as `xrescat` prints it, sway exactly as stored.
fn paths_in_other_homes(cx: &Context, facts: &Facts) -> Vec<Finding> {
    let Some(home) = &facts.home else {
        return Vec::new();
    };
    // (setting, key, path, other home) → sessions.
    let mut found: Vec<(Definition, &PathKey, String, String, Vec<Session>)> = Vec::new();
    for path_key in PATH_KEYS {
        if let Some(own) = path_key.own_file {
            let own = format!("{}/{own}", home.home.trim_end_matches('/'));
            if cx.fs.kind(&own).ok() == Some(FileKind::File) {
                continue;
            }
        }
        for session in [Session::I3, Session::Sway] {
            let reads = match path_key.read_by {
                ReadBy::Catalogue => facts
                    .readers(cx, session)
                    .iter()
                    .any(|r| r.key == path_key.key),
                ReadBy::Programs(sessions) => sessions.contains(&session),
            };
            if !reads {
                continue;
            }
            let Some(entry) = facts.session(session).lookup(path_key.key.as_bytes()) else {
                continue;
            };
            let def = &entry.definition;
            if !facts.in_home(&def.path) {
                continue;
            }
            let path = match session {
                Session::Sway => text(&def.value),
                _ => text(&xrm::xlib_value(&def.value)),
            };
            let Some(other) = other_home(&home.home, &path) else {
                continue;
            };
            if cx.fs.kind(&path).ok() != Some(FileKind::Missing) {
                continue;
            }
            match found.iter_mut().find(|(d, k, ..)| {
                d.path == def.path && d.line == def.line && k.key == path_key.key
            }) {
                Some((.., sessions)) => sessions.push(session),
                None => found.push((def.clone(), path_key, path, other, vec![session])),
            }
        }
    }
    found
        .into_iter()
        .map(|(def, path_key, path, other, sessions)| {
            finding(
                LookProblem::ID,
                Severity::Warning,
                &sessions,
                format!(
                    "`{}` names {path}, inside another user's home ({other}), where nothing exists for this user, so {}",
                    path_key.key, path_key.effect
                ),
                Evidence::file(&def.path)
                    .at_line(def.line)
                    .with_note(format!("{}: {}", text(&def.name), text(&def.value))),
                FixClass::ReportOnly,
                format!(
                    "Replace the path in {} with one in your home, or remove the line.",
                    home.tilde(&def.path)
                ),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_homes_are_the_siblings_of_the_home() {
        let other = |home: &str, path: &str| other_home(home, path);
        assert_eq!(
            other("/home/user", "/home/someone/.config/ilia.css").as_deref(),
            Some("/home/someone")
        );
        assert_eq!(
            other("/var/home/user", "/var/home/x/a").as_deref(),
            Some("/var/home/x")
        );
        // The home itself, a path outside the parent, an empty name and
        // the bare folder of a home are not paths into another home.
        for path in ["/home/user/a", "/usr/share/a", "/home//a", "/home/someone"] {
            assert_eq!(other("/home/user", path), None, "{path}");
        }
        // A home directly under `/` has system folders as siblings.
        assert_eq!(other("/root", "/usr/share/a"), None);
        assert_eq!(other("/", "/usr/share/a"), None);
    }

    #[test]
    fn the_look_advice_names_only_offered_packages_on_rpm() {
        let rpm = Packager(PackageSystem::Rpm);
        let dpkg = Packager(PackageSystem::Dpkg);
        let path = "/usr/share/regolith-look/nord";
        let with = |offered: Offered| move |_: &str| offered;
        assert_eq!(
            advice(path, rpm, &with(Offered::Yes)),
            "Install the look with `sudo dnf install regolith-look-nord`, or choose an installed one with `regolith-look set <name>`."
        );
        let missing = advice(
            "/usr/share/regolith-look/catppuccin",
            rpm,
            &with(Offered::No),
        );
        assert!(
            missing
                .starts_with("The enabled Regolith repositories have no regolith-look-catppuccin")
        );
        assert!(!missing.contains("dnf install"));
        let unknown = advice(path, rpm, &with(Offered::Unknown));
        assert!(unknown.starts_with("`dnf list 'regolith-look-*'` lists the looks"));
        // dpkg: what apt's lists offer, with apt's command.
        assert_eq!(
            advice(path, dpkg, &with(Offered::Yes)),
            "Install the look with `sudo apt install regolith-look-nord`, or choose an installed one with `regolith-look set <name>`."
        );
        let missing = advice(
            "/usr/share/regolith-look/catppuccin",
            dpkg,
            &with(Offered::No),
        );
        assert!(!missing.contains("apt install"), "{missing}");
        let never = |_: &str| -> Offered { panic!("asked for a look in the home") };
        // A look in the home names no package anywhere, and asks nothing.
        assert_eq!(
            advice("/home/u/.config/regolith3/looks/mine", rpm, &never),
            "Choose an installed look with `regolith-look set <name>`."
        );
    }
}
