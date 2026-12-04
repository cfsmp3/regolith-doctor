//! KBD-002: bindings the session's layouts cannot press, or press together.
//!
//! - warning: a binding whose press set is empty in the session's first
//!   layout;
//! - warning: two bindings written with different keysym and modifier
//!   pairs whose press sets meet in the first layout, in one mode, with
//!   equal `--release` and, on sway, equal `--locked`;
//! - info (sway): a binding pressed in the first layout but not in a later
//!   one.
//!
//! The message of a workspace binding suggests its `wm.workspace.NN.key`
//! resource.

use std::collections::BTreeSet;

use doctor_core::fix::Proposal;
use doctor_core::xkb::{Layout, keysym};
use doctor_core::{CheckError, FixClass, Session, Severity};

use super::press::{Press, code_key, modifier_names, presses};
use super::{SESSIONS, UnreachableBindings, compile, resolve};
use crate::desktop::{Desktop, at, finding};
use crate::wm_view::{Binding, workspace_key};

pub(super) fn evaluate(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    let mut out = Vec::new();
    for &session in SESSIONS {
        if !desktop.installed(session) {
            continue;
        }
        let layout = resolve(desktop, session)?;
        let Some(keymap) = compile(&desktop.cx.fs, &layout.rmlvo)? else {
            continue;
        };
        let Some(first) = keymap.layouts.first().filter(|l| l.keys.is_ok()) else {
            continue;
        };
        let bindings = desktop.wm(session)?.bindings.clone();
        let sets: Vec<BTreeSet<Press>> = bindings
            .iter()
            .map(|b| presses(session, b, first, first))
            .collect();
        let report = Report { session, first };

        for (binding, set) in bindings.iter().zip(&sets) {
            if set.is_empty() {
                out.push(report.unreachable(binding));
            }
        }
        for (i, (a, set_a)) in bindings.iter().zip(&sets).enumerate() {
            for (b, set_b) in bindings.iter().zip(&sets).skip(i + 1) {
                if collide(session, a, b) {
                    if let Some(press) = set_a.intersection(set_b).next() {
                        out.push(report.collision(a, b, *press));
                    }
                }
            }
        }
        if session == Session::Sway {
            for (binding, set) in bindings.iter().zip(&sets) {
                if set.is_empty() || code_key(session, binding, first).is_some() {
                    continue;
                }
                let lost: Vec<&Layout> = keymap.layouts[1..]
                    .iter()
                    .filter(|l| l.keys.is_ok() && presses(session, binding, first, l).is_empty())
                    .collect();
                if !lost.is_empty() {
                    out.push(report.lost_later(binding, &lost));
                }
            }
        }
    }
    Ok(out)
}

/// Whether two bindings can collide: both name a keysym, in one mode, with
/// the same flags, written with different keysym and modifier pairs.
fn collide(session: Session, a: &Binding, b: &Binding) -> bool {
    a.keysym.is_some()
        && b.keysym.is_some()
        && a.mode == b.mode
        && a.release == b.release
        && (session != Session::Sway || a.locked == b.locked)
        && (a.keysym, a.mods) != (b.keysym, b.mods)
}

/// A layout for messages: `fr(azerty)` or `us`.
fn layout_name(layout: &Layout) -> String {
    if layout.variant.is_empty() {
        layout.layout.clone()
    } else {
        format!("{}({})", layout.layout, layout.variant)
    }
}

/// ` in mode "name"`, or nothing for the default mode.
fn in_mode(binding: &Binding) -> String {
    binding
        .mode
        .as_ref()
        .map(|m| format!(" in mode \"{m}\""))
        .unwrap_or_default()
}

/// The resource hint of a workspace binding, if it is one.
fn workspace_hint(binding: &Binding) -> Option<String> {
    workspace_key(&binding.written).map(|nn| {
        format!(
            "set wm.workspace.{nn}.key in ~/.config/regolith3/Xresources to a key the layout types"
        )
    })
}

fn evidence(binding: &Binding) -> doctor_core::Evidence {
    at(
        &binding.place.path,
        Some(binding.place.line),
        format!("bindsym {} {}", binding.written, binding.command),
    )
}

/// Findings of one session.
struct Report<'a> {
    session: Session,
    first: &'a Layout,
}

impl Report<'_> {
    fn session_name(&self) -> &'static str {
        crate::wm_view::wm_name(self.session)
    }

    fn unreachable(&self, binding: &Binding) -> Proposal {
        let why = match binding.keysym {
            Some(sym) => format!(
                "no key of {} types {}",
                layout_name(self.first),
                keysym::name(sym)
            ),
            None => {
                "the combo names a keysym or modifier the window manager does not know".to_owned()
            }
        };
        let mut message = format!(
            "The binding {}{} cannot be pressed in the {} session: {why}",
            binding.combo,
            in_mode(binding),
            self.session_name()
        );
        let fix = match workspace_hint(binding) {
            Some(hint) => {
                message.push_str(&format!("; {hint}"));
                format!("To keep this workspace binding, {hint}.")
            }
            None => "Bind a keysym the layout types, or bind the key with bindcode.".to_owned(),
        };
        Proposal::manual(finding(
            UnreachableBindings::ID,
            Severity::Warning,
            FixClass::ReportOnly,
            &[self.session],
            message,
            vec![evidence(binding)],
            fix,
        ))
    }

    fn collision(&self, a: &Binding, b: &Binding, (code, mods): Press) -> Proposal {
        let mut message = format!(
            "The bindings {} and {}{} fire on the same key press in the {} session: keycode {code} with {} in {}",
            a.combo,
            b.combo,
            in_mode(a),
            self.session_name(),
            modifier_names(mods),
            layout_name(self.first)
        );
        let hint = workspace_hint(a).or_else(|| workspace_hint(b));
        if let Some(hint) = &hint {
            message.push_str(&format!("; {hint}"));
        }
        Proposal::manual(finding(
            UnreachableBindings::ID,
            Severity::Warning,
            FixClass::ReportOnly,
            &[self.session],
            message,
            vec![evidence(a), evidence(b)],
            "Change one of the two bindings so that each key press fires one of them.",
        ))
    }

    fn lost_later(&self, binding: &Binding, lost: &[&Layout]) -> Proposal {
        let names: Vec<String> = lost.iter().map(|l| layout_name(l)).collect();
        let mut message = format!(
            "The binding {}{} works in the first layout {} of the {} session but cannot be pressed in {}",
            binding.combo,
            in_mode(binding),
            layout_name(self.first),
            self.session_name(),
            names.join(", ")
        );
        if let Some(hint) = workspace_hint(binding) {
            message.push_str(&format!("; {hint}"));
        }
        Proposal::manual(finding(
            UnreachableBindings::ID,
            Severity::Info,
            FixClass::ReportOnly,
            &[self.session],
            message,
            vec![evidence(binding)],
            "Add --to-code to the binding so that it follows the key rather than the keysym.",
        ))
    }
}
