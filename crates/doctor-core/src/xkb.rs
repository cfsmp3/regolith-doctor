//! Keyboard layouts from the XKB data under `/usr/share/X11/xkb` in the
//! root, resolved as the X server and libxkbcommon resolve them.
//!
//! - [`rules`]: an RMLVO request (rules, model, layout, variant, options)
//!   to the KcCGST component names, through the rules file.
//! - The keycodes component gives each key name its keycode, aliases
//!   included.
//! - The symbols component gives each key its keysyms, group by group
//!   ([`compile`]); a key named by an alias merges into the real key, as
//!   both compilers resolve aliases before merging.
//! - [`keysym`]: keysym names and values.
//!
//! For each layout of the request, taken as group index `g`, and for every
//! keycode from 8 up, [`Keymap`] holds the keysyms of levels 1 and 2 (the
//! keycodes file of xkeyboard-config names keys above 255, such as
//! `<I418>` for KEY_SHUFFLE; libxkbcommon keeps them, an X server stops at
//! 255, so a reader for an X11 session leaves them out). A
//! key with fewer groups than `g + 1` wraps around: its group is `g` modulo
//! its group count; an empty group below the key's last one holds the
//! key's first group, as the compilers fill such gaps (a `ru:4` key over a
//! one-group `pc` key, say). Trailing `NoSymbol` levels are dropped and keys
//! with nothing are left out. Types and compat are named but not read.

mod keycodes;
pub mod keysym;
mod parse;
pub mod registry;
pub mod rules;
mod symbols;

use std::collections::{BTreeMap, HashMap};

pub use rules::{Kccgst, Rmlvo, Rules};

use crate::rootfs::{FileKind, FsError, RootFs};

/// The XKB data folder, as a path inside the root.
pub const XKB_DIR: &str = "/usr/share/X11/xkb";

fn file_tokens(fs: &RootFs, path: &str) -> Result<Option<Vec<parse::Token>>, FsError> {
    if fs.kind(path)? != FileKind::File {
        return Ok(None);
    }
    Ok(fs
        .read(path)?
        .map(|bytes| parse::tokens(&String::from_utf8_lossy(&bytes))))
}

/// The `xkb_symbols` section names in a file in any XKB tree.
/// Links are resolved inside the inspected root.
pub fn symbols_sections(fs: &RootFs, path: &str) -> Result<Option<Vec<String>>, FsError> {
    Ok(file_tokens(fs, path)?.map(|tokens| {
        parse::sections(&tokens, "xkb_symbols")
            .into_iter()
            .map(|section| section.name)
            .collect()
    }))
}

/// How deep includes may nest.
const MAX_INCLUDE_DEPTH: usize = 15;

/// Why a keymap could not be made.
#[derive(Debug, thiserror::Error)]
pub enum XkbError {
    /// A file could not be read.
    #[error(transparent)]
    Fs(#[from] FsError),
    /// The rules file is missing.
    #[error("there is no rules file {0}")]
    NoRules(String),
    /// An included file or section is missing or malformed.
    #[error("{0}")]
    Include(String),
}

/// Files read while compiling, by path, tokenized once.
pub(crate) struct Data<'a> {
    fs: &'a RootFs,
    files: HashMap<String, Option<Vec<parse::Token>>>,
}

impl<'a> Data<'a> {
    fn new(fs: &'a RootFs) -> Self {
        Data {
            fs,
            files: HashMap::new(),
        }
    }

    /// The section `section` (the default one when `None`) of the
    /// `xkb_<kind>` sections of `<folder>/<file>`; `None` when the file or
    /// the section does not exist.
    pub(crate) fn section(
        &mut self,
        folder: &str,
        kind: &str,
        file: &str,
        section: Option<&str>,
    ) -> Result<Option<parse::Section>, XkbError> {
        if file.starts_with('/') || file.split('/').any(|p| p.is_empty() || p == "..") {
            return Ok(None);
        }
        let path = format!("{XKB_DIR}/{folder}/{file}");
        if !self.files.contains_key(&path) {
            let tokens = file_tokens(self.fs, &path)?;
            self.files.insert(path.clone(), tokens);
        }
        let Some(tokens) = &self.files[&path] else {
            return Ok(None);
        };
        let sections = parse::sections(tokens, kind);
        let chosen = match section {
            Some(name) => sections.into_iter().find(|s| s.name == name),
            None => {
                let default = sections.iter().position(|s| s.default).unwrap_or(0);
                sections.into_iter().nth(default)
            }
        };
        Ok(chosen)
    }
}

impl parse::Include {
    /// `file(section)` or `file`.
    pub(crate) fn describe(&self) -> String {
        match &self.section {
            Some(section) => format!("{}({section})", self.file),
            None => self.file.clone(),
        }
    }
}

/// The keys of one layout: keycode to the keysyms of levels 1 and 2
/// (trailing `NoSymbol` dropped), or why the layout has none.
pub type LayoutKeys = Result<BTreeMap<u32, Vec<u32>>, String>;

/// One layout of a keymap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// The layout name.
    pub layout: String,
    /// The variant; empty for none.
    pub variant: String,
    /// What each key types.
    pub keys: LayoutKeys,
}

impl Layout {
    /// The keysyms of levels 1 and 2 of a key (`0` for none).
    pub fn levels(&self, keycode: u32) -> [u32; 2] {
        let Ok(keys) = &self.keys else {
            return [0, 0];
        };
        match keys.get(&keycode) {
            Some(syms) => [
                syms.first().copied().unwrap_or(0),
                syms.get(1).copied().unwrap_or(0),
            ],
            None => [0, 0],
        }
    }
}

/// A compiled request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    /// The request, with its defaults filled in.
    pub rmlvo: Rmlvo,
    /// Its components.
    pub kccgst: Kccgst,
    /// Its layouts, in order.
    pub layouts: Vec<Layout>,
}

/// Fills in the defaults of a request: rules `evdev`, model `pc105`,
/// layout `us`.
pub fn with_defaults(mut rmlvo: Rmlvo) -> Rmlvo {
    if rmlvo.rules.is_empty() {
        rmlvo.rules = "evdev".to_owned();
    }
    if rmlvo.model.is_empty() {
        rmlvo.model = "pc105".to_owned();
    }
    if rmlvo.layout.is_empty() {
        rmlvo.layout = "us".to_owned();
    }
    rmlvo
}

/// Compiles a request. A layout whose symbols file or section is missing,
/// or whose name is empty inside the list (`,us`), gets an error of its
/// own; the others are still compiled.
pub fn compile(fs: &RootFs, rmlvo: &Rmlvo) -> Result<Keymap, XkbError> {
    let rmlvo = with_defaults(rmlvo.clone());
    if rmlvo.rules.contains('/') || rmlvo.rules.starts_with('.') {
        return Err(XkbError::NoRules(rmlvo.rules.clone()));
    }
    let path = format!("{XKB_DIR}/rules/{}", rmlvo.rules);
    let text = match fs.kind(&path)? {
        FileKind::File => fs.read_to_string(&path)?,
        _ => None,
    };
    let Some(text) = text else {
        return Err(XkbError::NoRules(rmlvo.rules.clone()));
    };
    let kccgst = Rules::parse(&text).resolve(&rmlvo);
    let mut data = Data::new(fs);
    let keycodes = keycodes::load(&mut data, &kccgst.keycodes)?;
    let compiled = symbols::compile(&mut data, &kccgst.symbols, &keycodes)?;
    let mut by_code: BTreeMap<u32, &symbols::Key> = BTreeMap::new();
    for key in &compiled.keys {
        if let Some(code) = keycodes.code(&key.name) {
            by_code.insert(code, key);
        }
    }
    let layouts = rmlvo
        .layouts()
        .into_iter()
        .enumerate()
        .map(|(g, (layout, variant))| {
            let failures: Vec<&str> = compiled
                .failed
                .iter()
                .filter(|(group, _)| *group == g)
                .map(|(_, why)| why.as_str())
                .collect();
            let keys = if layout.is_empty() {
                // An empty name inside the list (`,us`): no symbols file
                // stands for it.
                Err(format!("layout {} of the list has an empty name", g + 1))
            } else if failures.is_empty() {
                Ok(layout_keys(&by_code, g))
            } else {
                Err(failures.join("; "))
            };
            Layout {
                layout,
                variant,
                keys,
            }
        })
        .collect();
    Ok(Keymap {
        rmlvo,
        kccgst,
        layouts,
    })
}

/// The levels 1 and 2 of every key in group `g`, wrapping keys with fewer
/// groups.
fn layout_keys(by_code: &BTreeMap<u32, &symbols::Key>, g: usize) -> BTreeMap<u32, Vec<u32>> {
    let mut out = BTreeMap::new();
    for (&code, key) in by_code.range(8..) {
        let count = key.group_count();
        if count == 0 {
            continue;
        }
        // An empty group between defined ones holds the first group, as
        // libxkbcommon and xkbcomp fill such gaps.
        let group = match key.groups.get(g % count) {
            Some(grp) if grp.defined() => g % count,
            _ => 0,
        };
        let Some(levels) = key.groups.get(group).map(|grp| &grp.levels) else {
            continue;
        };
        let width = if key.kind(group) == Some("ONE_LEVEL") {
            1
        } else {
            2
        };
        let mut syms: Vec<u32> = levels
            .iter()
            .take(width)
            .map(|l| l.unwrap_or(keysym::NO_SYMBOL))
            .collect();
        while syms.last() == Some(&keysym::NO_SYMBOL) {
            syms.pop();
        }
        if !syms.is_empty() {
            out.insert(code, syms);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempTree;

    fn tree() -> TempTree {
        let tree = TempTree::new();
        tree.file(
            "/usr/share/X11/xkb/rules/evdev",
            "! model = keycodes\n * = evdev\n! layout = keycodes\n * = +aliases(qwerty)\n\
             ! layout[1] = keycodes\n * = +aliases(qwerty)\n\
             ! model layout = symbols\n * * = pc+%l%(v)\n! model layout[1] = symbols\n * * = pc+%l[1]%(v[1])\n\
             ! model layout[2] = symbols\n * * = +%l[2]%(v[2]):2\n\
             ! model layout[3] = symbols\n * * = +%l[3]%(v[3]):3\n! model = symbols\n * = +inet(evdev)\n\
             ! model = types\n * = complete\n! model layout = compat\n * * = complete\n\
             ! model layout[1] = compat\n * * = complete\n",
        );
        tree.file(
            "/usr/share/X11/xkb/keycodes/evdev",
            "default xkb_keycodes \"evdev\" { minimum = 8; <AE01> = 10; <AE02> = 11; <AD01> = 24; <LSGT> = 94; <ESC> = 9; alias <MENU> = <COMP>; };",
        );
        tree.file(
            "/usr/share/X11/xkb/keycodes/aliases",
            "default xkb_keycodes \"qwerty\" { alias <LatQ> = <AD01>; };",
        );
        tree.file(
            "/usr/share/X11/xkb/symbols/pc",
            "default partial xkb_symbols \"pc105\" { key <ESC> {[ Escape ]}; key <LSGT> {[ less, greater, bar, brokenbar ]}; };",
        );
        tree.file(
            "/usr/share/X11/xkb/symbols/inet",
            "xkb_symbols \"evdev\" { };",
        );
        tree.file(
            "/usr/share/X11/xkb/symbols/us",
            "default xkb_symbols \"basic\" { key <AE01> {[ 1, exclam ]}; key <AE02> {[ 2, at ]}; key <LatQ> {[ q, Q ]}; };\n\
             xkb_symbols \"one\" { include \"us(basic)\" key <AE01> { type=\"ONE_LEVEL\", [ 1, exclam ] }; };",
        );
        tree.file(
            "/usr/share/X11/xkb/symbols/fr",
            "xkb_symbols \"basic\" { key <AE01> {[ ampersand, 1 ]}; };\n\
             xkb_symbols \"azerty\" { include \"fr(basic)\" key <AD01> {[ a, A ]}; key <LSGT> {[ NoSymbol, x ]}; };",
        );
        tree
    }

    fn keymap(tree: &TempTree, layout: &str, variant: &str) -> Keymap {
        let fs = RootFs::new(tree.root()).unwrap();
        compile(
            &fs,
            &Rmlvo {
                layout: layout.into(),
                variant: variant.into(),
                ..Rmlvo::default()
            },
        )
        .unwrap()
    }

    #[test]
    fn layouts_compile_to_levels() {
        let tree = tree();
        let k = keymap(&tree, "fr", "azerty");
        assert_eq!(k.kccgst.symbols, "pc+fr(azerty)+inet(evdev)");
        let keys = k.layouts[0].keys.as_ref().unwrap();
        assert_eq!(keys[&10], [0x26, 0x31]);
        assert_eq!(keys[&24], [0x61, 0x41]);
        assert_eq!(keys[&94], [0x3c, 0x78]);
        assert_eq!(keys[&9], [0xff1b]);
        let k = keymap(&tree, "us", "one");
        assert_eq!(k.layouts[0].keys.as_ref().unwrap()[&10], [0x31]);
    }

    #[test]
    fn a_second_layout_wraps_keys_with_one_group() {
        let tree = tree();
        let k = keymap(&tree, "us,fr", "");
        assert_eq!(k.kccgst.symbols, "pc+us+fr:2+inet(evdev)");
        assert_eq!(k.layouts[0].levels(10), [0x31, 0x21]);
        assert_eq!(k.layouts[1].levels(10), [0x26, 0x31]);
        // Keys fr does not define: the escape key wraps; AE02 has an empty
        // group 2 only when fr defines nothing there, so it wraps too.
        assert_eq!(k.layouts[1].levels(9), [0xff1b, 0]);
        assert_eq!(k.layouts[1].levels(11), [0x32, 0x40]);
        assert_eq!(k.layouts[0].levels(24), [0x71, 0x51]);
    }

    #[test]
    fn an_empty_group_between_defined_ones_holds_the_first() {
        let tree = tree();
        let k = keymap(&tree, "us,us,fr", ",,azerty");
        assert_eq!(k.kccgst.symbols, "pc+us+us:2+fr(azerty):3+inet(evdev)");
        // LSGT: group 1 from pc, nothing from us in group 2, fr(azerty) in
        // group 3; group 2 is filled from group 1.
        assert_eq!(k.layouts[1].levels(94), [0x3c, 0x3e]);
        assert_eq!(k.layouts[2].levels(94), [0, 0x78]);
    }

    #[test]
    fn an_alias_merges_into_the_real_key() {
        let tree = tree();
        // us names AD01 through its alias LatQ, fr(azerty) by its real
        // name: one key with both groups, whichever comes later.
        for (layout, variant, q, a) in [("us,fr", ",azerty", 0, 1), ("fr,us", "azerty,", 1, 0)] {
            let k = keymap(&tree, layout, variant);
            assert_eq!(k.layouts[q].levels(24), [0x71, 0x51], "{layout}");
            assert_eq!(k.layouts[a].levels(24), [0x61, 0x41], "{layout}");
        }
    }

    #[test]
    fn a_missing_layout_is_an_error_of_its_own() {
        let tree = tree();
        let k = keymap(&tree, "us,xx", "");
        assert!(k.layouts[0].keys.is_ok());
        assert!(k.layouts[1].keys.is_err());
        let k = keymap(&tree, "us", "nosuch");
        assert!(k.layouts[0].keys.is_err());
    }

    #[test]
    fn an_empty_layout_name_in_the_list_is_an_error_of_its_own() {
        let tree = tree();
        let k = keymap(&tree, ",us", "");
        assert_eq!(k.layouts.len(), 2);
        assert_eq!(k.layouts[0].layout, "");
        assert!(k.layouts[0].keys.is_err());
        assert_eq!(k.layouts[1].levels(10), [0x31, 0x21]);
        let k = keymap(&tree, "us,,fr", "");
        assert!(k.layouts[1].keys.is_err());
        assert!(k.layouts[0].keys.is_ok() && k.layouts[2].keys.is_ok());
        // Trailing empty names are dropped, not errors.
        let k = keymap(&tree, "us,", "");
        assert_eq!(k.layouts.len(), 1);
        assert!(k.layouts[0].keys.is_ok());
    }

    #[test]
    fn keys_without_groups_or_keycodes_and_trailing_empty_levels() {
        let tree = tree();
        tree.file(
            "/usr/share/X11/xkb/symbols/zz",
            "default xkb_symbols \"z\" { key <AE01> { }; key <AE02> {[ 2, NoSymbol ]}; key <NONE> {[ x ]}; };",
        );
        let k = keymap(&tree, "zz", "");
        let keys = k.layouts[0].keys.as_ref().unwrap();
        // A key with no group and one the keycodes do not name are left out;
        // a trailing empty level is dropped.
        assert!(!keys.contains_key(&10));
        assert_eq!(keys[&11], [0x32]);
        assert_eq!(keys.len(), 3);
        assert_eq!(k.layouts[0].levels(12), [0, 0]);
        let k = keymap(&tree, "xx", "");
        assert_eq!(k.layouts[0].levels(9), [0, 0]);
    }

    #[test]
    fn requests_keep_what_they_name_and_rules_must_be_a_plain_name() {
        let rmlvo = Rmlvo {
            rules: "base".into(),
            model: "pc104".into(),
            layout: "de".into(),
            ..Rmlvo::default()
        };
        assert_eq!(with_defaults(rmlvo.clone()), rmlvo);
        let tree = tree();
        let fs = RootFs::new(tree.root()).unwrap();
        for rules in ["../evdev", ".evdev", "nosuch"] {
            let request = Rmlvo {
                rules: rules.into(),
                ..Rmlvo::default()
            };
            assert_eq!(
                compile(&fs, &request).unwrap_err().to_string(),
                format!("there is no rules file {rules}")
            );
        }
    }

    #[test]
    fn sections_are_looked_up_only_inside_the_folder() {
        let tree = tree();
        let fs = RootFs::new(tree.root()).unwrap();
        let mut data = Data::new(&fs);
        for file in ["/usr/share/X11/xkb/symbols/us", "x/../us", "x//us"] {
            assert!(
                data.section("symbols", "xkb_symbols", file, None)
                    .unwrap()
                    .is_none(),
                "{file}"
            );
        }
        let us = data
            .section("symbols", "xkb_symbols", "us", Some("one"))
            .unwrap();
        assert_eq!(us.unwrap().name, "one");
    }
}
