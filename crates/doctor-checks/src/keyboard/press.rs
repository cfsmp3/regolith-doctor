//! Which key presses fire a binding, from the keysyms of levels 1 and 2.
//!
//! - **i3** presses `(K, M)` for every key `K` up to 255, the last X11
//!   keycode, carrying the keysym on level 1 or 2, whatever Shift does in
//!   `M`; a keypad keysym counts only on the level `M` selects (2 with
//!   Shift or Mod2 alone, else 1). sway takes every keycode.
//! - **sway** matches the raw and the translated keysyms: `(K, M)` for the
//!   keysym on level 1 (a raw match), and with no Shift in `M`,
//!   `(K, M+Shift)` for it on level 2 (a translated match, Shift consumed).
//! - **`--to-code`** (sway): when exactly one key carries the keysym on
//!   level 1 of the first layout, the binding is on that key in every
//!   layout (a keycode match).
//!
//! sway looks for a binding among the keycode matches of a press, then the
//! raw ones, then the translated ones, and runs the first it finds, so a
//! press two bindings reach in different ways runs only the earlier kind.

use std::collections::{BTreeMap, BTreeSet};

use doctor_core::Session;
use doctor_core::xkb::{Layout, keysym};

use crate::wm_view::{Binding, modifier};

/// A keycode pressed with a modifier set.
pub(crate) type Press = (u32, u8);

/// The last keycode an X server has; libxkbcommon, and so sway, goes on.
const X11_LAST_KEYCODE: u32 = 255;

/// The keys whose level 1 is `sym`.
fn level_one_keys(layout: &Layout, sym: u32) -> Vec<u32> {
    match &layout.keys {
        Ok(keys) => keys
            .keys()
            .copied()
            .filter(|&code| layout.levels(code)[0] == sym)
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// The key a `--to-code` binding turns into, decided in the first layout.
pub(crate) fn code_key(session: Session, binding: &Binding, first: &Layout) -> Option<u32> {
    if session != Session::Sway || !binding.to_code {
        return None;
    }
    match level_one_keys(first, binding.keysym?)[..] {
        [key] => Some(key),
        _ => None,
    }
}

/// How sway matches a binding on a press, in the order it looks; i3 has
/// one kind of match, counted as raw.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Match {
    Keycode,
    Raw,
    Translated,
}

/// The presses that fire a binding in `layout`, each with how it is
/// matched; `first` is the session's first layout.
pub(crate) fn matches(
    session: Session,
    binding: &Binding,
    first: &Layout,
    layout: &Layout,
) -> BTreeMap<Press, Match> {
    let mut out = BTreeMap::new();
    let Some(sym) = binding.keysym else {
        return out;
    };
    let mods = binding.mods;
    if let Some(key) = code_key(session, binding, first) {
        out.insert((key, mods), Match::Keycode);
        return out;
    }
    let Ok(keys) = &layout.keys else {
        return out;
    };
    let shift = mods & modifier::SHIFT != 0;
    for &code in keys.keys() {
        if session != Session::Sway && code > X11_LAST_KEYCODE {
            continue;
        }
        let [one, two] = layout.levels(code);
        match session {
            Session::Sway => {
                if one == sym {
                    out.insert((code, mods), Match::Raw);
                }
                if two == sym && !shift {
                    out.entry((code, mods | modifier::SHIFT))
                        .or_insert(Match::Translated);
                }
            }
            _ if keysym::is_keypad(sym) => {
                let second = shift != (mods & modifier::MOD2 != 0);
                if (if second { two } else { one }) == sym {
                    out.insert((code, mods), Match::Raw);
                }
            }
            _ => {
                if one == sym || two == sym {
                    out.insert((code, mods), Match::Raw);
                }
            }
        }
    }
    out
}

/// The presses that fire a binding in `layout`; `first` is the session's
/// first layout.
pub(crate) fn presses(
    session: Session,
    binding: &Binding,
    first: &Layout,
    layout: &Layout,
) -> BTreeSet<Press> {
    matches(session, binding, first, layout)
        .into_keys()
        .collect()
}

/// Modifier names for messages, such as `Mod4+Shift`.
pub(crate) fn modifier_names(mods: u8) -> String {
    const NAMES: [(u8, &str); 8] = [
        (modifier::MOD1, "Mod1"),
        (modifier::MOD2, "Mod2"),
        (modifier::MOD3, "Mod3"),
        (modifier::MOD4, "Mod4"),
        (modifier::MOD5, "Mod5"),
        (modifier::CONTROL, "Control"),
        (modifier::SHIFT, "Shift"),
        (modifier::LOCK, "Lock"),
    ];
    let names: Vec<&str> = NAMES
        .iter()
        .filter(|(bit, _)| mods & bit != 0)
        .map(|(_, name)| *name)
        .collect();
    if names.is_empty() {
        "no modifier".to_owned()
    } else {
        names.join("+")
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crate::wm_view::Place;

    use super::*;

    const MOD4: u8 = modifier::MOD4;
    const SHIFT: u8 = modifier::SHIFT;

    /// AE01 types `ampersand`/`1` as on French keyboards; AE06 `minus`/`6`;
    /// AB10 `exclam`/`section`; KP1 `KP_End`/`KP_1`.
    fn french() -> Layout {
        let keys = BTreeMap::from([
            (10, vec![0x26, 0x31]),
            (15, vec![0x2d, 0x36]),
            (20, vec![0x29, 0xb0]),
            (61, vec![0x21, 0xa7]),
            (87, vec![0xff9c, 0xffb1]),
        ]);
        Layout {
            layout: "fr".into(),
            variant: String::new(),
            keys: Ok(keys),
        }
    }

    fn us() -> Layout {
        let keys = BTreeMap::from([(10, vec![0x31, 0x21]), (20, vec![0x2d, 0x5f])]);
        Layout {
            layout: "us".into(),
            variant: String::new(),
            keys: Ok(keys),
        }
    }

    fn binding(keysym: u32, mods: u8, to_code: bool) -> Binding {
        Binding {
            order: 0,
            place: Place {
                path: "/c".into(),
                line: 1,
                user: false,
            },
            mode: None,
            written: String::new(),
            combo: String::new(),
            keysym: Some(keysym),
            keycode: None,
            mods,
            release: false,
            locked: false,
            to_code,
            flags: Vec::new(),
            definitions: Vec::new(),
            command: String::new(),
        }
    }

    fn set(list: &[Press]) -> BTreeSet<Press> {
        list.iter().copied().collect()
    }

    #[test]
    fn a_layout_without_keys_and_a_binding_without_a_keysym_press_nothing() {
        let broken = Layout {
            layout: "zz".into(),
            variant: String::new(),
            keys: Err("no symbols".into()),
        };
        let to_code = binding(0x31, MOD4, true);
        assert_eq!(code_key(Session::Sway, &to_code, &broken), None);
        let plain = binding(0x31, MOD4, false);
        assert!(matches(Session::Sway, &plain, &french(), &broken).is_empty());
        let unknown = Binding {
            keysym: None,
            ..binding(0, MOD4, false)
        };
        assert!(matches(Session::I3, &unknown, &french(), &french()).is_empty());
    }

    #[test]
    fn i3_counts_both_levels_whatever_shift_says() {
        let fr = french();
        let one = binding(0x31, MOD4, false);
        assert_eq!(presses(Session::I3, &one, &fr, &fr), set(&[(10, MOD4)]));
        let shifted = binding(0x31, MOD4 | SHIFT, false);
        assert_eq!(
            presses(Session::I3, &shifted, &fr, &fr),
            set(&[(10, MOD4 | SHIFT)])
        );
        let ampersand = binding(0x26, MOD4, false);
        assert_eq!(
            presses(Session::I3, &ampersand, &fr, &fr),
            set(&[(10, MOD4)])
        );
        let missing = binding(0x40, MOD4, false);
        assert!(presses(Session::I3, &missing, &fr, &fr).is_empty());
    }

    #[test]
    fn i3_keypad_keysyms_take_the_level_of_the_modifiers() {
        let fr = french();
        assert_eq!(
            presses(Session::I3, &binding(0xffb1, 0, false), &fr, &fr),
            BTreeSet::new()
        );
        assert_eq!(
            presses(Session::I3, &binding(0xffb1, SHIFT, false), &fr, &fr),
            set(&[(87, SHIFT)])
        );
        assert_eq!(
            presses(Session::I3, &binding(0xff9c, 0, false), &fr, &fr),
            set(&[(87, 0)])
        );
    }

    #[test]
    fn sway_matches_raw_and_translated_keysyms() {
        let fr = french();
        let one = binding(0x31, MOD4, false);
        assert_eq!(
            presses(Session::Sway, &one, &fr, &fr),
            set(&[(10, MOD4 | SHIFT)])
        );
        let shifted = binding(0x31, MOD4 | SHIFT, false);
        assert!(presses(Session::Sway, &shifted, &fr, &fr).is_empty());
        let ampersand = binding(0x26, MOD4 | SHIFT, false);
        assert_eq!(
            presses(Session::Sway, &ampersand, &fr, &fr),
            set(&[(10, MOD4 | SHIFT)])
        );
    }

    #[test]
    fn sway_tells_raw_from_translated_matches() {
        // pc types BackSpace on both levels of <BKSP>.
        let keys = BTreeMap::from([(22, vec![0xff08, 0xff08])]);
        let pc = Layout {
            layout: "us".into(),
            variant: String::new(),
            keys: Ok(keys),
        };
        let plain = binding(0xff08, MOD4, false);
        assert_eq!(
            matches(Session::Sway, &plain, &pc, &pc),
            BTreeMap::from([
                ((22, MOD4), Match::Raw),
                ((22, MOD4 | SHIFT), Match::Translated)
            ])
        );
        let shifted = binding(0xff08, MOD4 | SHIFT, false);
        assert_eq!(
            matches(Session::Sway, &shifted, &pc, &pc),
            BTreeMap::from([((22, MOD4 | SHIFT), Match::Raw)])
        );
        let fr = french();
        assert_eq!(
            matches(Session::Sway, &binding(0x2d, MOD4, true), &us(), &fr),
            BTreeMap::from([((20, MOD4), Match::Keycode)])
        );
    }

    #[test]
    fn keys_above_255_count_on_sway_only() {
        // xkeyboard-config's <I418> (KEY_SHUFFLE) types XF86AudioRandomPlay.
        let keys = BTreeMap::from([(418, vec![0x1008ff99])]);
        let inet = Layout {
            layout: "us".into(),
            variant: String::new(),
            keys: Ok(keys),
        };
        let shuffle = binding(0x1008ff99, 0, false);
        assert_eq!(
            presses(Session::Sway, &shuffle, &inet, &inet),
            set(&[(418, 0)])
        );
        assert!(presses(Session::I3, &shuffle, &inet, &inet).is_empty());
    }

    #[test]
    fn to_code_binds_the_single_level_one_key_in_every_layout() {
        let (us, fr) = (us(), french());
        let minus = binding(0x2d, MOD4, true);
        assert_eq!(code_key(Session::Sway, &minus, &us), Some(20));
        assert_eq!(presses(Session::Sway, &minus, &us, &fr), set(&[(20, MOD4)]));
        assert_eq!(code_key(Session::I3, &minus, &us), None);
        let exclam = binding(0x21, MOD4, true);
        assert_eq!(code_key(Session::Sway, &exclam, &us), None);
        assert_eq!(
            presses(Session::Sway, &exclam, &us, &us),
            set(&[(10, MOD4 | SHIFT)])
        );
    }

    #[test]
    fn modifier_sets_are_named() {
        assert_eq!(modifier_names(MOD4 | SHIFT), "Mod4+Shift");
        assert_eq!(modifier_names(0), "no modifier");
    }
}
