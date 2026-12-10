//! `regolith-doctor-gtk`: a GTK 4 window over the doctor's core.
//!
//! The window shows the findings `check` reports, the detail of one
//! finding, the plan `fix --dry-run` makes and the transactions `history`
//! lists, and applies and undoes fixes through the same engine as the
//! command line. It holds no check logic of its own.

mod doctor;
#[cfg(test)]
mod fixtures;
mod view;
mod window;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, ValueEnum};
use doctor_core::Session;

use doctor::Target;

/// The exit status of a usage error, as for `regolith-doctor`.
const USAGE: u8 = 3;
/// The exit status for an option that is not implemented yet.
const NOT_IMPLEMENTED: u8 = 4;

/// A window that shows what regolith-doctor finds and applies its fixes.
#[derive(Debug, Parser)]
#[command(name = "regolith-doctor-gtk", version, about)]
struct Cli {
    /// Inspect the system rooted at DIR; every file is read relative to it
    #[arg(long, value_name = "DIR", default_value = "/")]
    root: PathBuf,
    /// The user's home directory, as a path inside the root
    #[arg(long, value_name = "DIR")]
    home: Option<PathBuf>,
    /// The user whose configuration is inspected (not implemented yet)
    #[arg(long, value_name = "NAME")]
    user: Option<String>,
    /// Judge the session recorded with `regolith-doctor snapshot save DIR`
    #[arg(long, value_name = "DIR")]
    snapshot: Option<PathBuf>,
    /// The session filter the window starts with
    #[arg(long, value_enum, default_value_t = SessionArg::Both)]
    session: SessionArg,
}

/// The `--session` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum SessionArg {
    /// The X11 session (i3).
    I3,
    /// The Wayland session (sway).
    Sway,
    /// Both sessions.
    Both,
}

impl SessionArg {
    fn session(self) -> Option<Session> {
        match self {
            SessionArg::I3 => Some(Session::I3),
            SessionArg::Sway => Some(Session::Sway),
            SessionArg::Both => None,
        }
    }
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => {
            // Help and the version go to standard output and exit 0; usage
            // errors exit with the doctor's usage status and open no window.
            let _ = e.print();
            return if e.use_stderr() {
                ExitCode::from(USAGE)
            } else {
                ExitCode::SUCCESS
            };
        }
    };
    start(cli, gtk::init)
}

/// The window for the options given, after the refusals the command line
/// makes too; `init` initializes GTK (`gtk::init`, or a stand-in in tests).
fn start(cli: Cli, init: fn() -> Result<(), gtk::glib::BoolError>) -> ExitCode {
    if cli.user.is_some() {
        eprintln!("regolith-doctor-gtk: --user is not implemented yet");
        return ExitCode::from(NOT_IMPLEMENTED);
    }
    let target = match Target::new(&cli.root, cli.home.as_deref(), cli.snapshot.as_deref()) {
        Ok(target) => target,
        Err(message) => {
            eprintln!("regolith-doctor-gtk: {message}");
            return ExitCode::from(USAGE);
        }
    };
    // GTK gets no command-line arguments: the options above are the
    // program's own, and it never opens files or remote instances.
    gtk::glib::set_prgname(Some("regolith-doctor-gtk"));
    if let Err(e) = init() {
        eprintln!("regolith-doctor-gtk: cannot open a display: {e}");
        return ExitCode::from(USAGE);
    }
    let status = window::run(target, cli.session.session());
    ExitCode::from(if status == 0 { 0 } else { USAGE })
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("regolith-doctor-gtk").chain(args.iter().copied()))
    }

    #[test]
    fn takes_the_global_options_and_a_session() {
        let cli = parse(&[
            "--root",
            "/srv/tree",
            "--home",
            "/home/user",
            "--snapshot",
            "/srv/snap",
            "--session",
            "sway",
        ])
        .unwrap();
        assert_eq!(cli.root, PathBuf::from("/srv/tree"));
        assert_eq!(cli.home, Some(PathBuf::from("/home/user")));
        assert_eq!(cli.snapshot, Some(PathBuf::from("/srv/snap")));
        assert_eq!(cli.session.session(), Some(Session::Sway));
        let i3 = parse(&["--session", "i3"]).unwrap();
        assert_eq!(i3.session.session(), Some(Session::I3));
    }

    #[test]
    fn the_desktop_entry_is_named_for_the_application_id_and_starts_this_program() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("data")
            .join(format!("{}.desktop", window::APP_ID));
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.first(), Some(&"[Desktop Entry]"), "{text}");
        for line in [
            "Type=Application",
            "Exec=regolith-doctor-gtk",
            "TryExec=regolith-doctor-gtk",
            "StartupWMClass=regolith-doctor-gtk",
            "Name=Regolith Doctor",
        ] {
            assert!(lines.contains(&line), "{line} missing: {text}");
        }
    }

    #[test]
    fn defaults_to_the_root_and_both_sessions() {
        let cli = parse(&[]).unwrap();
        assert_eq!(cli.root, PathBuf::from("/"));
        assert_eq!(cli.session.session(), None);
    }

    #[test]
    fn help_and_version_are_not_errors_but_anything_else_unknown_is() {
        assert!(!parse(&["--help"]).unwrap_err().use_stderr());
        let version = parse(&["--version"]).unwrap_err();
        assert!(!version.use_stderr());
        assert_eq!(
            version.to_string(),
            format!("regolith-doctor-gtk {}\n", env!("CARGO_PKG_VERSION"))
        );
        for args in [
            &["--json"][..],
            &["check"],
            &["--session", "gnome"],
            &["--root"],
        ] {
            assert!(parse(args).unwrap_err().use_stderr(), "{args:?}");
        }
    }

    #[test]
    fn another_user_a_bad_root_and_no_display_are_refused_before_the_window() {
        let root = crate::fixtures::tree();
        let root = root.root().to_str().unwrap().to_owned();
        let user = parse(&["--root", &root, "--user", "alice"]).unwrap();
        assert_eq!(start(user, gtk::init), ExitCode::from(NOT_IMPLEMENTED));
        let missing = parse(&["--root", "/nonexistent/root"]).unwrap();
        assert_eq!(start(missing, gtk::init), ExitCode::from(USAGE));
        let no_display = || Err(gtk::glib::bool_error!("no display"));
        let cli = parse(&["--root", &root]).unwrap();
        assert_eq!(start(cli, no_display), ExitCode::from(USAGE));
    }

    #[test]
    fn accepts_user() {
        assert_eq!(
            parse(&["--user", "alice"]).unwrap().user.as_deref(),
            Some("alice")
        );
    }
}
