//! The `bar` command: what each session's bar loads, read from files only.
//! It writes nothing.

use std::collections::BTreeMap;

use doctor_checks::bar::{I3Bar, i3_bar, sway_bar};
use doctor_core::i3status_rs::StatusConfig;
use doctor_core::i3xrocks::Outcome;
use doctor_core::resources::Resources;
use doctor_core::{ExitStatus, RootFs, Session};
use serde::Serialize;

use crate::Failure;
use crate::cli::{Global, SessionArg};

/// Version of the `bar --json` document.
const SCHEMA_VERSION: u32 = 1;

#[derive(Serialize)]
struct FileErrorDoc {
    line: Option<u32>,
    reason: &'static str,
}

#[derive(Serialize)]
struct FileDoc<'a> {
    path: &'a str,
    outcome: &'static str,
    error: Option<FileErrorDoc>,
}

#[derive(Serialize)]
struct BlockDoc<'a> {
    name: &'a str,
    path: &'a str,
    line: u32,
    properties: &'a BTreeMap<String, String>,
}

#[derive(Serialize)]
struct DroppedDoc<'a> {
    path: &'a str,
    line: u32,
}

#[derive(Serialize)]
struct I3Doc<'a> {
    command: &'a str,
    user_dir: &'a str,
    package_dir: &'a str,
    read: &'a [String],
    files: Vec<FileDoc<'a>>,
    blocks: Vec<BlockDoc<'a>>,
    dropped: Vec<DroppedDoc<'a>>,
    /// Whether the bar shows i3xrocks' single error entry.
    fatal: bool,
}

impl<'a> From<&'a I3Bar> for I3Doc<'a> {
    fn from(model: &'a I3Bar) -> Self {
        let bar = &model.bar;
        I3Doc {
            command: &model.command,
            user_dir: &bar.user_dir,
            package_dir: &bar.package_dir,
            read: &bar.read,
            files: bar
                .files
                .iter()
                .map(|f| {
                    let (outcome, error) = match f.outcome {
                        Outcome::Loaded => ("loaded", None),
                        Outcome::NotRead => ("not-read", None),
                        Outcome::Failed(failure) => (
                            "failed",
                            Some(FileErrorDoc {
                                line: failure.line,
                                reason: failure.reason.as_str(),
                            }),
                        ),
                    };
                    FileDoc {
                        path: &f.path,
                        outcome,
                        error,
                    }
                })
                .collect(),
            blocks: bar
                .blocks
                .iter()
                .map(|b| BlockDoc {
                    name: &b.name,
                    path: &b.path,
                    line: b.line,
                    properties: &b.properties,
                })
                .collect(),
            dropped: bar
                .files
                .iter()
                .filter_map(|f| {
                    Some(DroppedDoc {
                        path: &f.path,
                        line: f.dropped?,
                    })
                })
                .collect(),
            fatal: bar.fatal,
        }
    }
}

#[derive(Serialize)]
struct StatusErrorDoc<'a> {
    path: &'a str,
    line: Option<u32>,
    message: &'a str,
}

#[derive(Serialize)]
struct StatusBlockDoc<'a> {
    block: &'a str,
    index: usize,
    line: u32,
    settings: serde_json::Value,
}

#[derive(Serialize)]
struct SwayDoc<'a> {
    config: &'a str,
    outcome: &'static str,
    error: Option<StatusErrorDoc<'a>>,
    blocks: Vec<StatusBlockDoc<'a>>,
}

impl<'a> From<&'a StatusConfig> for SwayDoc<'a> {
    fn from(config: &'a StatusConfig) -> Self {
        SwayDoc {
            config: config.path.as_deref().unwrap_or(&config.name),
            outcome: config.outcome.as_str(),
            error: config.refusal.as_ref().map(|r| StatusErrorDoc {
                path: &r.path,
                line: r.line,
                message: &r.message,
            }),
            blocks: config
                .blocks
                .iter()
                .map(|b| StatusBlockDoc {
                    block: &b.block,
                    index: b.index,
                    line: b.line,
                    settings: b.settings_json(),
                })
                .collect(),
        }
    }
}

/// The document; a session left out is not selected, `null` is a bar that
/// is not modelled.
#[derive(Serialize)]
struct Document<'a> {
    schema_version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    i3: Option<Option<I3Doc<'a>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sway: Option<SwayDoc<'a>>,
}

pub fn bar(global: &Global, session: SessionArg) -> Result<ExitStatus, Failure> {
    let fs = RootFs::new(&global.root).map_err(|e| Failure::Error(e.to_string()))?;
    let home = crate::home(global).map(|h| h.to_string_lossy().trim_end_matches('/').to_owned());
    let home = home.as_deref();
    let error = |e: doctor_core::FsError| Failure::Error(e.to_string());
    let resources = Resources::load(&fs, home).map_err(error)?;
    let wanted = |s: Session| session.session().is_none_or(|only| only == s);
    let i3 = wanted(Session::I3)
        .then(|| i3_bar(&fs, &resources, home))
        .transpose()
        .map_err(error)?;
    let sway = wanted(Session::Sway)
        .then(|| sway_bar(&fs, &resources, home))
        .transpose()
        .map_err(error)?;
    if global.json {
        crate::print_json(&Document {
            schema_version: SCHEMA_VERSION,
            i3: i3.as_ref().map(|model| model.as_ref().map(I3Doc::from)),
            sway: sway.as_ref().map(SwayDoc::from),
        })?;
    } else {
        if let Some(model) = &i3 {
            print_i3(model.as_ref());
        }
        if let Some(config) = &sway {
            print_sway(config);
        }
    }
    Ok(ExitStatus::Clean)
}

fn print_i3(model: Option<&I3Bar>) {
    let Some(model) = model else {
        println!("i3: the status command is not the shipped i3xrocks form; not modelled");
        return;
    };
    let bar = &model.bar;
    println!("i3: {}", model.command);
    println!("  reads {}", bar.read.join(", then "));
    for file in &bar.files {
        match file.outcome {
            Outcome::Loaded => println!("  loaded {}", file.path),
            Outcome::NotRead => println!("  not read {}", file.path),
            Outcome::Failed(failure) => match failure.line {
                Some(line) => println!(
                    "  failed {} at line {line}: {}",
                    file.path,
                    failure.reason.as_str()
                ),
                None => println!("  failed {}: {}", file.path, failure.reason.as_str()),
            },
        }
        if let Some(line) = file.dropped {
            println!("    line {line} has no newline and is lost");
        }
    }
    if bar.fatal {
        println!("  the bar shows a single error entry");
    }
    for block in &bar.blocks {
        println!("  [{}] {}:{}", block.name, block.path, block.line);
        for (key, value) in &block.properties {
            println!("    {key}={value}");
        }
    }
}

fn print_sway(config: &StatusConfig) {
    println!(
        "sway: {} ({})",
        config.path.as_deref().unwrap_or(&config.name),
        config.outcome.as_str()
    );
    if let Some(refusal) = &config.refusal {
        match refusal.line {
            Some(line) => println!("  {}:{line}: {}", refusal.path, refusal.message),
            None => println!("  {}: {}", refusal.path, refusal.message),
        }
    }
    for block in &config.blocks {
        println!(
            "  {} (block {}, line {})",
            block.block,
            block.index + 1,
            block.line
        );
    }
}
