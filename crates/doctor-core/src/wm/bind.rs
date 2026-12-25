//! Binding lines: how each window manager parses them, how `config` shows
//! them, and when two bindings hit the same key.
//!
//! - i3 reads the words of a binding with its grammar: the flags
//!   `--release`, `--border`, `--whole-window` and `--exclude-titlebar`, the
//!   modifier names, `+` and the key may come in any order until the key,
//!   which is the first word that is none of those. Literal words are
//!   matched without case as prefixes, so `Shift_L` reads as `Shift` and the
//!   key `_L`. Two bindings are the same key when the type, the keysym
//!   (ignoring case) or keycode, the modifier and group mask and
//!   `--release` agree; only bindings outside modes are compared.
//! - sway takes leading `--` flags it knows, then the key combination
//!   split at `+`. Modifiers are matched without case, keysyms by value
//!   (`Prior` is `Page_Up`, `a` is `A`), and two bindings are the same key
//!   in one mode when the input device, the type, the flags that tell
//!   bindings apart, the group, the modifiers and the keys agree. A
//!   binding carrying `--to-code` is a different key from the same binding
//!   without it, while two `--to-code` bindings of one key are the same
//!   key (see [`super::Binding::same_key`]).

use std::collections::HashMap;
use std::sync::LazyLock;

use super::lines::split_args;

/// The kind of a binding line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BindKind {
    /// `bindsym`.
    Bindsym,
    /// `bindcode` (and i3's `bind`).
    Bindcode,
    /// `bindswitch`.
    Bindswitch,
}

impl BindKind {
    /// The keyword.
    pub fn as_str(self) -> &'static str {
        match self {
            BindKind::Bindsym => "bindsym",
            BindKind::Bindcode => "bindcode",
            BindKind::Bindswitch => "bindswitch",
        }
    }
}

/// What decides whether two bindings hit the same key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Identity {
    /// An i3 binding.
    I3 {
        /// A keycode binding rather than a keysym one.
        code: bool,
        /// A mouse binding (the key starts with `button`).
        mouse: bool,
        /// The keysym in lower case, or the keycode.
        key: String,
        /// The modifier and group mask.
        mask: u32,
        /// `--release`.
        release: bool,
    },
    /// A sway key or button binding.
    Sway {
        /// The input device, `*` for all.
        input: String,
        /// Keysym, keycode, mouse keysym or mouse keycode.
        input_type: u8,
        /// The flags that tell bindings apart.
        flags: u32,
        /// The keyboard group, when one is named.
        group: Option<u8>,
        /// The modifier mask.
        modifiers: u32,
        /// The keys, sorted.
        keys: Vec<String>,
    },
    /// A sway switch binding.
    Switch {
        /// `lid` or `tablet` with its state, as written.
        trigger: String,
        /// `--locked`.
        locked: bool,
    },
}

/// A parsed binding line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parsed {
    /// The kind.
    pub kind: BindKind,
    /// The flags the window manager recognised, sorted.
    pub flags: Vec<String>,
    /// The modifiers under their canonical names, sorted.
    pub modifiers: Vec<String>,
    /// The key: a keysym's official spelling, the name as written when it is
    /// no keysym, the keycode, or switch and state.
    pub key: String,
    /// The command.
    pub command: String,
    /// What decides equality.
    pub identity: Identity,
}

/// The official spelling and value of a keysym name, found as sway finds
/// it: an exact name first for the spelling, otherwise the names equal
/// without case, the lower-case one preferred.
pub fn keysym(name: &str) -> Option<(&'static str, u32)> {
    static FOLDED: LazyLock<HashMap<String, Vec<(&'static str, u32)>>> = LazyLock::new(|| {
        let mut folded: HashMap<String, Vec<(&'static str, u32)>> = HashMap::new();
        let mut names: Vec<(&&'static str, &u32)> = crate::accel::keysyms().iter().collect();
        names.sort();
        for (name, value) in names {
            folded
                .entry(name.to_ascii_lowercase())
                .or_default()
                .push((name, *value));
        }
        folded
    });
    let candidates = FOLDED.get(&name.to_ascii_lowercase())?;
    let preferred = candidates
        .iter()
        .find(|(n, _)| n.chars().all(|c| !c.is_ascii_uppercase()))
        .unwrap_or(&candidates[0]);
    let spelling = candidates
        .iter()
        .find(|(n, _)| *n == name)
        .map_or(preferred.0, |(n, _)| *n);
    Some((spelling, preferred.1))
}

/// The canonical spelling of a key name.
fn key_spelling(name: &str) -> String {
    keysym(name).map_or_else(|| name.to_owned(), |(spelling, _)| spelling.to_owned())
}

fn sorted(mut list: Vec<String>) -> Vec<String> {
    list.sort();
    list.dedup();
    list
}

// i3

const I3_FLAGS: [&str; 4] = [
    "--release",
    "--border",
    "--whole-window",
    "--exclude-titlebar",
];

/// i3's modifier words in grammar order, with their canonical name and
/// mask (groups in the bits above 16, as i3 keeps them).
const I3_MODIFIERS: [(&str, &str, u32); 14] = [
    ("Mod1", "Mod1", 1 << 3),
    ("Mod2", "Mod2", 1 << 4),
    ("Mod3", "Mod3", 1 << 5),
    ("Mod4", "Mod4", 1 << 6),
    ("Mod5", "Mod5", 1 << 7),
    ("Shift", "Shift", 1),
    ("Control", "Control", 1 << 2),
    ("Ctrl", "Control", 1 << 2),
    ("Mode_switch", "Mode_switch", 1 << 17),
    ("Group1", "Group1", 1 << 16),
    ("Group2", "Group2", 1 << 17),
    ("Group3", "Group3", 1 << 18),
    ("Group4", "Group4", 1 << 19),
    ("$mod", "", 0),
];

fn prefix_ci<'a>(text: &'a str, word: &str) -> Option<&'a str> {
    let head = text.get(..word.len())?;
    head.eq_ignore_ascii_case(word).then(|| &text[word.len()..])
}

fn skip_blanks(text: &str) -> &str {
    text.trim_start_matches([' ', '\t'])
}

/// i3's `string` token: the rest of the line, or what a pair of quotes
/// holds with `\"` unescaped. Blanks at the end are dropped.
pub(crate) fn i3_string(text: &str) -> String {
    let text = skip_blanks(text);
    if let Some(inner) = text.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = inner.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\\' if chars.peek() == Some(&'"') => {
                    out.push('"');
                    chars.next();
                }
                '"' => break,
                c => out.push(c),
            }
        }
        return out;
    }
    text.trim_end_matches([' ', '\t', '\r']).to_owned()
}

/// Parses an i3 binding line after its keyword (`bindsym`, `bindcode` or
/// `bind`). `None` when i3 ignores the line: no key, no command, or a
/// keycode that is not a number.
pub fn parse_i3(kind: BindKind, rest: &str) -> Option<Parsed> {
    let mut flags: Vec<String> = Vec::new();
    let mut modifiers: Vec<String> = Vec::new();
    let mut mask = 0;
    let mut text = rest;
    let key = 'key: loop {
        text = skip_blanks(text);
        if text.is_empty() {
            return None;
        }
        for flag in I3_FLAGS {
            if let Some(after) = prefix_ci(text, flag) {
                flags.push(flag.to_owned());
                text = after;
                continue 'key;
            }
        }
        for (word, canonical, bits) in I3_MODIFIERS {
            if let Some(after) = prefix_ci(text, word) {
                if !canonical.is_empty() {
                    modifiers.push(canonical.to_owned());
                }
                mask |= bits;
                text = after;
                continue 'key;
            }
        }
        if let Some(after) = text.strip_prefix('+') {
            text = after;
            continue;
        }
        let end = text
            .find([' ', '\t', ']', ',', ';', '\r'])
            .unwrap_or(text.len());
        let word = &text[..end];
        text = &text[end..];
        break word.to_owned();
    };
    'command: loop {
        text = skip_blanks(text);
        for flag in I3_FLAGS {
            if let Some(after) = prefix_ci(text, flag) {
                flags.push(flag.to_owned());
                text = after;
                continue 'command;
            }
        }
        break;
    }
    let command = i3_string(text);
    if command.is_empty() {
        return None;
    }
    let mouse = key.len() >= 6 && key[..6].eq_ignore_ascii_case("button");
    let (code, shown, compared) = match kind {
        BindKind::Bindsym => (
            false,
            if mouse {
                key.clone()
            } else {
                key_spelling(&key)
            },
            key.to_ascii_lowercase(),
        ),
        _ => {
            let number: i64 = key.parse().ok()?;
            (true, number.to_string(), number.to_string())
        }
    };
    let release = flags.iter().any(|f| f == "--release");
    Some(Parsed {
        kind,
        flags: sorted(flags),
        modifiers: sorted(modifiers),
        key: shown,
        command,
        identity: Identity::I3 {
            code,
            mouse,
            key: compared,
            mask,
            release,
        },
    })
}

// sway

const RELEASE: u32 = 1;
const LOCKED: u32 = 1 << 1;
const BORDER: u32 = 1 << 2;
const CONTENTS: u32 = 1 << 3;
const TITLEBAR: u32 = 1 << 4;
const INHIBITED: u32 = 1 << 5;

/// The flags sway's bind commands take.
const SWAY_FLAGS: [&str; 9] = [
    "--release",
    "--locked",
    "--inhibited",
    "--whole-window",
    "--border",
    "--to-code",
    "--exclude-titlebar",
    "--no-warn",
    "--no-repeat",
];

/// sway's modifier names, matched without case, with canonical names.
const SWAY_MODIFIERS: [(&str, &str, u32); 11] = [
    ("Shift", "Shift", 1),
    ("Lock", "Lock", 1 << 1),
    ("Control", "Control", 1 << 2),
    ("Ctrl", "Control", 1 << 2),
    ("Mod1", "Mod1", 1 << 3),
    ("Alt", "Mod1", 1 << 3),
    ("Mod2", "Mod2", 1 << 4),
    ("Mod3", "Mod3", 1 << 5),
    ("Mod4", "Mod4", 1 << 6),
    ("Super", "Mod4", 1 << 6),
    ("Mod5", "Mod5", 1 << 7),
];

const KEYSYM: u8 = 0;
const KEYCODE: u8 = 1;
const MOUSESYM: u8 = 2;
const MOUSECODE: u8 = 3;

/// Whether the name is a numbered mouse button such as `button3`.
pub fn is_numbered_button(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower
        .strip_prefix("button")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn is_button(name: &str) -> bool {
    is_numbered_button(name) || name.starts_with("BTN_")
}

impl Identity {
    /// Whether sway reads this binding as a keyboard keysym or keycode.
    pub fn is_sway_keyboard(&self) -> bool {
        matches!(
            self,
            Self::Sway {
                input_type: KEYSYM | KEYCODE,
                ..
            }
        )
    }
}

/// Parses a sway binding command. `args` are the line's arguments as sway
/// splits them, the keyword first. `None` when sway refuses the line for
/// lack of a key or a command.
pub fn parse_sway(args: &[String]) -> Option<Parsed> {
    let kind = match args.first()?.to_ascii_lowercase().as_str() {
        "bindsym" => BindKind::Bindsym,
        "bindcode" => BindKind::Bindcode,
        "bindswitch" => return parse_switch(&args[1..]),
        _ => return None,
    };
    let mut flags: Vec<String> = Vec::new();
    let mut bits = 0;
    let mut exclude_titlebar = false;
    let mut input = "*".to_owned();
    let mut rest = &args[1..];
    while let Some(arg) = rest.first() {
        if let Some(device) = arg.strip_prefix("--input-device=") {
            input = device.to_owned();
        } else if SWAY_FLAGS.contains(&arg.as_str()) {
            match arg.as_str() {
                "--release" => bits |= RELEASE,
                "--locked" => bits |= LOCKED,
                "--inhibited" => bits |= INHIBITED,
                "--whole-window" => bits |= BORDER | CONTENTS | TITLEBAR,
                "--border" => bits |= BORDER,
                "--exclude-titlebar" => exclude_titlebar = true,
                _ => {}
            }
        } else {
            break;
        }
        flags.push(arg.clone());
        rest = &rest[1..];
    }
    let (combo, command) = rest.split_first()?;
    if command.is_empty() {
        return None;
    }
    let mut modifiers: Vec<String> = Vec::new();
    let mut mask = 0;
    let mut group = None;
    let mut keys: Vec<String> = Vec::new();
    let mut shown: Vec<String> = Vec::new();
    let mut input_type = if kind == BindKind::Bindsym {
        KEYSYM
    } else {
        KEYCODE
    };
    for part in combo.split('+').filter(|p| !p.is_empty()) {
        if let Some(number) = part.strip_prefix("Group") {
            group = number.parse::<u8>().ok().filter(|n| (1..=4).contains(n));
            modifiers.push(part.to_owned());
            continue;
        }
        if part == "Mode_switch" {
            // An alias for Group2 that sway also takes as a key.
            group = Some(2);
            modifiers.push("Mode_switch".to_owned());
        } else if let Some((_, canonical, bit)) = SWAY_MODIFIERS
            .iter()
            .find(|(name, _, _)| name.eq_ignore_ascii_case(part))
        {
            modifiers.push((*canonical).to_owned());
            mask |= bit;
            continue;
        }
        let first = keys.is_empty();
        let key = if is_button(part) {
            if first {
                input_type = if kind == BindKind::Bindsym {
                    MOUSESYM
                } else {
                    MOUSECODE
                };
            }
            format!("button:{}", part.to_ascii_lowercase())
        } else if kind == BindKind::Bindcode {
            format!(
                "code:{}",
                part.parse::<u32>()
                    .map_or(part.to_owned(), |n| n.to_string())
            )
        } else {
            match keysym(part) {
                Some((_, value)) => format!("sym:{value:#x}"),
                None => format!("name:{}", part.to_ascii_lowercase()),
            }
        };
        keys.push(key);
        if part != "Mode_switch" {
            shown.push(if kind == BindKind::Bindsym && !is_button(part) {
                key_spelling(part)
            } else {
                part.to_owned()
            });
        }
    }
    if keys.is_empty() {
        return None;
    }
    if bits & (BORDER | CONTENTS | TITLEBAR) != 0 || exclude_titlebar {
        input_type = if kind == BindKind::Bindsym {
            MOUSESYM
        } else {
            MOUSECODE
        };
    }
    if exclude_titlebar {
        bits &= !TITLEBAR;
    } else if input_type == MOUSESYM || input_type == MOUSECODE {
        bits |= TITLEBAR;
    }
    keys.sort();
    let shown = if shown.is_empty() {
        "Mode_switch".to_owned()
    } else {
        shown.join("+")
    };
    Some(Parsed {
        kind,
        flags: sorted(flags),
        modifiers: sorted(modifiers),
        key: shown,
        command: command.join(" "),
        identity: Identity::Sway {
            input,
            input_type,
            flags: bits & (RELEASE | BORDER | CONTENTS | TITLEBAR | LOCKED | INHIBITED),
            group,
            modifiers: mask,
            keys,
        },
    })
}

fn parse_switch(args: &[String]) -> Option<Parsed> {
    let mut flags: Vec<String> = Vec::new();
    let mut rest = args;
    while let Some(arg) = rest.first() {
        if !matches!(arg.as_str(), "--locked" | "--no-warn" | "--reload") {
            break;
        }
        flags.push(arg.clone());
        rest = &rest[1..];
    }
    let (trigger, command) = rest.split_first()?;
    if command.is_empty() {
        return None;
    }
    let locked = flags.iter().any(|f| f == "--locked");
    Some(Parsed {
        kind: BindKind::Bindswitch,
        flags: sorted(flags),
        modifiers: Vec::new(),
        key: trigger.clone(),
        command: command.join(" "),
        identity: Identity::Switch {
            trigger: trigger.clone(),
            locked,
        },
    })
}

/// What a binding line holds that only sway understands: its flags among
/// `--locked`, `--no-warn`, `--to-code`, `--inhibited` and `--no-repeat`,
/// and the modifier names `Super` and `Alt`, as written.
pub fn sway_only(text: &str) -> Vec<String> {
    const ONLY_SWAY: [&str; 5] = [
        "--locked",
        "--no-warn",
        "--to-code",
        "--inhibited",
        "--no-repeat",
    ];
    let args = split_args(text);
    let mut found = Vec::new();
    let mut rest = args.get(1..).unwrap_or_default();
    while let Some(arg) = rest.first().filter(|a| a.starts_with("--")) {
        if ONLY_SWAY.contains(&arg.as_str()) && !found.contains(arg) {
            found.push(arg.clone());
        }
        rest = &rest[1..];
    }
    if let Some(combo) = rest.first() {
        for part in combo.split('+') {
            if ["Super", "Alt"]
                .iter()
                .any(|m| m.eq_ignore_ascii_case(part))
                && !found.iter().any(|f| f == part)
            {
                found.push(part.to_owned());
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn i3(line: &str) -> Parsed {
        parse_i3(BindKind::Bindsym, line).unwrap()
    }

    fn sway(line: &str) -> Parsed {
        parse_sway(&split_args(line)).unwrap()
    }

    #[test]
    fn i3_reads_its_grammar() {
        let b = i3("Mod4+shift+ctrl+return exec  foo  bar ");
        assert_eq!(b.modifiers, ["Control", "Mod4", "Shift"]);
        assert_eq!(b.key, "Return");
        assert_eq!(b.command, "exec  foo  bar");
        let b = i3("--release Mod4+x --border \"exec a \\\" b\"");
        assert_eq!(b.flags, ["--border", "--release"]);
        assert_eq!(b.command, "exec a \" b");
        // Unknown modifiers and flags merge into the keysym.
        let b = i3("Super+x exec y");
        assert_eq!((b.modifiers.len(), b.key.as_str()), (0, "Super+x"));
        let b = i3("--locked Mod4+x exec y");
        assert_eq!(
            (b.key.as_str(), b.command.as_str()),
            ("--locked", "Mod4+x exec y")
        );
        // Literal words are prefixes: Shift_L is Shift and `_L`.
        assert_eq!(i3("Shift_L nop").identity, i3("Shift+_L nop").identity);
        // An undefined $mod adds nothing.
        assert_eq!(i3("$mod+x nop").identity, i3("x nop").identity);
        assert_eq!(
            i3("Mode_switch+k nop").identity,
            i3("Group2+k nop").identity
        );
        assert_eq!(i3("Mod4+A nop").identity, i3("mod4+a nop").identity);
        assert_ne!(i3("Prior nop").identity, i3("Page_Up nop").identity);
        assert_eq!(
            i3("--whole-window button3 nop").identity,
            i3("button3 nop").identity
        );
        assert_ne!(i3("--release x nop").identity, i3("x nop").identity);
        assert!(parse_i3(BindKind::Bindsym, "Mod4+x").is_none());
        assert!(parse_i3(BindKind::Bindcode, "switch lid:on nop").is_none());
        assert_eq!(parse_i3(BindKind::Bindcode, "036 nop").unwrap().key, "36");
    }

    #[test]
    fn sway_reads_its_flags_and_modifiers() {
        let b = sway("bindsym --no-warn --to-code Super+Alt+return exec  \"a  b\"");
        assert_eq!(b.flags, ["--no-warn", "--to-code"]);
        assert_eq!(b.modifiers, ["Mod1", "Mod4"]);
        assert_eq!(b.key, "Return");
        assert_eq!(b.command, "exec \"a  b\"");
        assert_eq!(b.identity, sway("bindsym Mod4+Mod1+Return exec x").identity);
        assert_eq!(
            sway("bindsym Prior x").identity,
            sway("bindsym Page_Up x").identity
        );
        assert_eq!(
            sway("bindsym --whole-window --border button3 x").identity,
            sway("bindsym --whole-window button3 x").identity
        );
        assert_ne!(
            sway("bindsym --locked x a").identity,
            sway("bindsym x a").identity
        );
        assert_ne!(
            sway("bindsym Mode_switch+k x").identity,
            sway("bindsym Group2+k x").identity
        );
        assert_eq!(sway("bindsym Lock+x a").modifiers, ["Lock"]);
        let s = sway("bindswitch --reload --locked lid:on exec x");
        assert_eq!((s.kind, s.key.as_str()), (BindKind::Bindswitch, "lid:on"));
        assert_eq!(s.flags, ["--locked", "--reload"]);
        assert_eq!(
            s.identity,
            sway("bindswitch --locked lid:on output eDP-1 disable").identity
        );
        assert!(parse_sway(&split_args("bindsym Mod4+x")).is_none());
    }

    #[test]
    fn keysyms_have_one_spelling() {
        assert_eq!(keysym("return"), Some(("Return", 0xff0d)));
        assert_eq!(keysym("A"), Some(("A", 0x61)));
        assert_eq!(keysym("Prior").unwrap().1, keysym("Page_Up").unwrap().1);
        assert_eq!(keysym("nosuchkey"), None);
        assert_eq!(
            sway_only("bindsym --locked --no-warn super+x exec y"),
            ["--locked", "--no-warn", "super"]
        );
    }

    #[test]
    fn sway_reads_keycodes_devices_and_mouse_flags() {
        assert_eq!(BindKind::Bindcode.as_str(), "bindcode");
        assert_eq!(BindKind::Bindswitch.as_str(), "bindswitch");
        // A keycode is compared as a number, whatever its spelling.
        let code = sway("bindcode --input-device=1:1:kbd --release --inhibited Mod4+036 exec a");
        assert_eq!(code.kind, BindKind::Bindcode);
        assert_eq!(
            code.flags,
            ["--inhibited", "--input-device=1:1:kbd", "--release"]
        );
        assert_eq!(
            code.identity,
            Identity::Sway {
                input: "1:1:kbd".to_owned(),
                input_type: KEYCODE,
                flags: RELEASE | INHIBITED,
                group: None,
                modifiers: 1 << 6,
                keys: vec!["code:36".to_owned()],
            }
        );
        assert_eq!(
            sway("bindcode x a").identity,
            Identity::Sway {
                input: "*".to_owned(),
                input_type: KEYCODE,
                flags: 0,
                group: None,
                modifiers: 0,
                keys: vec!["code:x".to_owned()],
            }
        );
        // A button, or a mouse flag, makes a keycode binding a mouse one;
        // --exclude-titlebar takes the titlebar away again.
        let mouse = |line: &str, kind: u8, bits: u32| {
            matches!(
                sway(line).identity,
                Identity::Sway { input_type, flags, .. } if input_type == kind && flags == bits
            )
        };
        assert!(mouse("bindcode button3 x", MOUSECODE, TITLEBAR));
        assert!(mouse(
            "bindcode --border 275 x",
            MOUSECODE,
            BORDER | TITLEBAR
        ));
        assert!(mouse("bindsym --exclude-titlebar button1 x", MOUSESYM, 0));
        // Only a button that comes first makes a mouse binding.
        assert!(mouse("bindsym a+button3 x", KEYSYM, 0));
        assert_eq!(sway("bindsym Mode_switch x").key, "Mode_switch");
        for refused in [
            "bind x a",
            "bindsym",
            "bindswitch lid:on",
            "bindsym Mod4+Shift+ x",
        ] {
            assert!(parse_sway(&split_args(refused)).is_none(), "{refused}");
        }
        assert!(parse_i3(BindKind::Bindsym, "--release ").is_none());
        // Flags only sway has are kept once; a line with flags only has no
        // modifiers to report.
        assert_eq!(
            sway_only("bindsym --release --locked --locked Alt+x y"),
            ["--locked", "Alt"]
        );
        assert_eq!(sway_only("bindsym --to-code"), ["--to-code"]);
    }
}
