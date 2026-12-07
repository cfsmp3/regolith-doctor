//! Keyboard accelerators in GTK 3's notation, such as `<Super>l` or
//! `<Primary><Shift>Page_Up`, compared as parsed values.
//!
//! - A modifier is written `<Name>`, the name in any letter case: Shift
//!   (also `Shft`), Lock, Control (also `Ctrl`, `Ctl` and `Primary`), Alt
//!   (also `Mod1`), Super (also `Mod4`), Hyper and Meta. A repeated
//!   modifier counts once.
//! - The key is an X keysym name, case-sensitive, except that a name of
//!   one character folds to lower case. Names come from the X keysym
//!   headers (`data/keysyms.txt`), so two names of one keysym (`Prior`,
//!   `Page_Up`) are the same key.
//! - Anything else is no accelerator: an unknown modifier or key name, a
//!   numeric keysym, a blank anywhere, a modifier without a key, the empty
//!   string and `disabled`.

use std::collections::HashMap;
use std::sync::LazyLock;

const KEYSYMS: &str = include_str!("../../../data/keysyms.txt");

/// The keysym table: name to value.
pub(crate) fn keysyms() -> &'static HashMap<&'static str, u32> {
    static TABLE: LazyLock<HashMap<&'static str, u32>> = LazyLock::new(|| {
        KEYSYMS
            .lines()
            .filter(|l| !l.starts_with('#') && !l.is_empty())
            .filter_map(|l| {
                let (name, value) = l.split_once(' ')?;
                let value = u32::from_str_radix(value.strip_prefix("0x")?, 16).ok()?;
                Some((name, value))
            })
            .filter(|(name, _)| *name != "VoidSymbol")
            .collect()
    });
    &TABLE
}

/// The modifier bits.
pub mod modifier {
    /// Shift.
    pub const SHIFT: u8 = 1;
    /// Lock.
    pub const LOCK: u8 = 1 << 1;
    /// Control.
    pub const CONTROL: u8 = 1 << 2;
    /// Alt.
    pub const ALT: u8 = 1 << 3;
    /// Super.
    pub const SUPER: u8 = 1 << 4;
    /// Hyper.
    pub const HYPER: u8 = 1 << 5;
    /// Meta.
    pub const META: u8 = 1 << 6;
}

/// A parsed accelerator: a keysym and a set of modifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Accel {
    /// The keysym value.
    pub keysym: u32,
    /// The modifier bits ([`modifier`]).
    pub mods: u8,
}

impl Accel {
    /// Parses an accelerator; `None` when the text is no accelerator.
    pub fn parse(text: &str) -> Option<Accel> {
        let mut rest = text;
        let mut mods = 0;
        while let Some(after) = rest.strip_prefix('<') {
            let close = after.find('>')?;
            let name = after[..close].to_ascii_lowercase();
            mods |= match name.as_str() {
                "shift" | "shft" => modifier::SHIFT,
                "lock" => modifier::LOCK,
                "control" | "ctrl" | "ctl" | "primary" => modifier::CONTROL,
                "alt" | "mod1" => modifier::ALT,
                "super" | "mod4" => modifier::SUPER,
                "hyper" => modifier::HYPER,
                "meta" => modifier::META,
                _ => return None,
            };
            rest = &after[close + 1..];
        }
        if rest.is_empty() {
            return None;
        }
        let folded;
        let name = if rest.chars().count() == 1 {
            folded = rest.to_lowercase();
            folded.as_str()
        } else {
            rest
        };
        let keysym = *keysyms().get(name)?;
        Some(Accel { keysym, mods })
    }

    /// The accelerator Super+Space.
    pub fn super_space() -> Accel {
        Accel {
            keysym: 0x20,
            mods: modifier::SUPER,
        }
    }

    /// The accelerator an XKB group-switch option stands for:
    /// `grp:win_space_toggle` (Super+Space), `grp:alt_space_toggle`
    /// (Alt+Space) and `grp:ctrl_space_toggle` (Control+Space).
    pub fn of_xkb_option(option: &str) -> Option<Accel> {
        let mods = match option {
            "grp:win_space_toggle" => modifier::SUPER,
            "grp:alt_space_toggle" => modifier::ALT,
            "grp:ctrl_space_toggle" => modifier::CONTROL,
            _ => return None,
        };
        Some(Accel { keysym: 0x20, mods })
    }

    /// The accelerator written in GTK's notation with canonical names.
    pub fn label(&self) -> String {
        let mut out = String::new();
        for (bit, name) in [
            (modifier::SHIFT, "<Shift>"),
            (modifier::LOCK, "<Lock>"),
            (modifier::CONTROL, "<Control>"),
            (modifier::ALT, "<Alt>"),
            (modifier::SUPER, "<Super>"),
            (modifier::HYPER, "<Hyper>"),
            (modifier::META, "<Meta>"),
        ] {
            if self.mods & bit != 0 {
                out.push_str(name);
            }
        }
        let name = KEYSYMS
            .lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| l.split_once(' '))
            .find(|(_, v)| {
                v.strip_prefix("0x")
                    .and_then(|v| u32::from_str_radix(v, 16).ok())
                    == Some(self.keysym)
            })
            .map(|(n, _)| n.to_owned())
            .unwrap_or_else(|| format!("0x{:x}", self.keysym));
        out.push_str(&name);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn same(a: &str, b: &str) -> bool {
        matches!((Accel::parse(a), Accel::parse(b)), (Some(x), Some(y)) if x == y)
    }

    #[test]
    fn spellings_of_one_accelerator() {
        assert!(same("<Super>l", "<SUPER>L"));
        assert!(same("<Super>l", "<super><Super>l"));
        assert!(same("<Mod4>l", "<Super>l"));
        assert!(same("<Primary>x", "<Ctrl><Ctl>x"));
        assert!(same("<Control>x", "<ctrl>x"));
        assert!(same("<Mod1>x", "<Alt>x"));
        assert!(same("<Shft>x", "<Shift>x"));
        assert!(same("<Super>Prior", "<Super>Page_Up"));
        assert!(same("<Shift><Super>space", "<Super><Shift>space"));
        assert!(!same("<Super>l", "<Super><Shift>l"));
        assert!(!same("<Super>Aacute", "<Super>aacute"));
    }

    #[test]
    fn what_is_no_accelerator() {
        for text in [
            "",
            "disabled",
            "<Super>",
            "<Super>Space",
            "<Super>0xff0d",
            " <Super>l",
            "<Super> l",
            "<Super>l ",
            "<Foo>l",
            "<Control",
            "<Super>VoidSymbol",
            "Above_Tab",
        ] {
            assert_eq!(Accel::parse(text), None, "{text:?}");
        }
        assert!(Accel::parse("XF86Keyboard").is_some());
        assert!(Accel::parse("<Lock>a").is_some());
    }

    #[test]
    fn xkb_options_and_labels() {
        assert_eq!(
            Accel::of_xkb_option("grp:win_space_toggle"),
            Some(Accel::super_space())
        );
        assert_eq!(Accel::of_xkb_option("grp:alt_shift_toggle"), None);
        assert_eq!(
            Accel::parse("<Shift><Super>space").unwrap().label(),
            "<Shift><Super>space"
        );
        for (option, label) in [
            ("grp:alt_space_toggle", "<Alt>space"),
            ("grp:ctrl_space_toggle", "<Control>space"),
        ] {
            assert_eq!(Accel::of_xkb_option(option).unwrap().label(), label);
        }
        // Every modifier in GTK's order and canonical spelling.
        assert_eq!(
            Accel::parse("<Meta><Hyper><Super><Alt><Control><Lock><Shift>a")
                .unwrap()
                .label(),
            "<Shift><Lock><Control><Alt><Super><Hyper><Meta>a"
        );
        // A key with no name in the table is written as its number.
        let unnamed = Accel {
            keysym: 0x1234567,
            mods: 0,
        };
        assert_eq!(unnamed.label(), "0x1234567");
    }
}
