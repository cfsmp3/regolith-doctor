//! The `bar` command: what each session's bar loads, read from files, and
//! the status program the sway bar starts. It writes nothing; at the root
//! `/` without a snapshot it asks a status program no package owns its
//! `--version`.

use std::collections::BTreeMap;

use doctor_checks::bar::program::{StatusProgram, sway_programs};
use doctor_checks::bar::{I3Bar, i3_bar, sway_bar};
use doctor_core::i3status_rs::StatusConfig;
use doctor_core::i3xrocks::Outcome;
use doctor_core::resources::Resources;
use doctor_core::{Context, ExitStatus, RootFs, Session};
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

/// The status program of the bar: `null` when the bar does not start
/// i3status-rs.
#[derive(Serialize)]
struct ProgramDoc<'a> {
    command: &'a str,
    path: Option<&'a str>,
    package: Option<&'a str>,
    version: Option<String>,
    version_source: Option<&'static str>,
    doctor: Option<bool>,
}

impl<'a> From<&'a StatusProgram> for ProgramDoc<'a> {
    fn from(program: &'a StatusProgram) -> Self {
        ProgramDoc {
            command: &program.command,
            path: program.path.as_deref(),
            package: program.package.as_deref(),
            version: program.version.map(|v| v.to_string()),
            version_source: program.source.map(|s| s.as_str()),
            doctor: program.has_doctor(),
        }
    }
}

#[derive(Serialize)]
struct SwayDoc<'a> {
    config: &'a str,
    outcome: &'static str,
    error: Option<StatusErrorDoc<'a>>,
    blocks: Vec<StatusBlockDoc<'a>>,
    program: Option<ProgramDoc<'a>>,
}

impl<'a> SwayDoc<'a> {
    fn new(config: &'a StatusConfig, program: Option<&'a StatusProgram>) -> Self {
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
            program: program.map(ProgramDoc::from),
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
    let context = program_context(global, fs.clone());
    let resources = |session| {
        Resources::load_layers(
            &fs,
            &doctor_core::session::settings::Layers::for_context(&context, session),
        )
    };
    let wanted = |s: Session| session.session().is_none_or(|only| only == s);
    let i3 = wanted(Session::I3)
        .then(|| i3_bar(&fs, &resources(Session::I3)?, home))
        .transpose()
        .map_err(error)?;
    let sway = wanted(Session::Sway)
        .then(|| sway_bar(&fs, &resources(Session::Sway)?, home))
        .transpose()
        .map_err(error)?;
    // The bar whose configuration `sway.config` shows: the first sway bar
    // that starts i3status-rs.
    let program = match sway {
        Some(_) => sway_programs(&program_context(global, fs))
            .map_err(|e| Failure::Error(e.to_string()))?
            .into_iter()
            .next(),
        None => None,
    };
    if global.json {
        let doc = Document {
            schema_version: SCHEMA_VERSION,
            i3: i3.as_ref().map(|model| model.as_ref().map(I3Doc::from)),
            sway: sway
                .as_ref()
                .map(|config| SwayDoc::new(config, program.as_ref())),
        };
        crate::print_json(&doc)?;
    } else {
        if let Some(model) = &i3 {
            print_i3(model.as_ref());
        }
        if let Some(config) = &sway {
            print_sway(config, program.as_ref());
        }
    }
    Ok(ExitStatus::Clean)
}

/// The context the status program is looked up in: it may be asked its
/// version only at the root `/` and without a snapshot.
fn program_context(global: &Global, fs: RootFs) -> Context {
    let mut cx = Context::new(fs);
    cx.home = crate::home(global);
    cx.user = global.user.clone();
    if global.snapshot.is_some() {
        cx = cx.without_programs();
    }
    cx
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

fn print_sway(config: &StatusConfig, program: Option<&StatusProgram>) {
    println!(
        "sway: {} ({})",
        config.path.as_deref().unwrap_or(&config.name),
        config.outcome.as_str()
    );
    match program {
        None => println!("  program: the status command does not start i3status-rs"),
        Some(program) => {
            let path = program.path.as_deref().unwrap_or("not found");
            let version = match program.version {
                Some(version) => format!("version {version} from {}", program.version_origin()),
                None => "version unknown".to_owned(),
            };
            let doctor = match program.has_doctor() {
                Some(true) => "has --doctor",
                Some(false) => "no --doctor",
                None => "--doctor unknown",
            };
            println!(
                "  program: {} -> {path}, {version}, {doctor}",
                program.command
            );
        }
    }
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
