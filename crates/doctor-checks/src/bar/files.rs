//! BAR-001: what i3xrocks loads from its folders on X11.
//!
//! - error: a user file that breaks, with the files it kept from loading
//!   and the shipped folder read instead;
//! - warning: a user folder that loads no block, which leaves the bar
//!   empty;
//! - warning: a user file whose last line is lost for want of a newline
//!   (fixed by adding it);
//! - warning: a user file with no section that sets a global an earlier
//!   file set, so every later block gets its value (a block written without
//!   its `[name]` line);
//! - warning: a leftover name in a folder that is read (a user one is moved
//!   to `~/.config/regolith3/i3xrocks/disabled/`, which also settles a lost
//!   last line in it; a shipped one needs root);
//! - info: a user folder that loads completely and hides the shipped
//!   blocks (an empty one too, next to its warning), while the shipped
//!   folder holds blocks.

use doctor_core::fix::{Edit, FileEdit, Proposal, Reason, Repair};
use doctor_core::i3xrocks::{Bar, Entry, Failure, Outcome, is_leftover};
use doctor_core::{CheckError, FixClass, Session, Severity};

use super::{BarFiles, model::Model};
use crate::desktop::{Desktop, at, finding};

/// Where user leftovers go.
const DISABLED: &str = ".config/regolith3/i3xrocks/disabled";

pub(super) fn evaluate(
    desktop: &mut Desktop<'_>,
    model: &mut Model,
) -> Result<Vec<Proposal>, CheckError> {
    let Some(home) = desktop.home().map(str::to_owned) else {
        return Ok(Vec::new());
    };
    if !desktop.installed(Session::I3) {
        return Ok(Vec::new());
    }
    let Some(model) = model.i3(desktop)? else {
        return Ok(Vec::new());
    };
    let bar = &model.bar;
    let layered = model.layered;
    let mut out = Vec::new();
    let user_files: Vec<&Entry> = bar.files.iter().filter(|f| f.user).collect();
    let move_to = |entry: &Entry| format!("{home}/{DISABLED}/{}", entry.name);

    for broken in bar.files.iter().filter(|file| file.user || layered) {
        if let Outcome::Failed(failure) = broken.outcome {
            out.push(if layered {
                layered_failure(broken, failure)
            } else {
                broken_file(bar, broken, failure)
            });
        }
    }
    out.extend(sectionless_globals(bar, layered));
    let user_read = bar.read.contains(&bar.user_dir);
    let user_complete = user_read
        && !user_files
            .iter()
            .any(|f| matches!(f.outcome, Outcome::Failed(_)));
    if user_complete && !layered {
        let user_blocks = bar.blocks.iter().filter(|b| b.user).count();
        let shipped = Bar::shipped_blocks(&desktop.cx.fs, &bar.package_dir)?;
        let folder = at(
            &bar.user_dir,
            None,
            "the user folder i3xrocks reads instead of the shipped one",
        );
        if user_blocks == 0 {
            let message = if user_files.is_empty() {
                format!(
                    "The i3xrocks folder {} is empty, so the X11 bar shows nothing",
                    bar.user_dir
                )
            } else {
                format!(
                    "The files of the i3xrocks folder {} define no block, so the X11 bar shows nothing",
                    bar.user_dir
                )
            };
            out.push(Proposal::manual(finding(
                BarFiles::ID,
                Severity::Warning,
                FixClass::Auto,
                &[Session::I3],
                message,
                vec![folder.clone()],
                "Add blocks to the folder, or remove it to get the shipped bar back.",
            )));
        }
        // A folder that loads completely hides the shipped blocks, an empty
        // one included (i3xrocks then shows an empty bar).
        if !shipped.is_empty() {
            let (hidden, verb) = match shipped.len() {
                1 => ("the shipped block".to_owned(), "is"),
                n => (format!("the {n} shipped blocks"), "are"),
            };
            out.push(Proposal::manual(finding(
                BarFiles::ID,
                Severity::Info,
                FixClass::Auto,
                &[Session::I3],
                format!(
                    "The i3xrocks folder {} loads completely, so {hidden} of {} {verb} not shown",
                    bar.user_dir, bar.package_dir
                ),
                vec![
                    folder,
                    at(&bar.package_dir, None, "the shipped folder, not read"),
                ],
                "Copy the shipped blocks you want into the folder.",
            )));
        }
    }

    for entry in &user_files {
        let Some(line) = entry.dropped else { continue };
        let (repair, fix) = if is_leftover(&entry.name) {
            (
                move_repair(entry, &move_to(entry)),
                format!("Move the leftover to {}.", move_to(entry)),
            )
        } else {
            (
                Repair::Edits(vec![FileEdit {
                    path: entry.path.clone(),
                    edit: Edit::EndWithNewline,
                }]),
                "Add the missing newline.".to_owned(),
            )
        };
        out.push(Proposal {
            finding: finding(
                BarFiles::ID,
                Severity::Warning,
                FixClass::Auto,
                &[Session::I3],
                format!(
                    "The last line of {} has no newline, so i3xrocks loses it",
                    entry.path
                ),
                vec![at(&entry.path, Some(line), "the line i3xrocks never reads")],
                fix,
            ),
            repair,
        });
    }

    for folder in &bar.read {
        for entry in bar
            .files
            .iter()
            .filter(|f| f.path.starts_with(&format!("{folder}/")))
        {
            if !is_leftover(&entry.name) {
                continue;
            }
            let (repair, fix) = if entry.user {
                (
                    move_repair(entry, &move_to(entry)),
                    format!("Move it to {}.", move_to(entry)),
                )
            } else {
                (
                    Repair::Refused(Reason::NeedsRoot),
                    "Remove it as root; it is in the shipped folder.".to_owned(),
                )
            };
            out.push(Proposal {
                finding: finding(
                    BarFiles::ID,
                    Severity::Warning,
                    FixClass::Auto,
                    &[Session::I3],
                    format!(
                        "{} is a leftover file, yet i3xrocks reads it as configuration",
                        entry.path
                    ),
                    vec![at(
                        &entry.path,
                        None,
                        "every entry of the folder is read, leftovers included",
                    )],
                    fix,
                ),
                repair,
            });
        }
    }
    Ok(out)
}

/// Globals of user files that define no block and replace a global an
/// earlier file of the folder set, with the blocks after them that take the
/// new value: one warning per line.
fn sectionless_globals(bar: &Bar, layered: bool) -> Vec<Proposal> {
    let mut out = Vec::new();
    for (index, global) in bar.globals.iter().enumerate() {
        if !global.user || bar.blocks.iter().any(|b| b.path == global.path) {
            continue;
        }
        let Some(earlier) = bar.globals[..index].iter().rev().find(|e| {
            (layered || e.user == global.user) && e.key == global.key && e.path != global.path
        }) else {
            continue;
        };
        let taken: Vec<String> = bar
            .blocks
            .iter()
            .filter(|b| b.origin(&global.key) == Some((global.path.as_str(), global.line)))
            .map(|b| format!("[{}]", b.name))
            .collect();
        if taken.is_empty() {
            continue;
        }
        let name = global.path.rsplit('/').next().unwrap_or(&global.path);
        let earlier_name = earlier.path.rsplit('/').next().unwrap_or(&earlier.path);
        out.push(Proposal::manual(finding(
            BarFiles::ID,
            Severity::Warning,
            FixClass::Auto,
            &[Session::I3],
            format!(
                "{name} sets `{}={}` outside any section, so it replaces `{}` of {earlier_name} for every block after it: {}",
                global.key,
                global.value,
                global.key,
                taken.join(", ")
            ),
            vec![
                at(
                    &global.path,
                    Some(global.line),
                    "a property before any [section] line, which i3xrocks makes global",
                ),
                at(&earlier.path, Some(earlier.line), "the global it replaces"),
            ],
            "If the lines belong to one block, put its `[name]` line above them; if they are meant for every block, put them in the folder's first file.",
        )));
    }
    out
}

fn move_repair(entry: &Entry, to: &str) -> Repair {
    Repair::Edits(vec![FileEdit {
        path: entry.path.clone(),
        edit: Edit::Move { to: to.to_owned() },
    }])
}

fn layered_failure(entry: &Entry, failure: Failure) -> Proposal {
    let reason = failure.reason.as_str();
    let skipped = failure
        .line
        .map_or_else(|| "the file".to_owned(), |line| format!("line {line}"));
    Proposal::manual(finding(
        BarFiles::ID,
        Severity::Error,
        FixClass::Auto,
        &[Session::I3],
        format!(
            "i3xrocks skips {skipped} in {} ({reason}); the remaining blocks of both folders still load",
            entry.path
        ),
        vec![at(
            &entry.path,
            failure.line,
            format!("{reason}: {skipped} is skipped"),
        )],
        "Correct the configuration or replace the unreadable file.",
    ))
}

fn broken_file(bar: &Bar, broken: &Entry, failure: Failure) -> Proposal {
    let reason = failure.reason.as_str();
    let mut evidence = vec![at(
        &broken.path,
        failure.line,
        format!("i3xrocks stops here: {reason}"),
    )];
    for skipped in bar
        .files
        .iter()
        .filter(|f| f.user && f.outcome == Outcome::NotRead)
    {
        evidence.push(at(&skipped.path, None, "not read: a file before it broke"));
    }
    let after = if bar.package_dir_exists {
        evidence.push(at(
            &bar.package_dir,
            None,
            "the shipped folder, read after the user blocks that loaded",
        ));
        format!(
            "the shipped blocks of {} follow the user blocks that loaded",
            bar.package_dir
        )
    } else {
        "with no shipped folder the bar shows an error entry".to_owned()
    };
    let at_line = failure
        .line
        .map(|l| format!(" at line {l}"))
        .unwrap_or_default();
    Proposal::manual(finding(
        super::BarFiles::ID,
        Severity::Error,
        FixClass::Auto,
        &[Session::I3],
        format!(
            "i3xrocks cannot read {}{at_line} ({reason}): the user files after it are skipped and {after}",
            broken.path
        ),
        evidence,
        "Correct the line: comments start in the first column, sections are [name] alone on their line, and keys need key=value.",
    ))
}
