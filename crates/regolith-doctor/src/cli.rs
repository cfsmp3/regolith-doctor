//! Command-line definition.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use doctor_core::{Area, CheckId, Session};

pub use crate::compare::CompareArea;

/// Diagnose Regolith Desktop problems and fix them where it is safe.
#[derive(Debug, Parser)]
#[command(name = "regolith-doctor", version, about, propagate_version = true)]
pub struct Cli {
    /// Global options.
    #[command(flatten)]
    pub global: Global,
    /// What to do.
    #[command(subcommand)]
    pub command: Command,
}

/// Options shared by every command.
#[derive(Debug, Args)]
pub struct Global {
    /// Inspect the system rooted at DIR; every file is read relative to it
    #[arg(long, global = true, value_name = "DIR", default_value = "/")]
    pub root: PathBuf,
    /// The user's home directory, as a path inside the root
    #[arg(long, global = true, value_name = "DIR")]
    pub home: Option<PathBuf>,
    /// The user whose configuration is inspected
    #[arg(long, global = true, value_name = "NAME")]
    pub user: Option<String>,
    /// Judge the session recorded with `snapshot save DIR` instead of the running one
    #[arg(long, global = true, value_name = "DIR")]
    pub snapshot: Option<PathBuf>,
    /// Print machine-readable JSON instead of text
    #[arg(long, global = true)]
    pub json: bool,
    /// Never use colour in text output
    #[arg(long, global = true)]
    pub no_color: bool,
}

/// Session selector used by several commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SessionArg {
    /// The X11 session (i3).
    I3,
    /// The Wayland session (sway).
    Sway,
    /// Both sessions.
    Both,
}

impl SessionArg {
    /// The single session to filter on, or `None` for both.
    pub fn session(self) -> Option<Session> {
        match self {
            SessionArg::I3 => Some(Session::I3),
            SessionArg::Sway => Some(Session::Sway),
            SessionArg::Both => None,
        }
    }
}

/// Subcommands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run checks and print findings
    Check {
        /// Only checks in this area (repeatable), for example `apt`
        #[arg(long, value_name = "AREA")]
        area: Vec<Area>,
        /// Only this check (repeatable), for example `ENV-001`
        #[arg(long, value_name = "ID")]
        id: Vec<CheckId>,
        /// Only checks for this session
        #[arg(long, value_enum, default_value_t = SessionArg::Both)]
        session: SessionArg,
    },
    /// Explain a check, or answer a "how do I change X" topic
    Explain {
        /// A check id such as `ENV-001`, or a topic
        topic: String,
    },
    /// Show how each session's environment, autostart entries, portal backends and notification owners are put together
    Session {
        /// Session to show
        #[arg(long, value_enum, default_value_t = SessionArg::Both)]
        session: SessionArg,
        /// Only these variables
        #[arg(value_name = "VAR")]
        vars: Vec<String>,
    },
    /// Show effective Xresources values and where each one was set
    Keys {
        /// Session to resolve for
        #[arg(long, value_enum, default_value_t = SessionArg::Both)]
        session: SessionArg,
        /// Only these keys, in this order (plain names, no `*` or `?`)
        #[arg(value_name = "KEY")]
        keys: Vec<String>,
    },
    /// Show the effective GSettings values per session and where each one comes from
    Settings {
        /// Session to resolve for
        #[arg(long, value_enum, default_value_t = SessionArg::Both)]
        session: SessionArg,
        /// Only this schema; a relocatable schema as SCHEMA:PATH
        schema: Option<String>,
        /// Only this key of the schema
        key: Option<String>,
    },
    /// Show what each session's bar loads and where each entry comes from
    Bar {
        /// Session to show
        #[arg(long, value_enum, default_value_t = SessionArg::Both)]
        session: SessionArg,
    },
    /// Show the keyboard layouts each session settles on and what every key types
    Keyboard {
        /// Session to resolve for (ignored with --layout)
        #[arg(long, value_enum, default_value_t = SessionArg::Both)]
        session: SessionArg,
        /// Compile these comma-separated layouts instead of a session's
        #[arg(long, value_name = "L")]
        layout: Option<String>,
        /// Variants by position, with --layout
        #[arg(long, value_name = "V", requires = "layout")]
        variant: Option<String>,
        /// Comma-separated XKB options, with --layout
        #[arg(long, value_name = "O", requires = "layout")]
        options: Option<String>,
        /// Keyboard model, with --layout
        #[arg(long, value_name = "M", requires = "layout")]
        model: Option<String>,
    },
    /// Show the files, variables, bindings, bars and execs each window manager reads
    Config {
        /// Session to show
        #[arg(long, value_enum, default_value_t = SessionArg::Both)]
        session: SessionArg,
    },
    /// Apply fixes for findings
    Fix {
        /// Show what would change, as a patch, without changing anything
        #[arg(long)]
        dry_run: bool,
        /// Only fixes for this check (repeatable)
        #[arg(long, value_name = "ID")]
        id: Vec<CheckId>,
        /// Apply guided fixes without asking
        #[arg(long)]
        yes: bool,
        /// Apply exactly the plan `fix --dry-run --json` wrote to FILE, or nothing
        #[arg(long, value_name = "FILE", conflicts_with = "id")]
        plan: Option<PathBuf>,
    },
    /// Undo an applied fix transaction
    Undo {
        /// Transaction id; the newest applied one when omitted
        txid: Option<String>,
    },
    /// List fix transactions
    History,
    /// Ask i3 and sway themselves to validate the configuration (not implemented yet)
    Validate {
        /// Session to validate
        #[arg(long, value_enum, default_value_t = SessionArg::Both)]
        session: SessionArg,
    },
    /// Show what the running session reports: configuration, outputs, workspaces, bars, resources, bus, units and journal
    Live {
        /// Session to show
        #[arg(long, value_enum, default_value_t = SessionArg::Both)]
        session: SessionArg,
    },
    /// Record what the running session reports, for replay with --snapshot
    Snapshot {
        /// Snapshot action.
        #[command(subcommand)]
        action: SnapshotAction,
    },
    /// Show what changed for Regolith between two systems: two roots, two snapshots, or a root with its snapshot
    Compare {
        /// The "before" side: a root directory, or a directory holding `snapshot.json`
        #[arg(long, value_name = "SIDE")]
        from: PathBuf,
        /// The "after" side: a root directory, or a directory holding `snapshot.json`
        #[arg(long, value_name = "SIDE")]
        to: PathBuf,
        /// Replay the session recorded in DIR for the "before" root
        #[arg(long, value_name = "DIR")]
        from_snapshot: Option<PathBuf>,
        /// Replay the session recorded in DIR for the "after" root
        #[arg(long, value_name = "DIR")]
        to_snapshot: Option<PathBuf>,
        /// Only this area (repeatable)
        #[arg(long, value_enum, value_name = "AREA")]
        area: Vec<CompareArea>,
        /// Only per-session changes about this session
        #[arg(long, value_enum, default_value_t = SessionArg::Both)]
        session: SessionArg,
        /// Every package, source entry and settings row, not only the ones that concern Regolith
        #[arg(long)]
        all: bool,
    },
    /// Foretell what an Ubuntu release upgrade to CODENAME would do to Regolith
    UpgradeCheck {
        /// The release to upgrade to, by codename, for example `stonking`
        /// (required; checked after `--snapshot` and `--user`)
        #[arg(long, value_name = "CODENAME")]
        to: Option<String>,
        /// The directory holding the target release's `*_Packages` lists, on this machine
        #[arg(long, value_name = "DIR")]
        lists: Option<PathBuf>,
    },
    /// Print a support report for bug reports: what regolith-diagnostic prints, then the findings, with private data replaced
    Report {
        /// Sessions to report; by default the running session's type, else the installed sessions
        #[arg(long, value_enum)]
        session: Option<SessionArg>,
        /// Keep user names, home paths, host names, addresses and secrets
        #[arg(long, conflicts_with = "redact")]
        no_redact: bool,
        /// Replace user names, home paths, host names, addresses and secrets (the default)
        #[arg(long)]
        redact: bool,
        /// Write the report as a gzip-compressed tar bundle to FILE, which must not exist
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
}

/// `snapshot` subcommands.
#[derive(Debug, Subcommand)]
pub enum SnapshotAction {
    /// Save a snapshot into DIR, which must not exist or be empty
    Save {
        /// Directory to write
        dir: PathBuf,
    },
}

impl Command {
    /// The command's name, for messages.
    pub fn name(&self) -> &'static str {
        match self {
            Command::Check { .. } => "check",
            Command::Explain { .. } => "explain",
            Command::Session { .. } => "session",
            Command::Keys { .. } => "keys",
            Command::Settings { .. } => "settings",
            Command::Bar { .. } => "bar",
            Command::Keyboard { .. } => "keyboard",
            Command::Config { .. } => "config",
            Command::Fix { .. } => "fix",
            Command::Undo { .. } => "undo",
            Command::History => "history",
            Command::Validate { .. } => "validate",
            Command::Live { .. } => "live",
            Command::Snapshot { .. } => "snapshot save",
            Command::Compare { .. } => "compare",
            Command::UpgradeCheck { .. } => "upgrade-check",
            Command::Report { .. } => "report",
        }
    }
}
