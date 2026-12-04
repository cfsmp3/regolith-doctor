//! The `config` command: the window manager configuration of each session
//! (the files read with their packages, the variables, bindings, bars and
//! execs), worked out from the files alone.

use std::collections::BTreeMap;

use doctor_core::wm::{Config, World};
use doctor_core::{ExitStatus, RootFs, Session};
use serde::Serialize;

use crate::Failure;
use crate::cli::{Global, SessionArg};

/// Version of the `config --json` document.
const CONFIG_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Serialize)]
struct ConfigDoc<'a> {
    schema_version: u32,
    sessions: BTreeMap<Session, &'a Config>,
}

pub fn config(global: &Global, session: SessionArg) -> Result<ExitStatus, Failure> {
    let fs = RootFs::new(&global.root).map_err(|e| Failure::Error(e.to_string()))?;
    let home = crate::home(global);
    let world = World::read(&fs, home.as_deref().and_then(|p| p.to_str()));
    let sessions: Vec<Session> = match session.session() {
        Some(one) => vec![one],
        None => vec![Session::I3, Session::Sway],
    };
    let configs: Vec<Config> = sessions.iter().map(|s| world.config(&fs, *s)).collect();
    if global.json {
        let doc = ConfigDoc {
            schema_version: CONFIG_SCHEMA_VERSION,
            sessions: sessions.iter().copied().zip(configs.iter()).collect(),
        };
        crate::print_json(&doc)?;
    } else {
        for config in &configs {
            print_text(config);
        }
    }
    Ok(ExitStatus::Clean)
}

fn print_text(config: &Config) {
    let installed = if config.installed {
        "installed"
    } else {
        "not installed"
    };
    let Some(root) = &config.root else {
        println!("{} ({installed}): no root configuration", config.session);
        println!();
        return;
    };
    let model = match config.model {
        Some(doctor_core::wm::Model::Replacement) => "replacement",
        _ => "additive",
    };
    println!(
        "{} ({installed}): {} ({model} model)",
        config.session, root.path
    );
    println!("  files:");
    for file in &config.files {
        let package = file.package.as_deref().unwrap_or("-");
        println!("    {}  [{package}]", file.path);
        for replaced in &file.replaces {
            println!("      replaces {replaced}");
        }
    }
    if !config.skipped.is_empty() {
        println!("  skipped:");
        for skip in &config.skipped {
            let reason = serde_json::to_value(skip.reason)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default();
            println!("    {}  ({reason})", skip.path);
        }
    }
    println!("  bindings:");
    for b in &config.bindings {
        let mut combo = b.modifiers.clone();
        combo.push(b.key.clone());
        let flags = if b.flags.is_empty() {
            String::new()
        } else {
            format!("{} ", b.flags.join(" "))
        };
        let mode = if b.mode == "default" {
            String::new()
        } else {
            format!("[{}] ", b.mode)
        };
        let same = b
            .same_as
            .as_ref()
            .map(|o| format!("  (same key as {}:{})", o.path, o.line))
            .unwrap_or_default();
        println!(
            "    {mode}{} {flags}{} {}  ({}:{}){same}",
            b.kind.as_str(),
            combo.join("+"),
            b.command,
            b.origin.path,
            b.origin.line
        );
    }
    if !config.bars.is_empty() {
        println!("  bars:");
        for bar in &config.bars {
            let status = bar.status_command.as_deref().unwrap_or("-");
            println!(
                "    {}: {status}  ({}:{})",
                bar.id, bar.origin.path, bar.origin.line
            );
        }
    }
    if !config.execs.is_empty() {
        println!("  execs:");
        for exec in &config.execs {
            println!(
                "    {} ({})  ({}:{})",
                exec.command, exec.program, exec.origin.path, exec.origin.line
            );
        }
    }
    println!();
}
