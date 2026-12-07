//! BAR-002: programs the bar's blocks start.
//!
//! The commands are each i3xrocks block's `command`, each i3status-rs
//! `custom` block's `command` and `cycle`, and every i3status-rs block's
//! `if_command`, with `$BLOCK_NAME`, `${BLOCK_NAME}`, `$BLOCK_INSTANCE` and
//! `${BLOCK_INSTANCE}` replaced. A built-in i3status-rs block that only
//! works with a Regolith program running counts as running it when it has
//! no `if_command` (the `rofication` block needs `rofication-daemon`). A
//! program that cannot be found is an error; one found in an installed
//! package whose `Depends` are not all installed is a warning naming what
//! to install.

use doctor_core::fix::Proposal;
use doctor_core::i3status_rs::Outcome;
use doctor_core::program::{self, Program};
use doctor_core::{CheckError, Evidence, FixClass, Session, Severity};
use toml::Value;

use super::BarPrograms;
use crate::desktop::{Desktop, at, finding};

/// Built-in i3status-rs blocks that read the socket of a Regolith program,
/// with that program and the package that ships it. Without the program the
/// block shows "Failed to connect to socket"; Regolith's own configuration
/// guards it with `if_command = "command -v <program>"`, which hides it.
const DAEMON_BLOCKS: [(&str, &str, &str); 1] =
    [("rofication", "rofication-daemon", "regolith-rofication")];

/// The `key` of a block's built-in need for a program.
const DAEMON: &str = "daemon";

/// One command a block runs.
struct Command {
    session: Session,
    block: String,
    key: &'static str,
    command: String,
    evidence: Evidence,
}

pub(super) fn evaluate(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    let mut commands = Vec::new();
    if desktop.installed(Session::I3) {
        if let Some(model) = desktop.i3_bar()? {
            for block in &model.bar.blocks {
                let Some(command) = block.get("command") else {
                    continue;
                };
                let instance = block.get("instance").unwrap_or("");
                let (path, line) = block.origin("command").unwrap_or((&block.path, block.line));
                commands.push(Command {
                    session: Session::I3,
                    block: block.name.clone(),
                    key: "command",
                    command: substitute(command, &block.name, instance),
                    evidence: at(
                        path,
                        Some(line),
                        format!("the command of the block [{}]", block.name),
                    ),
                });
            }
        }
    }
    if desktop.installed(Session::Sway) {
        let config = desktop.sway_bar()?;
        if let (Outcome::Loaded, Some(path)) = (config.outcome, &config.path) {
            for block in &config.blocks {
                let mut found: Vec<(&'static str, String)> = Vec::new();
                if block.block == "custom" {
                    if let Some(command) = block.string("command") {
                        found.push(("command", command.to_owned()));
                    }
                    if let Some(Value::Array(cycle)) = block.settings.get("cycle") {
                        found.extend(
                            cycle
                                .iter()
                                .filter_map(Value::as_str)
                                .map(|c| ("cycle", c.to_owned())),
                        );
                    }
                }
                if let Some(command) = block.string("if_command") {
                    found.push(("if_command", command.to_owned()));
                } else if let Some((_, program, _)) = DAEMON_BLOCKS
                    .iter()
                    .find(|(name, _, _)| *name == block.block)
                {
                    found.push((DAEMON, (*program).to_owned()));
                }
                let instance = block.string("instance").unwrap_or("");
                for (key, command) in found {
                    commands.push(Command {
                        session: Session::Sway,
                        block: block.block.clone(),
                        key,
                        command: substitute(&command, &block.block, instance),
                        evidence: at(
                            path,
                            Some(block.line),
                            if key == DAEMON {
                                format!("the block {} (number {})", block.block, block.index + 1)
                            } else {
                                format!(
                                    "the {key} of the block {} (number {})",
                                    block.block,
                                    block.index + 1
                                )
                            },
                        ),
                    });
                }
            }
        }
    }
    let mut out = Vec::new();
    for c in commands {
        match program::resolve(&desktop.cx.fs, &c.command, desktop.home())? {
            Program::Missing(name) if c.key == DAEMON => {
                let package = DAEMON_BLOCKS
                    .iter()
                    .find(|(_, program, _)| *program == name)
                    .map_or("", |(_, _, package)| *package);
                out.push(Proposal::manual(finding(
                    BarPrograms::ID,
                    Severity::Error,
                    FixClass::ReportOnly,
                    &[c.session],
                    format!(
                        "The bar block {} needs {name}, which is not installed: the bar shows \"Failed to connect to socket\" in its place",
                        c.block
                    ),
                    vec![c.evidence],
                    format!(
                        "Install {package}, remove the block, or give it `if_command = \"command -v {name}\"` as Regolith's own configuration does, which hides it while {name} is missing."
                    ),
                )))
            }
            Program::Missing(name) => out.push(Proposal::manual(finding(
                BarPrograms::ID,
                Severity::Error,
                FixClass::ReportOnly,
                &[c.session],
                format!(
                    "The {} of the bar block {} runs {name}, which is not installed",
                    c.key, c.block
                ),
                vec![c.evidence],
                format!(
                    "Install the package that provides {name}, or change the block's {}.",
                    c.key
                ),
            ))),
            Program::Found(path) => {
                let Some(package) = desktop.owner(&path)? else {
                    continue;
                };
                let missing = desktop.unmet_depends(&package)?;
                if missing.is_empty() {
                    continue;
                }
                let list = missing.join(", ");
                out.push(Proposal::manual(finding(
                    BarPrograms::ID,
                    Severity::Warning,
                    FixClass::ReportOnly,
                    &[c.session],
                    format!(
                        "The bar block {} runs {path} from {package}, whose dependencies are not all installed: install {list}",
                        c.block
                    ),
                    vec![c.evidence, Evidence::file(&path).with_note(format!("shipped by {package}"))],
                    format!("Install {list}."),
                )));
            }
            Program::Builtin | Program::Unknown => {}
        }
    }
    Ok(out)
}

/// Replaces the block variables i3xrocks and i3status-rs set.
fn substitute(command: &str, name: &str, instance: &str) -> String {
    command
        .replace("${BLOCK_NAME}", name)
        .replace("$BLOCK_NAME", name)
        .replace("${BLOCK_INSTANCE}", instance)
        .replace("$BLOCK_INSTANCE", instance)
}
