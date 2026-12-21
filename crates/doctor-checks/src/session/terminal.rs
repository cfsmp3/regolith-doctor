//! LNCH-005: which terminal each launch path (Super+Enter, ilia, a
//! `Terminal=true` application) opens in each session, from
//! [`doctor_core::session::terminal`]'s resolver, and the launch paths
//! that open nothing, a terminal the X11 session cannot show, or no new
//! window.
//!
//! Findings, all from the resolver:
//!
//! - `wayland-only` (error, i3 only): a path of the X11 session ends at
//!   foot, or at an undefined fallback with foot among its candidates;
//! - `single-instance` (warning, Super+Enter only): plain Ptyxis, whose
//!   later presses only raise the first window; the guided fix points
//!   `wm.program.terminal` at xdg-terminal-exec when that opens Ptyxis's
//!   `new-window` action in every session;
//! - skipped list lines (warning), `unresolved` (error) and `undefined`
//!   (warning): a session's xdg-terminal-exec resolution, reported when a
//!   path consults it;
//! - `differs` (info): Super+Enter against ilia in a session, and each
//!   path against its counterpart in the other session;
//! - `ignored` (warning): a `TERMINAL` value ilia passes over.
//!
//! A missing program, a broken alternative (PKG-011) and a missing
//! terminal key (PKG-004) are not findings of this check.

use std::collections::BTreeSet;

use doctor_core::fix::{Edit, FileEdit, Proposal, Repair};
use doctor_core::session::SessionType;
use doctor_core::session::programs;
use doctor_core::session::settings::Layers;
use doctor_core::session::terminal::{
    self as resolver, Cause, Item, LaunchPath, Outcome, PathResult, Picked, RuleSet,
    SessionTerminals, Settled, Terminal,
};
use doctor_core::xres::session::HomeFiles;
use doctor_core::{CheckError, Evidence, Finding, Session, Severity};

use super::{TerminalPaths, World, at, finding};
use crate::live::xres::{is_preprocessor, literals};

/// The helper the guided fix points `wm.program.terminal` at.
const HELPER_PATH: &str = "/usr/bin/xdg-terminal-exec";

/// The user list the advice names.
const USER_LIST: &str = "~/.config/xdg-terminals.list";

/// LNCH-005.
pub(super) fn run(world: &World) -> Result<Vec<Finding>, CheckError> {
    Ok(fixes(world)?.into_iter().map(|p| p.finding).collect())
}

/// LNCH-005 with its fixes: the single-instance findings carry the guided
/// resource edit where it applies; every other finding is advice.
pub(super) fn fixes(world: &World) -> Result<Vec<Proposal>, CheckError> {
    let sessions = resolver::evaluate(&world.inputs, &world.models)?;
    let mut out = Vec::new();
    let single = single_instance_fix(world, &sessions)?;
    for terminals in &sessions {
        wayland_only(terminals, &mut out);
        single_instance(terminals, &single, &mut out);
        resolution(terminals, &mut out);
        ignored(terminals, &mut out);
        differs_within(terminals, &mut out);
    }
    differs_across(&sessions, &mut out);
    Ok(out)
}

fn evidence(items: &[Item]) -> Vec<Evidence> {
    items
        .iter()
        .map(|item| at(&item.path, item.line).with_note(item.note.clone()))
        .collect()
}

/// An advice-only proposal.
fn advice(
    severity: Severity,
    sessions: &[Session],
    message: String,
    items: &[Item],
    summary: impl Into<String>,
) -> Proposal {
    Proposal::manual(finding(
        TerminalPaths::ID,
        severity,
        sessions,
        message,
        evidence(items),
        TerminalPaths::FIX_CLASS,
        summary,
    ))
}

/// `path:line`, or the path alone.
fn place(item: &Item) -> String {
    match item.line {
        Some(line) => format!("{}:{line}", item.path),
        None => item.path.clone(),
    }
}

/// What a terminal is, for a message: the entry (with its action) and the
/// program, or the program alone.
fn what(terminal: &Terminal) -> String {
    match &terminal.entry {
        Some(entry) => format!("{} (`{}`)", entry.label(), entry.program),
        None => format!("`{}`", terminal.program),
    }
}

/// The advice for a terminal the X11 session cannot show, by what decided
/// it.
fn wayland_advice(cause: Cause, deciding: &Item) -> String {
    let at = place(deciding);
    match cause {
        Cause::List => format!(
            "Name a terminal that runs under X11 ahead of `{}` in {}'s lists, or move foot to a list only the sway session reads, such as ~/.config/sway-xdg-terminals.list.",
            deciding.note, at
        ),
        Cause::Fallback | Cause::GlibList => "Name a terminal that runs under X11 in ~/.config/regolith-xdg-terminals.list, which only the X11 session reads, or install one.".to_owned(),
        Cause::Environment => format!(
            "Set TERMINAL at {at} to a terminal that runs under X11, or set it for the sway session alone in ~/.config/regolith3/sway/env."
        ),
        Cause::Resource | Cause::Default => format!(
            "Set wm.program.terminal at {at} to a terminal that runs under X11; both sessions read that value."
        ),
        Cause::Alternative => "Point x-terminal-emulator at a terminal that runs under X11 with `update-alternatives --config x-terminal-emulator`.".to_owned(),
    }
}

/// `wayland-only`: a path of the X11 session ends at foot.
fn wayland_only(terminals: &SessionTerminals, out: &mut Vec<Proposal>) {
    if terminals.kind != SessionType::X11 {
        return;
    }
    let sessions = [terminals.session];
    for result in &terminals.paths {
        let words = result.path.words();
        match &result.outcome {
            Outcome::Terminal(terminal) if terminal.is_wayland_only() => {
                let message = format!(
                    "{words} in the {} session (X11) ends at {}, a terminal that runs only under Wayland, so nothing opens there (decided at {})",
                    terminals.session,
                    what(terminal),
                    place(&terminal.evidence[0])
                );
                let summary = wayland_advice(terminal.cause, &terminal.evidence[0]);
                out.push(advice(
                    Severity::Error,
                    &sessions,
                    message,
                    &terminal.evidence,
                    summary,
                ));
            }
            Outcome::Undefined { script, candidates }
                if candidates.iter().any(Picked::is_wayland_only) =>
            {
                let foot: Vec<String> = candidates
                    .iter()
                    .filter(|c| c.is_wayland_only())
                    .map(Picked::label)
                    .collect();
                let message = format!(
                    "{words} in the {} session (X11) may end at {}, which runs only under Wayland: xdg-terminal-exec's fallback leaves {} candidates, so the press may open nothing",
                    terminals.session,
                    foot.join(", "),
                    candidates.len()
                );
                let items = undefined_items(script, candidates);
                let summary = wayland_advice(Cause::Fallback, &items[0]);
                out.push(advice(Severity::Error, &sessions, message, &items, summary));
            }
            _ => {}
        }
    }
}

fn undefined_items(script: &str, candidates: &[Picked]) -> Vec<Item> {
    let mut items = vec![Item {
        path: script.to_owned(),
        line: None,
        note: "fallback".to_owned(),
    }];
    items.extend(candidates.iter().map(Picked::item));
    items
}

/// The guided fix of `single-instance`, the same for every session.
enum SingleFix {
    /// Edit the user's Xresources file of each session's user layer.
    Edit(Vec<FileEdit>, String),
    /// The fix applies, but the file has preprocessor lines.
    Declined(String),
    /// Advice only.
    Advice,
}

/// Whether the guided fix applies (the helper is installed and resolves
/// to Ptyxis's `new-window` action in every installed session), and the
/// edit it makes.
fn single_instance_fix(
    world: &World,
    sessions: &[SessionTerminals],
) -> Result<SingleFix, CheckError> {
    let fs = &world.inputs.fs;
    let home = world.inputs.home.as_deref().map(HomeFiles::new);
    // Each session's user-layer Xresources, once per distinct file.
    let mut paths: Vec<String> = Vec::new();
    for s in sessions {
        let empty = Default::default();
        let vars = world
            .models
            .iter()
            .find(|model| model.spec.session == s.session)
            .map_or(&empty, |model| &model.env.session);
        let Some(path) = Layers::from_vars(s.session, world.inputs.home.as_deref(), vars)
            .user_path("Xresources")
        else {
            return Ok(SingleFix::Advice);
        };
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    if paths.is_empty() {
        return Ok(SingleFix::Advice);
    }
    let installed = programs::executable(fs, HELPER_PATH)? == Some(true);
    let everywhere = !sessions.is_empty()
        && sessions.iter().all(|s| {
            s.wm_resolution
                .as_ref()
                .and_then(resolver::Resolved::entry)
                .is_some_and(Picked::is_new_window)
        });
    if !installed || !everywhere {
        return Ok(SingleFix::Advice);
    }
    let shown = paths
        .iter()
        .map(|path| match &home {
            Some(home) => home.tilde(path),
            None => path.clone(),
        })
        .collect::<Vec<_>>()
        .join(" and ");
    let line = format!("{}: {HELPER_PATH}", resolver::RESOURCE);
    let summary = format!(
        "Set `{line}` in {shown}: xdg-terminal-exec opens {}:{} in every session, a new window on each press. The change takes effect after `regolith-look refresh` and a window manager reload.",
        resolver::PTYXIS_ID,
        resolver::NEW_WINDOW
    );
    let mut edits = Vec::new();
    for path in paths {
        let edit = match fs.read_to_string(&path)? {
            Some(text) if text.lines().any(is_preprocessor) => {
                return Ok(SingleFix::Declined(format!(
                    "{summary} The file has preprocessor lines, so the doctor leaves the change to you."
                )));
            }
            Some(text) => match literals(&text)
                .into_iter()
                .rfind(|l| l.name == resolver::RESOURCE)
            {
                Some(literal) => Edit::Splice {
                    expect: text.as_bytes()[literal.span.clone()].to_vec(),
                    range: literal.span,
                    with: line.clone().into_bytes(),
                },
                None => Edit::Append {
                    line: format!("{line}\n").into_bytes(),
                },
            },
            None => Edit::Append {
                line: format!("{line}\n").into_bytes(),
            },
        };
        edits.push(FileEdit { path, edit });
    }
    Ok(SingleFix::Edit(edits, summary))
}

/// `single-instance`: Super+Enter lands on plain Ptyxis.
fn single_instance(terminals: &SessionTerminals, fix: &SingleFix, out: &mut Vec<Proposal>) {
    let result = terminals.path(LaunchPath::SuperEnter);
    let Some(terminal) = result.terminal().filter(|t| t.is_single_instance()) else {
        return;
    };
    let message = format!(
        "{} in the {} session opens {} without a new-window request (decided at {}): the first press opens a window, and every later press only raises it",
        LaunchPath::SuperEnter.words(),
        terminals.session,
        what(terminal),
        place(&terminal.evidence[0])
    );
    let found = finding(
        TerminalPaths::ID,
        Severity::Warning,
        &[terminals.session],
        message,
        evidence(&terminal.evidence),
        TerminalPaths::FIX_CLASS,
        match fix {
            SingleFix::Edit(_, summary) | SingleFix::Declined(summary) => summary.clone(),
            SingleFix::Advice => format!(
                "Add the line `{}:{}` to {USER_LIST}, so that xdg-terminal-exec opens a new Ptyxis window on every press, and let Super+Enter run it: `{}: {HELPER_PATH}` in ~/.config/regolith3/Xresources.",
                resolver::PTYXIS_ID,
                resolver::NEW_WINDOW,
                resolver::RESOURCE
            ),
        },
    );
    out.push(match fix {
        SingleFix::Edit(edits, _) => Proposal {
            finding: found,
            repair: Repair::Edits(edits.clone()),
        },
        _ => Proposal::manual(found),
    });
}

/// The explanation of a skipped line's reason.
fn reason_text(reason: &str) -> &'static str {
    match reason {
        "missing" => "no desktop entry carries that id",
        "hidden" => "the entry is Hidden=true",
        "not-terminal" => "the entry's Categories do not hold TerminalEmulator",
        "try-exec" => "the entry's TryExec or Exec program is not on PATH",
        "no-action" => "the entry's Actions do not list the action",
        "no-execarg" => "the entry has no command argument key recognized in this execarg mode",
        "excluded" => {
            "a `-` line excludes the id, and this xdg-terminal-exec version refuses an explicit pick of an excluded id too"
        }
        _ => "its OnlyShowIn or NotShowIn keys hide it from this session",
    }
}

/// The skipped-line, `unresolved` and `undefined` findings of a session's
/// resolution, worded after the earliest path that consults it.
fn resolution(terminals: &SessionTerminals, out: &mut Vec<Proposal>) {
    let session = terminals.session;
    let sessions = [session];
    let consulting: Vec<(&PathResult, &resolver::Resolved)> = terminals
        .paths
        .iter()
        .filter(|p| p.consulted.is_some())
        .filter_map(|p| terminals.resolution(p.path.scope()).map(|r| (p, r)))
        .collect();
    let mut seen = BTreeSet::new();
    for (result, resolved) in &consulting {
        for skipped in &resolved.skipped {
            if !seen.insert((skipped.path.clone(), skipped.line, skipped.reason)) {
                continue;
            }
            let message = format!(
                "{} reaches xdg-terminal-exec in the {session} session, which passes over `{}` at {}:{}: {} ({})",
                result.path.words(),
                skipped.text,
                skipped.path,
                skipped.line,
                reason_text(skipped.reason),
                skipped.reason
            );
            out.push(advice(
                Severity::Warning,
                &sessions,
                message,
                &[skipped.item()],
                "Remove the line, or make the entry it names usable (install the terminal, or fix the entry); the lists are read before the fallback.",
            ));
        }
    }
    // unresolved: the earliest path that reaches the helper and finds
    // nothing names the script; the earliest consulting path that finds
    // nothing words the message.
    let nothing = |r: &resolver::Resolved| r.settled == Settled::Nothing;
    let reached = terminals
        .paths
        .iter()
        .find(|p| p.reached.is_some() && terminals.resolution(p.path.scope()).is_some_and(nothing));
    if let Some(reached) = reached {
        let script = reached.reached.clone().unwrap_or_default();
        let (words, rules) = consulting
            .iter()
            .find(|(_, r)| nothing(r))
            .map_or((reached.path.words(), RuleSet::Newest), |(p, r)| {
                (p.path.words(), r.rules)
            });
        let (note, why) = if rules == RuleSet::Snapshot {
            (
                "xterm not on PATH",
                "this version's fallback program xterm is not on PATH",
            )
        } else {
            (
                "no applicable entry",
                "no list names an entry that applies, and no terminal entry is left for its fallback",
            )
        };
        let message = format!(
            "{words} reaches xdg-terminal-exec in the {session} session, which finds no terminal: {why}, so nothing opens"
        );
        let item = Item {
            path: script,
            line: None,
            note: note.to_owned(),
        };
        out.push(advice(
            Severity::Error,
            &sessions,
            message,
            &[item],
            format!("Install a terminal, or name an installed one in {USER_LIST}."),
        ));
    }
    // undefined.
    let undefined = consulting.iter().find_map(|(p, r)| match &r.settled {
        Settled::Undefined(candidates) => Some((p, candidates)),
        _ => None,
    });
    if let Some((result, candidates)) = undefined {
        let script = result.consulted.clone().unwrap_or_default();
        let labels: Vec<String> = candidates.iter().map(Picked::label).collect();
        let message = format!(
            "{} reaches xdg-terminal-exec in the {session} session, whose fallback leaves {} candidates ({}), so which terminal opens is not determined",
            result.path.words(),
            candidates.len(),
            labels.join(", ")
        );
        out.push(advice(
            Severity::Warning,
            &sessions,
            message,
            &undefined_items(&script, candidates),
            format!("Name the terminal you want in {USER_LIST}."),
        ));
    }
}

/// `ignored`: a `TERMINAL` value ilia passes over.
fn ignored(terminals: &SessionTerminals, out: &mut Vec<Proposal>) {
    let Some(ignored) = &terminals.ignored else {
        return;
    };
    let why = match ignored.reason {
        "whitespace" => "the value holds whitespace, and ilia never splits it into words",
        "relative" => "the value is a relative path",
        "not-on-path" => "no directory of the session's PATH holds that program",
        _ => "the value names something that is not an executable regular file",
    };
    let message = format!(
        "{} ignores TERMINAL={} in the {} session (set at {}): {why}, so ilia moves on to its next source",
        LaunchPath::Ilia.words(),
        ignored.value,
        terminals.session,
        place(&ignored.item)
    );
    out.push(advice(
        Severity::Warning,
        &[terminals.session],
        message,
        std::slice::from_ref(&ignored.item),
        "Set TERMINAL to one program: a name on the session's PATH or the absolute path of the terminal, without options.",
    ));
}

/// The parity advice for two sides that disagree.
const PARITY: &str = "Make both open the same terminal: change the deciding line of the side that is not the terminal you want.";

/// `differs` within a session: Super+Enter against ilia.
fn differs_within(terminals: &SessionTerminals, out: &mut Vec<Proposal>) {
    let left = terminals.path(LaunchPath::SuperEnter).terminal();
    let right = terminals.path(LaunchPath::Ilia).terminal();
    let (Some(left), Some(right)) = (left, right) else {
        return;
    };
    if left.program == right.program {
        return;
    }
    let message = format!(
        "{} in the {} session opens `{}` (decided at {}), whereas {} opens `{}` (decided at {})",
        LaunchPath::SuperEnter.words(),
        terminals.session,
        left.program,
        place(&left.evidence[0]),
        LaunchPath::Ilia.words(),
        right.program,
        place(&right.evidence[0])
    );
    let items = [left.evidence[0].clone(), right.evidence[0].clone()];
    out.push(advice(
        Severity::Info,
        &[terminals.session],
        message,
        &items,
        PARITY,
    ));
}

/// `differs` across the sessions: each path against its counterpart.
fn differs_across(sessions: &[SessionTerminals], out: &mut Vec<Proposal>) {
    let x11 = sessions.iter().find(|s| s.session == Session::I3);
    let wayland = sessions.iter().find(|s| s.session == Session::Sway);
    let (Some(x11), Some(wayland)) = (x11, wayland) else {
        return;
    };
    for path in LaunchPath::ALL {
        let (Some(left), Some(right)) = (x11.path(path).terminal(), wayland.path(path).terminal())
        else {
            continue;
        };
        if left.program == right.program {
            continue;
        }
        let message = format!(
            "{} opens `{}` in the i3 session (decided at {}), whereas it opens `{}` in the sway session (decided at {})",
            path.words(),
            left.program,
            place(&left.evidence[0]),
            right.program,
            place(&right.evidence[0])
        );
        let items = [left.evidence[0].clone(), right.evidence[0].clone()];
        out.push(advice(
            Severity::Info,
            &[Session::I3, Session::Sway],
            message,
            &items,
            PARITY,
        ));
    }
}

#[cfg(test)]
mod tests;
