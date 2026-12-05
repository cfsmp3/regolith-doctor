//! PWR-003: media keys that die on the lock screen, and lock programs.
//!
//! - warning (sway): a brightness or volume keysym with bindings, none of
//!   them carrying `--locked`;
//! - error: the program of `wm.program.lock_i3` (i3) or
//!   `wm.program.lock_sway` (sway) cannot be found, resolved as BAR-002
//!   resolves programs;
//! - info (sway): no binding runs the lock program.

use doctor_core::fix::Proposal;
use doctor_core::program::{self, Program};
use doctor_core::xkb::keysym;
use doctor_core::{CheckError, Evidence, FixClass, Session, Severity};

use super::{LockSafety, SESSIONS};
use crate::desktop::{Desktop, at, finding};
use crate::packager::Packager;
use crate::wm_view::{WmConfig, split_words};

/// Lock commands whose program is not in a package of its own name, and
/// the Debian package that ships it ([`Packager::name`] gives the other
/// system's): the i3 session locks through `dbus-send` (dbus-tools on
/// Fedora) or, in newer configurations, `gdbus` (glib2 on Fedora).
const PACKAGES: [(&str, &str); 2] = [("dbus-send", "dbus-bin"), ("gdbus", "libglib2.0-bin")];

/// The keys a locked screen has to keep working.
const MEDIA_KEYS: [&str; 5] = [
    "XF86MonBrightnessUp",
    "XF86MonBrightnessDown",
    "XF86AudioRaiseVolume",
    "XF86AudioLowerVolume",
    "XF86AudioMute",
];

pub(super) fn evaluate(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    let mut out = Vec::new();
    for &session in SESSIONS {
        if !desktop.installed(session) {
            continue;
        }
        let config = desktop.wm(session)?.clone();
        if session == Session::Sway {
            unlocked_media_keys(&config, &mut out);
        }
        lock_program(desktop, session, &config, &mut out)?;
    }
    Ok(out)
}

fn unlocked_media_keys(config: &WmConfig, out: &mut Vec<Proposal>) {
    for name in MEDIA_KEYS {
        let sym = keysym::from_name(name);
        let bound: Vec<_> = config
            .bindings
            .iter()
            .filter(|b| b.keysym.is_some() && b.keysym == sym)
            .collect();
        if bound.is_empty() || bound.iter().any(|b| b.locked) {
            continue;
        }
        let evidence = bound
            .iter()
            .map(|b| {
                at(
                    &b.place.path,
                    Some(b.place.line),
                    format!("bindsym {} {}", b.written, b.command),
                )
            })
            .collect();
        out.push(Proposal::manual(finding(
            LockSafety::ID,
            Severity::Warning,
            FixClass::ReportOnly,
            &[Session::Sway],
            format!("No binding of {name} carries --locked, so the key does nothing while the screen is locked"),
            evidence,
            format!("Add --locked to the {name} binding."),
        )));
    }
}

fn lock_program(
    desktop: &mut Desktop<'_>,
    session: Session,
    config: &WmConfig,
    out: &mut Vec<Proposal>,
) -> Result<(), CheckError> {
    let resource = match session {
        Session::Sway => "wm.program.lock_sway",
        _ => "wm.program.lock_i3",
    };
    let Some(command) = config.variable(resource) else {
        return Ok(());
    };
    let source: Option<Evidence> = match desktop.resources.get(resource) {
        Some(line) => Some(at(
            &line.path,
            Some(line.line),
            format!("{resource}: {}", line.value),
        )),
        None => config.definition(resource).map(|place| {
            at(
                &place.path,
                Some(place.line),
                format!("the default of {resource}"),
            )
        }),
    };
    if let Program::Missing(name) = program::resolve(&desktop.cx.fs, command, desktop.home())? {
        let install = match PACKAGES.iter().find(|(program, _)| *program == name) {
            Some((_, package)) => {
                let packager = Packager::of(&desktop.cx.fs);
                format!(
                    "Install {} (`{}`)",
                    packager.name(package),
                    packager.install(&[package])
                )
            }
            None => format!("Install {name}"),
        };
        out.push(Proposal::manual(finding(
            LockSafety::ID,
            Severity::Error,
            FixClass::ReportOnly,
            &[session],
            format!("The lock program {name} of {resource} is not installed, so locking the screen does nothing"),
            source.clone().into_iter().collect(),
            format!("{install}, or set {resource} to a lock program that is installed."),
        )));
    }
    if session == Session::Sway {
        let program = split_words(command).into_iter().next();
        let bound = config.bindings.iter().any(|b| {
            let words = split_words(&b.command);
            let mut words = words.iter().map(String::as_str);
            words.next() == Some("exec") && {
                let first = words.find(|w| *w != "--no-startup-id");
                first.is_some() && first == program.as_deref()
            }
        });
        if !bound && program.is_some() {
            out.push(Proposal::manual(finding(
                LockSafety::ID,
                Severity::Info,
                FixClass::ReportOnly,
                &[Session::Sway],
                format!("No binding runs the lock program {command} of {resource}"),
                source.into_iter().collect(),
                "Bind a key to `exec $wm.program.lock_sway` to lock the screen from the keyboard.",
            )));
        }
    }
    Ok(())
}
