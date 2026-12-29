//! The checks that read the window manager configuration: CFG (CFG-016 on
//! rpm systems only; CFG-003, which looks for the folders of older Regolith
//! majors, for the i3 session only), and the lid switch (PWR-001) and
//! modifier (KBD-004) checks.
//!
//! CFG-018 reads each binding's command the way the session's window
//! manager reads it when the key is pressed.
//!
//! Each session's configuration is worked out from the files by
//! [`doctor_core::wm`]. Only the sessions dpkg's status marks installed
//! are judged, a session without a root configuration has nothing to
//! judge, and home files count only when the run has a home. Every finding
//! names exactly one session: a file both sessions load, such as a
//! `common-wm` partial, draws one finding per session.
//!
//! Every fix writes inside the home only: a partial is turned off by a
//! move into the `disabled/` sibling of its `config.d` folder, which
//! nothing loads, and lines are changed by edits.

pub(crate) mod app_names;
mod bars;
mod commands;
pub(crate) use commands::modes as command_modes;
mod dead;
pub(crate) mod debian;
mod defaults;
pub(crate) mod files;
mod help;
mod keys;
pub(crate) use keys::configures;
mod legacy;
pub(crate) mod lid;
pub(crate) mod memory;
mod names;
pub(crate) mod outputs;
mod rules;
mod sway_build;
pub(crate) use sway_build::arguments as statement_arguments;
pub(crate) mod workspaces;

use std::path::Path;

pub(crate) use keys::{ShippedMove, ShippedMoves};

use doctor_core::fix::{Edit, FileEdit, Proposal, Repair};
use doctor_core::wm::lines::Line;
use doctor_core::wm::partials::Folder;
use doctor_core::wm::{Binding, Config, File, Role, Wm, World};
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Evidence, Finding, FixClass, Session,
};

/// Sessions most checks are about.
const BOTH: &[Session] = &[Session::I3, Session::Sway];

/// The i3 session alone.
const I3: &[Session] = &[Session::I3];

/// The sway session alone.
const SWAY: &[Session] = &[Session::Sway];

macro_rules! wm_checks {
    ($($(#[$doc:meta])* $name:ident = $area:ident $number:literal, $class:ident, $sessions:ident, $files:literal, $title:literal, $eval:path;)*) => {
        $(
            $(#[$doc])*
            #[derive(Debug, Clone, Copy, Default)]
            pub struct $name;

            impl $name {
                /// The check's id.
                pub const ID: CheckId = CheckId::new(Area::$area, $number);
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

                fn has_file_fixes(&self) -> bool {
                    $files
                }

                fn fixes(&self, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
                    Ok($eval(cx, &Facts::gather(cx)))
                }
            }
        )*

        /// Every check of this module, boxed for the registry.
        pub fn checks() -> Vec<Box<dyn Check>> {
            vec![$(Box::new($name)),*]
        }
    };
}

wm_checks! {
    /// CFG-001: a user binding on a key a shipped partial binds. See
    /// `docs/checks/CFG-001.md`.
    DuplicateBinding = Cfg 1, Guided, BOTH, true, "User partial binds a key the shipped config already binds", keys::duplicates;
    /// CFG-002: a user partial named like a shipped one. See
    /// `docs/checks/CFG-002.md`.
    SameName = Cfg 2, Guided, BOTH, true, "User partial with a shipped partial's name: adds or replaces", files::same_name;
    /// CFG-003: configuration of an older Regolith major that nothing
    /// reads. See `docs/checks/CFG-003.md`.
    OldMajor = Cfg 3, Guided, I3, true, "Config from an older Regolith major is still around and ignored", legacy::old_major;
    /// CFG-004: configuration Regolith never reads. See
    /// `docs/checks/CFG-004.md`.
    NeverRead = Cfg 4, ReportOnly, BOTH, false, "WM config in a place Regolith does not read, or a root config that hides the shipped partials", files::never_read;
    /// CFG-005: more than one bar. See `docs/checks/CFG-005.md`.
    SecondBar = Cfg 5, Guided, BOTH, true, "More than one bar", bars::second_bar;
    /// CFG-006: a daemon started twice. See `docs/checks/CFG-006.md`.
    DoubleExec = Cfg 6, Guided, BOTH, true, "The same daemon is started twice", bars::double_exec;
    /// CFG-007: Regolith 2 names and variables nothing defines. See
    /// `docs/checks/CFG-007.md`.
    UndefinedVariable = Cfg 7, Guided, BOTH, true, "Regolith 2 names in user partials, or variables that are never defined or break a command's quoting", names::undefined;
    /// CFG-009: workspace targets that cannot take effect. See
    /// `docs/checks/CFG-009.md`.
    WorkspaceTargets = Cfg 9, ReportOnly, BOTH, false, "Workspace assignment rules that cannot work", workspaces::workspace_targets;
    /// CFG-010: keybinding help rows that empty the keybinding page, and
    /// user bindings it does not list. See `docs/checks/CFG-010.md`.
    HelpRows = Cfg 10, ReportOnly, BOTH, false, "Keybinding help cannot show a binding", help::help_rows;
    /// CFG-012: a change that reaches one session only. See
    /// `docs/checks/CFG-012.md`.
    OneSession = Cfg 12, ReportOnly, BOTH, false, "Session parity: a change made for one session only", keys::one_session;
    /// CFG-013: lines in the user's files that have no effect. See
    /// `docs/checks/CFG-013.md`.
    DeadLines = Cfg 13, ReportOnly, BOTH, false, "Dead lines in user partials", dead::dead_lines;
    /// CFG-014: editor and package-manager leftovers that load. See
    /// `docs/checks/CFG-014.md`.
    Leftovers = Cfg 14, Auto, BOTH, true, "Editor and package-manager leftovers load as partials", files::leftovers;
    /// CFG-016: Debian-only commands on an rpm system. See
    /// `docs/checks/CFG-016.md`.
    DebianCommands = Cfg 16, ReportOnly, BOTH, false, "Debian-only commands in the user's configuration on an rpm system", debian::debian_commands;
    /// CFG-017: a `set_from_resource` default the user edited that the
    /// session's resources override. See `docs/checks/CFG-017.md`.
    EditedDefault = Cfg 17, ReportOnly, BOTH, false, "A default edited in a user file never applies", defaults::edited_defaults;
    /// CFG-018: binding commands the window manager refuses when the key is
    /// pressed, and desktop-entry field codes reaching programs. See
    /// `docs/checks/CFG-018.md`.
    BindingCommands = Cfg 18, Guided, BOTH, true, "A binding runs a command the window manager refuses at the key press, or hands a program field codes", commands::binding_commands;
    /// CFG-019: two user bindings the session's resource values put on one
    /// key. See `docs/checks/CFG-019.md`.
    UserPairs = Cfg 19, ReportOnly, BOTH, false, "Two of the user's bindings become one key only under the session's resource values", keys::user_pairs;
    /// CFG-020: home window rules that cannot match or cannot act.
    WindowRules = Cfg 20, Guided, BOTH, true, "A home window rule cannot match or cannot act as written", rules::window_rules;
    /// CFG-021: later mouse commands that still target the clicked window.
    ClickedWindow = Cfg 21, ReportOnly, SWAY, false, "Later mouse binding commands act on the clicked window", sway_build::clicked_window;
    /// CFG-022: keyboard bindings whose behavior differs with Num Lock.
    NumLockBindings = Cfg 22, ReportOnly, SWAY, false, "Sway binding matching ignores locked Num Lock", sway_build::num_lock_bindings;
    /// CFG-023: i3 drag styles read as off.
    DragOff = Cfg 23, ReportOnly, SWAY, false, "Sway reads an i3 tiling drag style as off", sway_build::drag_off;
    /// CFG-024: home directives that require a patched sway build.
    NeedsSwayPatch = Cfg 24, ReportOnly, SWAY, false, "Sway rejects a directive this build does not support", sway_build::needs_patch;
    /// CFG-025: workspace targets by exact name that stop matching once
    /// workspace names show their programs. See `docs/checks/CFG-025.md`.
    StrandedTargets = Cfg 25, ReportOnly, BOTH, false, "A workspace target stops matching once workspace names show their programs", app_names::stranded_targets;
    /// CFG-026: a workspace label key one session never displays. See
    /// `docs/checks/CFG-026.md`.
    LabelIdentity = Cfg 26, ReportOnly, BOTH, false, "A workspace label key one session never displays", app_names::label_identity;
    /// CFG-027: workspace app names requested but never shown. See
    /// `docs/checks/CFG-027.md`.
    AppNamesUnshown = Cfg 27, ReportOnly, BOTH, false, "Workspace app names are requested but never shown", app_names::unshown;
    /// CFG-028: another program renames workspaces next to childe. See
    /// `docs/checks/CFG-028.md`.
    SecondRenamer = Cfg 28, ReportOnly, BOTH, false, "Another program renames workspaces too", app_names::second_renamer;
    /// KBD-004: literal modifiers against swapped modifier resources. See
    /// `docs/checks/KBD-004.md`.
    LiteralModifiers = Kbd 4, ReportOnly, BOTH, false, "Swapped modifiers break user bindings", keys::literal_modifiers;
    /// PWR-001: the lid switch. See `docs/checks/PWR-001.md`.
    LidSwitch = Pwr 1, Guided, SWAY, true, "Lid switch overwritten by a user binding, or handled by nothing that suspends", lid::lid_switch;
}

/// What the checks look at: the installed set and the configuration of
/// every installed session that has one.
pub(crate) struct Facts {
    pub world: World,
    /// The judged configurations, i3 first.
    pub configs: Vec<Config>,
}

impl Facts {
    pub fn gather(cx: &Context) -> Facts {
        let home = cx.home.as_deref().and_then(Path::to_str);
        let world = World::read(&cx.fs, home);
        let configs = BOTH
            .iter()
            .filter(|s| world.is_installed(**s))
            .map(|s| world.config(&cx.fs, *s))
            .filter(|c| c.root.is_some())
            .collect();
        Facts { world, configs }
    }

    /// The configuration of a session, when it is judged.
    pub fn config(&self, session: Session) -> Option<&Config> {
        self.configs.iter().find(|c| c.session == session)
    }

    /// Where a user partial goes to be turned off:
    /// `~/.config/regolith3/<common-wm|i3|sway>/disabled/<name>`.
    pub fn disabled(&self, file: &File, wm: Wm) -> Option<String> {
        let folder = match file.folder? {
            Folder::UserCommon => "common-wm",
            Folder::UserSession => wm.name(),
            Folder::ShippedCommon | Folder::ShippedSession => return None,
        };
        self.world
            .user_path(&format!("{folder}/disabled/{}", file.name()))
    }

    /// The move that turns a user partial off, when it sits in a user
    /// folder inside the home.
    pub fn move_aside(&self, file: &File, wm: Wm) -> Option<FileEdit> {
        let in_home = self.world.in_home(&file.entry);
        let to = self.disabled(file, wm).filter(|_| in_home)?;
        Some(FileEdit {
            path: file.entry.clone(),
            edit: Edit::Move { to },
        })
    }
}

/// Whether a file of `config` lives in the home: a user partial, or a
/// root configuration in the home.
pub(crate) fn is_home(config: &Config, file: &File) -> bool {
    file.kind == Role::User
        || (file.kind == Role::Root && config.root.as_ref().is_some_and(|r| r.user))
}

/// Whether a file sits in one of the user's `config.d` folders.
pub(crate) fn is_user_partial(file: &File) -> bool {
    matches!(file.folder, Some(Folder::UserCommon | Folder::UserSession))
}

/// The file and line of a logical line of `config`, as evidence.
pub(crate) fn line_evidence(config: &Config, file: usize, line: usize) -> Evidence {
    let origin = config.origin(file, line);
    Evidence::file(origin.path).at_line(origin.line)
}

/// The same, with the file's package.
pub(crate) fn shipped_line(config: &Config, file: usize, line: usize) -> Evidence {
    let mut evidence = line_evidence(config, file, line);
    evidence.package = config.files[file].package.clone();
    evidence
}

/// A file, path only, with its package.
pub(crate) fn file_evidence(file: &File) -> Evidence {
    let mut evidence = Evidence::file(file.path.clone());
    evidence.package = file.package.clone();
    evidence
}

/// A binding as people write it: flags, modifiers and key.
pub(crate) fn combo(binding: &Binding) -> String {
    let mut parts = binding.modifiers.clone();
    parts.push(binding.key.clone());
    let keys = parts.join("+");
    let mode = if binding.mode == "default" {
        String::new()
    } else {
        format!(" in mode \"{}\"", binding.mode)
    };
    format!("{} {keys}{mode}", binding.kind.as_str())
}

pub(crate) const SWAY_BINARY: &str = "/usr/bin/sway";
const SWAY_MANUAL: &str = "/usr/share/man/man5/sway.5.gz";

#[derive(Clone, Copy)]
pub(crate) enum SwayCapability {
    NoneOff,
    DragStyles,
    NumLock,
    Primary,
    Mirror,
    ClickedWindow,
    XwaylandKeyboardGrab,
    /// `output <name> split …` (patch 50): the refusal of `output * split`.
    Split,
}

/// The source and exact bytes each capability leaves in an installed build.
const SWAY_MARKERS: [(&str, &[u8]); 8] = [
    (SWAY_BINARY, b"contains the key none, nothing to do"),
    (SWAY_BINARY, b"tiling_drag swap_modifier"),
    (SWAY_BINARY, b"Setting locked modifiers of %s to 0x%x"),
    (SWAY_BINARY, b"Expected 'output <name> primary on|off'"),
    (SWAY_BINARY, b"Invalid mirror source '%s'."),
    (SWAY_MANUAL, b"as if their command started with criteria"),
    (SWAY_BINARY, b"zwp_xwayland_keyboard_grab_manager_v1"),
    (SWAY_BINARY, b"Cannot split all outputs."),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Marker {
    Present,
    Missing(&'static str),
    NoBinary,
    Unknown,
}

impl Marker {
    /// The build evidence of a missing capability: the binary with its
    /// note; `None` when the capability is there or cannot be told.
    pub(crate) fn absence(self) -> Option<Evidence> {
        match self {
            Self::Missing(path) => Some(
                Evidence::file(path)
                    .with_note(format!("The capability marker is missing from {path}.")),
            ),
            Self::NoBinary => Some(
                Evidence::file(SWAY_BINARY)
                    .with_note(format!("{SWAY_BINARY} is absent or unreadable.")),
            ),
            Self::Present | Self::Unknown => None,
        }
    }
}

pub(crate) struct SwayBuild<'a> {
    fs: &'a doctor_core::RootFs,
    binary: Option<Vec<u8>>,
}

impl<'a> SwayBuild<'a> {
    pub(crate) fn read(fs: &'a doctor_core::RootFs) -> Self {
        Self {
            fs,
            binary: fs.read(SWAY_BINARY).ok().flatten(),
        }
    }

    pub(crate) fn marker(&self, capability: SwayCapability) -> Marker {
        let Some(binary) = &self.binary else {
            return Marker::NoBinary;
        };
        let (path, marker) = SWAY_MARKERS[capability as usize];
        let manual;
        let bytes = if path == SWAY_MANUAL {
            let Some(compressed) = self.fs.read(path).ok().flatten() else {
                return Marker::Unknown;
            };
            let Ok(text) = doctor_core::inflate::gunzip(&compressed, 4 * 1024 * 1024) else {
                return Marker::Unknown;
            };
            manual = text;
            &manual
        } else {
            binary
        };
        if bytes.windows(marker.len()).any(|window| window == marker) {
            Marker::Present
        } else {
            Marker::Missing(path)
        }
    }
}

/// Whether the installed sway takes the key `none` as a binding switched
/// off, as sway-regolith does, rather than rejecting the line (`Unknown key
/// or button 'none'`, and the swaynag), as upstream sway does: its binary
/// holds the patch's message. Unknown (no binary) counts as upstream.
pub(crate) fn sway_switches_none_off(fs: &doctor_core::RootFs) -> bool {
    SwayBuild::read(fs).marker(SwayCapability::NoneOff) == Marker::Present
}

/// Whether a key is `none` (in any letter case), the key that switches a
/// binding off: i3 leaves a binding on it unbound without an error, and so
/// does sway-regolith ([`sway_switches_none_off`]).
pub(crate) fn is_none_key(key: &str) -> bool {
    key.eq_ignore_ascii_case("none")
}

/// The session's name for people.
pub(crate) fn session_name(session: Session) -> &'static str {
    match session {
        Session::Sway => "sway",
        _ => "i3",
    }
}

/// An edit that turns every physical line of a logical line into a
/// comment, so that neither window manager joins it with the next.
pub(crate) fn comment_out(file: &File, line: &Line) -> FileEdit {
    let bytes = &file.bytes[line.range.clone()];
    let mut with = Vec::with_capacity(bytes.len() + 4);
    for (index, physical) in bytes.split(|&b| b == b'\n').enumerate() {
        if index > 0 {
            with.push(b'\n');
        }
        with.extend_from_slice(b"# ");
        with.extend_from_slice(physical);
    }
    FileEdit {
        path: file.path.clone(),
        edit: Edit::Splice {
            range: line.range.clone(),
            expect: bytes.to_vec(),
            with,
        },
    }
}

/// A proposal: the finding and its edits, or none.
pub(crate) fn proposal(finding: Finding, edits: Option<Vec<FileEdit>>) -> Proposal {
    Proposal {
        finding,
        repair: edits.map_or(Repair::None, Repair::Edits),
    }
}

#[cfg(test)]
mod tests;
