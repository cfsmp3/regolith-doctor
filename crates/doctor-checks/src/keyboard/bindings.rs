//! KBD-002: bindings the session's layouts cannot press, or press together.
//!
//! - warning: a binding whose press set is empty in the session's first
//!   layout;
//! - warning: two bindings written with different keysym and modifier
//!   pairs whose press sets meet in the first layout, in one mode, with
//!   equal `--release` and, on sway, equal `--locked`; on sway the two must
//!   be matched the same way on that press (see [`super::press`]);
//! - warning (sway): a binding every press of which another binding takes
//!   by an earlier kind of match;
//! - info (sway): a binding pressed in the first layout but not in a later
//!   one;
//! - info (i3): a binding pressed in the first layout whose keys, in a
//!   later layout, no longer match its keysym while another key carries it:
//!   i3 resolves the keysym in the first layout and keeps the binding on
//!   those keys in every layout;
//! - error (i3): a `bindcode` binding whose keycode and modifiers are a
//!   press of a `bindsym` binding of its mode, with equal `--release`, in
//!   the first layout: i3 reports the duplicate binding when it turns the
//!   keysyms into keycodes and shows its error bar. When the `bindcode`
//!   is the user's and the `bindsym` a shipped binding whose key is a
//!   resource left at its default, the fix moves the shipped binding off
//!   the key through that resource, as CFG-001 does
//!   ([`crate::wm::ShippedMoves`]).
//!
//! A shipped binding on an XFree86 vendor keysym (the media and hardware
//! keys, `XF86AudioRepeat` and the like) that the layout does not type is
//! not reported: the user's keyboard lacks that key, the binding is a
//! harmless no-op (Regolith 3.5's sway binds the shipped `XF86AudioRepeat`
//! with no error or warning), and the user has nothing to change. The
//! user's own bindings on such keys are still reported.
//!
//! The message of a workspace binding suggests its `wm.workspace.NN.key`
//! resource. Workspace keys the user parks on purpose are left out: when
//! `~/.config/regolith3/Xresources` sets the key of two or more workspaces
//! and none of those keys can be typed, every binding of those workspaces
//! being unreachable, the bindings are off by choice.

use std::collections::{BTreeMap, BTreeSet};

use doctor_core::fix::{Proposal, Repair};
use doctor_core::resources::Resources;
use doctor_core::wm::Config;
use doctor_core::xkb::{Layout, keysym};
use doctor_core::{CheckError, FixClass, Session, Severity};

use super::press::{Match, Press, code_key, matches, modifier_names, presses};
use super::{SESSIONS, UnreachableBindings, compile, resolve};
use crate::desktop::{Desktop, at, finding};
use crate::wm::{ShippedMove, ShippedMoves};
use crate::wm_view::{Binding, Place, WmConfig, workspace_key};

pub(super) fn evaluate(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    evaluate_sessions(desktop, SESSIONS)
}

pub(super) fn evaluate_sessions(
    desktop: &mut Desktop<'_>,
    sessions: &[Session],
) -> Result<Vec<Proposal>, CheckError> {
    let mut out = Vec::new();
    // CFG-001's moves of shipped bindings, read when a clash below can
    // move one too.
    let mut moves: Option<ShippedMoves> = None;
    for &session in sessions {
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
        let sets: Vec<BTreeMap<Press, Match>> = bindings
            .iter()
            .map(|b| matches(session, b, first, first))
            .collect();
        let report = Report { session, first };
        let parked = parked_workspaces(desktop.resources(session), &bindings, &sets);
        // The key `none` switches a binding off: i3 leaves it unbound, and
        // so does sway-regolith; upstream sway rejects the line.
        let none_off = session == Session::I3 || crate::wm::sway_switches_none_off(&desktop.cx.fs);

        for (binding, set) in bindings.iter().zip(&sets) {
            // A combo still holding a `$name` has a variable nothing
            // defines: no layout is to blame, and CFG-007 names the
            // variable.
            let off = workspace_key(&binding.written).is_some_and(|nn| parked.contains(&nn))
                || (none_off
                    && binding.keycode.is_none()
                    && binding
                        .combo
                        .rsplit('+')
                        .next()
                        .is_some_and(crate::wm::is_none_key))
                || (!binding.place.user && binding.keysym.is_some_and(is_vendor_key));
            if set.is_empty() && !binding.combo.contains('$') && !off {
                out.push(report.unreachable(binding));
            }
        }
        // Per binding, its presses another binding takes first, with the
        // index of the first such binding.
        let mut taken: Vec<BTreeMap<Press, usize>> = vec![BTreeMap::new(); bindings.len()];
        for (i, (a, set_a)) in bindings.iter().zip(&sets).enumerate() {
            for (j, (b, set_b)) in bindings.iter().zip(&sets).enumerate().skip(i + 1) {
                if !collide(session, a, b) {
                    continue;
                }
                let mut collision = None;
                for (press, how_a) in set_a {
                    let Some(how_b) = set_b.get(press) else {
                        continue;
                    };
                    if how_a == how_b {
                        collision.get_or_insert(*press);
                    } else if how_a < how_b {
                        taken[j].entry(*press).or_insert(i);
                    } else {
                        taken[i].entry(*press).or_insert(j);
                    }
                }
                if let Some(press) = collision {
                    out.push(report.collision(a, b, press));
                }
            }
        }
        if session != Session::Sway {
            let cx = desktop.cx;
            let codes = desktop.wm(session)?.codes.clone();
            for code in &codes {
                let press = (code.keycode.unwrap_or_default(), code.mods);
                let symbol = bindings.iter().zip(&sets).find(|(b, set)| {
                    b.mode == code.mode && b.release == code.release && set.contains_key(&press)
                });
                let Some((symbol, _)) = symbol else {
                    continue;
                };
                // A shipped binding on the key of the user's bindcode
                // moves off it through its resource, as CFG-001 moves one
                // off a user bindsym, once no bindcode takes its new key.
                fn place(b: &Binding) -> (&str, u32) {
                    (b.place.path.as_str(), b.place.line)
                }
                let moved = (!symbol.place.user && code.place.user)
                    .then(|| {
                        moves.get_or_insert_with(|| ShippedMoves::new(cx)).off(
                            cx,
                            session,
                            [place(code), place(symbol)],
                            &|rebuilt| off_codes(session, rebuilt, &symbol.place, first),
                        )
                    })
                    .flatten();
                out.push(report.same_code(symbol, code, press, moved));
            }
        }
        // A binding whose every press another one takes; its presses are
        // the set's, so a binding with a press taken has a press.
        for ((binding, set), taken) in bindings.iter().zip(&sets).zip(&taken) {
            let first_taken = taken.iter().next().filter(|_| set.len() == taken.len());
            if let Some((press, &winner)) = first_taken {
                out.push(report.taken(binding, taken.len(), &bindings[winner], *press));
            }
        }
        if session == Session::I3 {
            for (binding, set) in bindings.iter().zip(&sets) {
                let moved = moved_later(binding, set, first, &keymap.layouts[1..]);
                if !moved.is_empty() {
                    out.push(report.moved_later(binding, &moved));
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

/// Whether, in a configuration rebuilt with a moved key, the binding at
/// `place` presses no key of a `bindcode` binding of its mode in the
/// first layout.
fn off_codes(session: Session, rebuilt: &Config, place: &Place, first: &Layout) -> bool {
    let view = WmConfig::new(rebuilt);
    let Some(moved) = view.bindings.iter().find(|b| b.place == *place) else {
        return false;
    };
    let set = matches(session, moved, first, first);
    !view.codes.iter().any(|c| {
        c.mode == moved.mode
            && c.release == moved.release
            && set.contains_key(&(c.keycode.unwrap_or_default(), c.mods))
    })
}

/// The later layouts in which an i3 binding stays on keys that no longer
/// match it. On those original keys, a keypad keysym is matched only on the
/// level the binding selects. A different key must carry the keysym on either
/// level. The reported replacement is the level-1 keysym on the lowest of
/// the binding's original keys.
fn moved_later<'l>(
    binding: &Binding,
    first_presses: &BTreeMap<Press, Match>,
    first: &Layout,
    later: &'l [Layout],
) -> Vec<(&'l Layout, u32)> {
    let Some(sym) = binding.keysym else {
        return Vec::new();
    };
    let codes: BTreeSet<u32> = first_presses.keys().map(|(code, _)| *code).collect();
    let Some(&lowest) = codes.iter().next() else {
        return Vec::new();
    };
    let carries = |layout: &Layout, code: u32| layout.levels(code).contains(&sym);
    later
        .iter()
        .filter(|layout| {
            let Ok(keys) = &layout.keys else {
                return false;
            };
            let elsewhere = keys
                .keys()
                .any(|&code| code <= 255 && !codes.contains(&code) && carries(layout, code));
            elsewhere
                && !presses(Session::I3, binding, first, layout)
                    .iter()
                    .any(|(code, _)| codes.contains(code))
        })
        .map(|layout| (layout, layout.levels(lowest)[0]))
        .collect()
}

/// Whether a keysym is in the XFree86 vendor range (`XF86keysym.h`,
/// 0x10080001 to 0x1008FFFF): the media and hardware keys.
fn is_vendor_key(sym: u32) -> bool {
    (0x1008_0001..=0x1008_ffff).contains(&sym)
}

/// The workspaces (`NN` of `wm.workspace.NN.key`) whose keys the user
/// parks on purpose: the user's resource file sets the key of two or more
/// workspaces bound here, and every binding of each of them names a known
/// keysym the layout cannot type. One workspace key the layout lacks, or a
/// set of keys of which some can be typed, is a mistake to report.
fn parked_workspaces(
    resources: &Resources,
    bindings: &[Binding],
    sets: &[BTreeMap<Press, Match>],
) -> BTreeSet<String> {
    let mut set_keys: BTreeMap<String, bool> = BTreeMap::new();
    for (binding, set) in bindings.iter().zip(sets) {
        let Some(nn) = workspace_key(&binding.written) else {
            continue;
        };
        if resources.get(&format!("wm.workspace.{nn}.key")).is_none() {
            continue;
        }
        let off = set.is_empty() && binding.keysym.is_some();
        *set_keys.entry(nn).or_insert(true) &= off;
    }
    if set_keys.len() >= 2 && set_keys.values().all(|off| *off) {
        set_keys.into_keys().collect()
    } else {
        BTreeSet::new()
    }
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

/// A binding as evidence: its place and its `bindsym` or `bindcode` line,
/// variables replaced.
pub(crate) fn evidence(binding: &Binding) -> doctor_core::Evidence {
    at(
        &binding.place.path,
        Some(binding.place.line),
        format!(
            "{} {} {}",
            if binding.keycode.is_some() {
                "bindcode"
            } else {
                "bindsym"
            },
            binding.written,
            shown_command(&binding.command)
        ),
    )
}

/// A binding's command as the evidence shows it. sway's `set` keeps the
/// quotes of its value, so a quoted value used inside quotes
/// (`set $ws1 "1"`, then `workspace number "$ws1"`) comes out doubled,
/// `""1""`; it is shown once, `"1"`. Only the display changes, not what is
/// matched.
fn shown_command(command: &str) -> String {
    let mut out = String::with_capacity(command.len());
    let mut rest = command;
    while let Some(at) = rest.find(['"', '\'']) {
        let quote = char::from(rest.as_bytes()[at]);
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        out.push(quote);
        match doubled(rest, quote) {
            Some((value, after)) => {
                out.push_str(value);
                out.push(quote);
                rest = after;
            }
            None => rest = &rest[1..],
        }
    }
    out.push_str(rest);
    out
}

/// The value of a doubled quote at the start of `text` (`""1""` gives `1`)
/// and the text after it. An empty value, or one with blanks at its ends,
/// is two quoted strings side by side (`"" ""`), not a doubled one.
fn doubled(text: &str, quote: char) -> Option<(&str, &str)> {
    let pair = if quote == '"' { "\"\"" } else { "''" };
    let inner = text.strip_prefix(pair)?;
    let end = inner.find(pair)?;
    let value = &inner[..end];
    let plain = !value.is_empty() && value.trim() == value && !value.contains(quote);
    plain.then_some((value, &inner[end + pair.len()..]))
}

/// The level-1 keysym of the keypad key whose NumLock level (level 2) is
/// `sym`, in `layout`: the window manager takes the key as that keysym
/// with modifiers that do not select NumLock's level.
fn numlock_level(layout: &Layout, sym: u32) -> Option<u32> {
    if !keysym::is_keypad(sym) {
        return None;
    }
    let keys = layout.keys.as_ref().ok()?;
    keys.keys().find_map(|&code| {
        let [one, two] = layout.levels(code);
        (two == sym && one != sym && one != 0).then_some(one)
    })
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
        let numlock = binding
            .keysym
            .and_then(|sym| numlock_level(self.first, sym).map(|other| (sym, other)));
        let why = match (binding.keysym, numlock) {
            (_, Some((sym, other))) => format!(
                "{} is the second level of a keypad key (NumLock or Shift), and with these modifiers the {} session matches the key's first level, {}",
                keysym::name(sym),
                self.session_name(),
                keysym::name(other)
            ),
            (Some(sym), None) => format!(
                "no key of {} types {}",
                layout_name(self.first),
                keysym::name(sym)
            ),
            (None, None) => {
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
            None => match numlock {
                // i3 grabs the NumLock level when the combo holds Mod2;
                // sway never counts NumLock as a modifier.
                Some((_, other)) if self.session == Session::I3 => format!(
                    "Add Mod2 (NumLock) to the combo, or bind {} instead.",
                    keysym::name(other)
                ),
                Some((_, other)) => format!(
                    "Bind {} instead, or bind the key with bindcode.",
                    keysym::name(other)
                ),
                None => "Bind a keysym the layout types, or bind the key with bindcode.".to_owned(),
            },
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

    /// i3's duplicate of a `bindcode` binding and a `bindsym` binding that
    /// resolves to its key press, with the move of the shipped binding off
    /// the user's key when there is one.
    fn same_code(
        &self,
        symbol: &Binding,
        code: &Binding,
        (key, mods): Press,
        moved: Option<ShippedMove>,
    ) -> Proposal {
        let (class, fix) = match &moved {
            Some(m) => (
                FixClass::Guided,
                format!(
                    "Move the shipped binding off the key through its resource: add `{}: {}` to ~/.config/regolith3/Xresources, so that your bindcode {} keeps its key and the shipped one moves to {} (in every session that reads the resource); put another free key there if you prefer.",
                    m.key, m.value, code.combo, m.moved
                ),
            ),
            None => (
                FixClass::ReportOnly,
                "Change the key of one of the two bindings, or remove one of them.".to_owned(),
            ),
        };
        let finding = finding(
            UnreachableBindings::ID,
            Severity::Error,
            class,
            &[self.session],
            format!(
                "bindsym {} and bindcode {}{} are the same key press in {}, keycode {key} with {}, so i3 reports a duplicate binding and shows its error bar",
                symbol.combo,
                code.combo,
                in_mode(code),
                layout_name(self.first),
                modifier_names(mods),
            ),
            vec![evidence(symbol), evidence(code)],
            fix,
        );
        Proposal {
            finding,
            repair: moved.map_or(Repair::None, |m| Repair::Edits(vec![m.edit])),
        }
    }

    /// `binding` loses each of its `count` presses; `winner` takes the
    /// first one.
    fn taken(
        &self,
        binding: &Binding,
        count: usize,
        winner: &Binding,
        (code, mods): Press,
    ) -> Proposal {
        let press = format!(
            "keycode {code} with {} in {}",
            modifier_names(mods),
            layout_name(self.first)
        );
        let why = if count == 1 {
            format!("its key press, {press}, runs {}", winner.combo)
        } else {
            format!(
                "each of its {count} key presses runs another binding, such as {press} running {}",
                winner.combo
            )
        };
        let mut message = format!(
            "The binding {}{} cannot be pressed in the {} session: {why}, which sway matches first",
            binding.combo,
            in_mode(binding),
            self.session_name(),
        );
        let fix = match workspace_hint(binding) {
            Some(hint) => {
                message.push_str(&format!("; {hint}"));
                format!("To keep this workspace binding, {hint}.")
            }
            None => "Change one of the two bindings so that each key press fires one of them."
                .to_owned(),
        };
        Proposal::manual(finding(
            UnreachableBindings::ID,
            Severity::Warning,
            FixClass::ReportOnly,
            &[self.session],
            message,
            vec![evidence(binding), evidence(winner)],
            fix,
        ))
    }

    /// An i3 binding that stays on the keys of the first layout, with the
    /// later layouts in which those keys type something else.
    fn moved_later(&self, binding: &Binding, moved: &[(&Layout, u32)]) -> Proposal {
        let sym = binding.keysym.map(keysym::name).unwrap_or_default();
        let types = |code: u32| {
            if code == 0 {
                "nothing".to_owned()
            } else {
                keysym::name(code)
            }
        };
        let places: Vec<String> = moved
            .iter()
            .map(|(layout, one)| {
                format!("in {} its key types {}", layout_name(layout), types(*one))
            })
            .collect();
        let message = format!(
            "The binding {}{} stays on the keys that type {sym} in the first layout {} of the i3 session: i3 runs it from those keys in every layout, so {}, while another key types {sym} there",
            binding.combo,
            in_mode(binding),
            layout_name(self.first),
            places.join(", ")
        );
        Proposal::manual(finding(
            UnreachableBindings::ID,
            Severity::Info,
            FixClass::ReportOnly,
            &[self.session],
            message,
            vec![evidence(binding)],
            format!(
                "Press the key that types {sym} in {}, or put the layout the shortcuts should follow first in the input sources.",
                layout_name(self.first)
            ),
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
