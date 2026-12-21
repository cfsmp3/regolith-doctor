//! The checks built on the prediction of the look loader's writes
//! ([`doctor_core::look`]): the look never reached GNOME's settings or was
//! changed since (LOOK-002), a wallpaper chosen in GNOME that a session
//! replaces or never shows (LOOK-005), and a plain GNOME session that
//! keeps the look's values (LOOK-006).
//!
//! Each Regolith session that is installed (its session file exists) is
//! predicted on its own, with its resources resolved as the resource
//! checks resolve them, when there is a home and the system has a Regolith
//! session package. The checks read the settings model of the GSettings
//! checks and never write; they start no program.

mod applied;
mod gnome;
mod wallpaper;

use doctor_core::fix::Proposal;
use doctor_core::gsettings::SessionInfo;
use doctor_core::look::{self, Prediction};
use doctor_core::xres::db::Definition;
use doctor_core::xres::session::HomeFiles;
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Evidence, Finding, FixClass, Session,
};

use crate::settings::World;
use crate::xres::Facts;

/// Everything the three checks read: the settings model, both sessions'
/// resources and each installed session's prediction.
pub(crate) struct Looks<'a> {
    /// The settings model.
    pub world: World<'a>,
    /// The home.
    pub home: HomeFiles,
    /// Both sessions' resources.
    pub resources: Facts,
    /// The predictions of the installed sessions that have one, i3 first.
    pub predictions: Vec<Prediction>,
}

impl<'a> Looks<'a> {
    /// `None` without a home, or when the resource checks do not run.
    fn load(cx: &'a Context) -> Result<Option<Looks<'a>>, CheckError> {
        let Some(resources) = Facts::gather(cx)? else {
            return Ok(None);
        };
        let Some(home) = resources.home.clone() else {
            return Ok(None);
        };
        let world = World::load(cx)?;
        let predictions = world
            .installed()
            .filter_map(|s| {
                look::predict(&cx.fs, &world.settings, resources.session(s.session), &home)
            })
            .collect();
        Ok(Some(Looks {
            world,
            home,
            resources,
            predictions,
        }))
    }

    /// The prediction of a session, if it has one.
    pub fn prediction(&self, session: Session) -> Option<&Prediction> {
        self.predictions.iter().find(|p| p.session == session)
    }

    /// An installed Regolith session.
    pub fn installed(&self, session: Session) -> Option<&SessionInfo> {
        self.world.installed().find(|s| s.session == session)
    }

    /// The user-layer flags directory of this session.
    pub fn flags(&self, session: Session) -> Option<String> {
        self.layers(session).user_path("flags")
    }

    /// Whether the flags directory exists, links followed: while it does,
    /// no login applies the look.
    pub fn has_flags(&self, session: Session) -> Result<bool, CheckError> {
        match self.flags(session) {
            Some(path) => Ok(self.world.cx.fs.kind(path)? != doctor_core::FileKind::Missing),
            None => Ok(false),
        }
    }

    fn layers(&self, session: Session) -> doctor_core::session::settings::Layers {
        doctor_core::session::settings::Layers::for_context(self.world.cx, session)
    }
}

/// Evidence for a resource line: its file and line, noted `name: value`.
pub(crate) fn resource_evidence(definition: &Definition) -> Evidence {
    Evidence::file(&definition.path)
        .at_line(definition.line)
        .with_note(format!(
            "{}: {}",
            String::from_utf8_lossy(&definition.name),
            String::from_utf8_lossy(&definition.value)
        ))
}

/// Names joined for a message: `a`, `a and b`, `a, b and c`.
pub(crate) fn join_names(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

macro_rules! look_checks {
    ($($(#[$doc:meta])* $name:ident = $number:literal, $class:ident, $sessions:expr, $title:literal, $eval:path, commands: $commands:literal, files: $files:literal;)*) => {
        $(
            $(#[$doc])*
            #[derive(Debug, Clone, Copy, Default)]
            pub struct $name;

            impl $name {
                /// The check's id.
                pub const ID: CheckId = CheckId::new(Area::Look, $number);
                /// The most the doctor may do to fix its findings.
                pub const FIX_CLASS: FixClass = FixClass::$class;
            }

            impl Check for $name {
                fn info(&self) -> CheckInfo {
                    CheckInfo {
                        id: Self::ID,
                        title: $title,
                        sessions: $sessions,
                        fix_class: Self::FIX_CLASS,
                    }
                }

                fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
                    Ok(self.fixes(cx)?.into_iter().map(|p| p.finding).collect())
                }

                fn has_commands(&self) -> bool {
                    $commands
                }

                fn has_file_fixes(&self) -> bool {
                    $files
                }

                fn fixes(&self, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
                    match Looks::load(cx)? {
                        Some(mut looks) => $eval(&mut looks),
                        None => Ok(Vec::new()),
                    }
                }
            }
        )*

        /// Every check of this module, boxed for the registry.
        pub fn checks() -> Vec<Box<dyn Check>> {
            vec![$(Box::new($name)),*]
        }
    };
}

look_checks! {
    /// LOOK-002: the look never reached GNOME's settings, or they were
    /// changed since. See `docs/checks/LOOK-002.md`.
    NotApplied = 2, Guided, &[Session::I3, Session::Sway], "Look not applied to GTK settings", applied::evaluate, commands: true, files: false;
    /// LOOK-005: a wallpaper set in GNOME that a session replaces or never
    /// shows. See `docs/checks/LOOK-005.md`.
    Wallpaper = 5, Guided, &[Session::I3, Session::Sway], "Wallpaper set in GNOME will be replaced at next login", wallpaper::evaluate, commands: false, files: true;
    /// LOOK-006: a plain GNOME session keeps the look's values. See
    /// `docs/checks/LOOK-006.md`.
    GnomeKeepsLook = 6, ReportOnly, &[Session::Gnome], "Plain GNOME session keeps Regolith's look settings", gnome::evaluate, commands: false, files: false;
}

#[cfg(test)]
mod tests;
