//! The configuration of i3status-rs, the Wayland bar, located and judged
//! the way i3status-rs 0.40.0, as Regolith builds it, does at startup.
//!
//! - **Lookup.** An absolute name is tried as given. A relative one is tried
//!   beneath `i3status-rust/` (plus `themes/` or `icons/` for those) in the
//!   home's `.config`, then the home's `.local/share`, then `/usr/share`.
//!   Each candidate without an extension is followed by the same path with
//!   `.toml` appended. The first candidate that exists (links followed)
//!   wins.
//! - **Refusals.** The bar shows one error and no blocks when the file is
//!   not UTF-8 text or not a file, is not TOML, has an unknown top-level
//!   key, a `block` key that is not a list of tables, a block entry without
//!   a string `block` or with a name i3status-rs does not know, an old
//!   string-form `theme` or `icons`, an unknown key in the `theme` or
//!   `icons` table, a `regolith_look` there that is not a boolean, or
//!   names a theme or icon set that cannot be found or is not TOML. A name
//!   that cannot be found at all is missing, not refused.
//! - **Regolith's build.** Regolith's i3status-rs also reads
//!   `regolith_look` in the `theme` and `icons` tables (true lays the
//!   session look's colours or symbols over the theme or icon set), and
//!   Regolith's packages ship a configuration that sets it.
//!
//! Block keys and their types are not checked: i3status-rs reports those
//! inside the block alone. What the program itself reports about a
//! configuration is read by [`doctor`].

pub mod doctor;
pub mod fragments;

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;

use serde::Deserialize;
use toml::{Spanned, Table, Value};

use crate::rootfs::{FileKind, FsError, RootFs};

const BLOCK_NAMES: &str = include_str!("../../../data/i3status-rs-blocks.txt");

/// The top-level keys i3status-rs knows.
const TOP_LEVEL: [&str; 9] = [
    "theme",
    "icons",
    "icons_format",
    "invert_scrolling",
    "geolocator",
    "double_click_delay",
    "error_format",
    "error_fullscreen_format",
    "block",
];

/// The keys of the `theme` table.
const THEME_KEYS: [&str; 3] = ["theme", "overrides", LOOK];

/// The keys of the `icons` table.
const ICONS_KEYS: [&str; 3] = ["icons", "overrides", LOOK];

/// The boolean key of the `theme` and `icons` tables that only Regolith's
/// build reads.
const LOOK: &str = "regolith_look";

/// Whether `name` is a block name of the released i3status-rs.
pub fn is_block_name(name: &str) -> bool {
    BLOCK_NAMES
        .lines()
        .map(str::trim)
        .any(|line| !line.starts_with('#') && line == name)
}

/// The paths tried for `name`, in order: `subdir` is `themes` or `icons`,
/// or `None` for the configuration itself.
pub fn candidates(name: &str, subdir: Option<&str>, home: Option<&str>) -> Vec<String> {
    let mut bases = Vec::new();
    if name.starts_with('/') {
        bases.push(name.to_owned());
    } else {
        let mut dirs = Vec::new();
        if let Some(home) = home.map(|h| h.trim_end_matches('/')) {
            dirs.push(format!("{home}/.config"));
            dirs.push(format!("{home}/.local/share"));
        }
        dirs.push("/usr/share".to_owned());
        for dir in dirs {
            let mut base = format!("{dir}/i3status-rust/");
            if let Some(subdir) = subdir {
                base.push_str(subdir);
                base.push('/');
            }
            base.push_str(name);
            bases.push(base);
        }
    }
    let mut out = Vec::new();
    for base in bases {
        let bare = Path::new(&base).extension().is_none();
        let with_extension = bare.then(|| format!("{base}.toml"));
        out.push(base);
        out.extend(with_extension);
    }
    out
}

/// The first candidate for `name` that exists.
pub fn find(
    fs: &RootFs,
    name: &str,
    subdir: Option<&str>,
    home: Option<&str>,
) -> Result<Option<String>, FsError> {
    for candidate in candidates(name, subdir, home) {
        match fs.kind(&candidate) {
            Ok(FileKind::Missing) | Err(FsError::TooManyLinks { .. }) => {}
            Ok(_) => return Ok(Some(candidate)),
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}

/// How i3status-rs takes the configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// It runs its blocks.
    Loaded,
    /// It shows one error line.
    Refused,
    /// The name cannot be found.
    Missing,
}

impl Outcome {
    /// The outcome's word.
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Loaded => "loaded",
            Outcome::Refused => "refused",
            Outcome::Missing => "missing",
        }
    }
}

/// Why the configuration is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// The file at fault: the configuration, or a theme or icon set.
    pub path: String,
    /// The line, when one is to blame.
    pub line: Option<u32>,
    /// What is wrong.
    pub message: String,
}

/// One `[[block]]` entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    /// The block name.
    pub block: String,
    /// Its position among the blocks, from 0.
    pub index: usize,
    /// The line of its `[[block]]` header, or of the `block` key when the
    /// entry has no header of its own.
    pub line: u32,
    /// Its other settings.
    pub settings: Table,
    /// Where each setting's value lies in the file, as a byte range.
    pub spans: BTreeMap<String, Range<usize>>,
}

impl Block {
    /// A setting holding a string.
    pub fn string(&self, key: &str) -> Option<&str> {
        self.settings.get(key).and_then(Value::as_str)
    }

    /// The settings as JSON: TOML dates and times become their TOML text,
    /// and floats JSON cannot hold (`nan`, `inf`) become `null`.
    pub fn settings_json(&self) -> serde_json::Value {
        json(&Value::Table(self.settings.clone()))
    }
}

/// A TOML value as JSON.
fn json(value: &Value) -> serde_json::Value {
    match value {
        Value::String(s) => s.clone().into(),
        Value::Integer(i) => (*i).into(),
        Value::Float(f) => {
            serde_json::Number::from_f64(*f).map_or(serde_json::Value::Null, Into::into)
        }
        Value::Boolean(b) => (*b).into(),
        Value::Datetime(d) => d.to_string().into(),
        Value::Array(items) => items.iter().map(json).collect(),
        Value::Table(table) => table.iter().map(|(k, v)| (k.clone(), json(v))).collect(),
    }
}

/// The configuration as i3status-rs takes it.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusConfig {
    /// The name as configured, `~/` expanded.
    pub name: String,
    /// The file found.
    pub path: Option<String>,
    /// The outcome.
    pub outcome: Outcome,
    /// Why it is refused.
    pub refusal: Option<Refusal>,
    /// The blocks, in order; empty unless loaded.
    pub blocks: Vec<Block>,
}

impl StatusConfig {
    /// Reads the block declarations in the selected file. Other diagnostics
    /// can use these settings independently of theme and icon availability.
    pub fn declared_blocks(
        fs: &RootFs,
        name: &str,
        home: Option<&str>,
    ) -> Result<Vec<Block>, FsError> {
        let Some(path) = find(fs, name, None, home)? else {
            return Ok(Vec::new());
        };
        let Some(text) = read_text(fs, &path)? else {
            return Ok(Vec::new());
        };
        let judge = Judge {
            path: &path,
            text: text.trim_end(),
        };
        Ok(parse_blocks(&judge, false).unwrap_or_default())
    }

    /// Locates and judges the configuration `name`.
    pub fn load(fs: &RootFs, name: &str, home: Option<&str>) -> Result<StatusConfig, FsError> {
        let mut config = StatusConfig {
            name: name.to_owned(),
            path: None,
            outcome: Outcome::Missing,
            refusal: None,
            blocks: Vec::new(),
        };
        let Some(path) = find(fs, name, None, home)? else {
            return Ok(config);
        };
        config.path = Some(path.clone());
        match judge(fs, &path, home)? {
            Ok(blocks) => {
                config.outcome = Outcome::Loaded;
                config.blocks = blocks;
            }
            Err(refusal) => {
                config.outcome = Outcome::Refused;
                config.refusal = Some(refusal);
            }
        }
        Ok(config)
    }
}

/// The text of a file i3status-rs reads; `None` when it cannot be read as
/// UTF-8 text.
fn read_text(fs: &RootFs, path: &str) -> Result<Option<String>, FsError> {
    let bytes = match fs.read(path) {
        Ok(Some(bytes)) => bytes,
        Ok(None) | Err(FsError::Io { .. }) => return Ok(None),
        Err(e) => return Err(e),
    };
    Ok(String::from_utf8(bytes).ok())
}

fn line_of(text: &str, offset: usize) -> u32 {
    let count = text.as_bytes()[..offset.min(text.len())]
        .iter()
        .filter(|&&b| b == b'\n')
        .count();
    u32::try_from(count + 1).unwrap_or(u32::MAX)
}

/// A refusal builder for one file.
struct Judge<'a> {
    path: &'a str,
    text: &'a str,
}

impl Judge<'_> {
    fn refuse(&self, offset: Option<usize>, message: String) -> Refusal {
        Refusal {
            path: self.path.to_owned(),
            line: offset.map(|o| line_of(self.text, o)),
            message,
        }
    }

    /// Parses the text as TOML into `T`.
    fn parse<T: for<'de> Deserialize<'de>>(&self) -> Result<T, Refusal> {
        toml::from_str(self.text).map_err(|err| {
            let offset = err
                .span()
                .filter(|span| *span != (0..0))
                .map(|span| span.start);
            self.refuse(offset, err.message().to_owned())
        })
    }
}

type SpannedTable = BTreeMap<Spanned<String>, Spanned<Value>>;

#[derive(Deserialize)]
struct Blocks {
    #[serde(default)]
    block: Vec<Spanned<BTreeMap<Spanned<String>, Spanned<Value>>>>,
}

fn judge(
    fs: &RootFs,
    path: &str,
    home: Option<&str>,
) -> Result<Result<Vec<Block>, Refusal>, FsError> {
    let Some(raw) = read_text(fs, path)? else {
        return Ok(Err(Refusal {
            path: path.to_owned(),
            line: None,
            message: format!("Failed to read file: {path}"),
        }));
    };
    // i3status-rs trims the end of the text before parsing it.
    let text = raw.trim_end();
    let judge = Judge { path, text };
    let top: SpannedTable = match judge.parse() {
        Ok(top) => top,
        Err(refusal) => return Ok(Err(refusal)),
    };
    for (key, value) in &top {
        if let Err(refusal) = judge_field(fs, &judge, key.get_ref(), key.span().start, value, home)?
        {
            return Ok(Err(refusal));
        }
    }
    Ok(parse_blocks(&judge, true))
}

fn judge_field(
    fs: &RootFs,
    judge: &Judge<'_>,
    key: &str,
    offset: usize,
    value: &Spanned<Value>,
    home: Option<&str>,
) -> Result<Result<(), Refusal>, FsError> {
    let error = match key {
        key if !TOP_LEVEL.contains(&key) => Some(format!("unknown field `{key}`")),
        "block"
            if !value
                .get_ref()
                .as_array()
                .is_some_and(|items| items.iter().all(Value::is_table)) =>
        {
            Some("`block` must be a list of tables".into())
        }
        what @ ("theme" | "icons") => return look_up(fs, judge, what, value, home),
        _ => None,
    };
    Ok(error.map_or(Ok(()), |message| Err(judge.refuse(Some(offset), message))))
}

fn block_name(value: Option<&Value>, known_only: bool) -> Result<&str, String> {
    let block = value
        .ok_or_else(|| "missing field `block`".to_owned())?
        .as_str()
        .ok_or_else(|| "block must be a string".to_owned())?;
    if known_only && !is_block_name(block) {
        return Err(format!("unknown block '{block}'"));
    }
    Ok(block)
}

fn parse_blocks(judge: &Judge<'_>, known_only: bool) -> Result<Vec<Block>, Refusal> {
    let entries = judge.parse::<Blocks>()?.block;
    let mut blocks = Vec::new();
    for (index, entry) in entries.into_iter().enumerate() {
        let header = entry.span().start;
        let mut name = None;
        let mut settings = Table::new();
        let mut spans = BTreeMap::new();
        for (key, value) in entry.into_inner() {
            if key.get_ref() == "block" {
                name = Some(value);
            } else {
                spans.insert(key.get_ref().clone(), value.span());
                settings.insert(key.into_inner(), value.into_inner());
            }
        }
        let start = name.as_ref().map_or(header, |name| name.span().start);
        let block = block_name(name.as_ref().map(Spanned::get_ref), known_only)
            .map_err(|message| judge.refuse(Some(start), message))?;
        blocks.push(Block {
            block: block.to_owned(),
            index,
            line: line_of(judge.text, header.min(start)),
            settings,
            spans,
        });
    }
    Ok(blocks)
}

/// Checks the `theme` or `icons` table (`what`) and finds the file it
/// names.
fn look_up(
    fs: &RootFs,
    judge: &Judge<'_>,
    what: &str,
    value: &Spanned<Value>,
    home: Option<&str>,
) -> Result<Result<(), Refusal>, FsError> {
    let (subdir, keys, default, label) = match what {
        "theme" => ("themes", &THEME_KEYS, "plain", "Theme"),
        _ => ("icons", &ICONS_KEYS, "none", "Icon set"),
    };
    let start = Some(value.span().start);
    let Some(table) = value.get_ref().as_table() else {
        let message = match value.get_ref() {
            Value::String(name) => {
                format!(
                    "`{what} = \"{name}\"` is the old form; write `[{what}]` with `{what} = \"{name}\"`"
                )
            }
            _ => format!("`{what}` must be a table"),
        };
        return Ok(Err(judge.refuse(start, message)));
    };
    if let Some(unknown) = table.keys().find(|k| !keys.contains(&k.as_str())) {
        return Ok(Err(
            judge.refuse(start, format!("unknown field `{unknown}` in `{what}`"))
        ));
    }
    if table.get(LOOK).is_some_and(|look| !look.is_bool()) {
        return Ok(Err(
            judge.refuse(start, format!("`{what}.{LOOK}` must be true or false"))
        ));
    }
    let name = match table.get(keys[0]) {
        None => default,
        Some(Value::String(name)) => name,
        Some(_) => {
            return Ok(Err(
                judge.refuse(start, format!("`{what}.{}` must be a string", keys[0]))
            ));
        }
    };
    if what == "icons" && name == "none" {
        return Ok(Ok(()));
    }
    let Some(file) = find(fs, name, Some(subdir), home)? else {
        return Ok(Err(
            judge.refuse(start, format!("{label} '{name}' not found"))
        ));
    };
    let Some(text) = read_text(fs, &file)? else {
        return Ok(Err(Refusal {
            path: file.clone(),
            line: None,
            message: format!("Failed to read file: {file}"),
        }));
    };
    let text = text.trim_end();
    let inner = Judge { path: &file, text };
    Ok(inner.parse::<Table>().map(drop))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempTree;

    #[test]
    fn block_declarations_do_not_need_the_theme_or_icons() {
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        let path = "/etc/i3status/config.toml";
        assert!(
            StatusConfig::declared_blocks(&fs, path, None)
                .unwrap()
                .is_empty()
        );
        tree.file(path, [0xff]);
        assert!(
            StatusConfig::declared_blocks(&fs, path, None)
                .unwrap()
                .is_empty()
        );
        tree.file(
            path,
            "[theme]\ntheme = 'missing'\n[icons]\nicons = 'missing'\n[[block]]\nblock = 'sound'\ndriver = 'pulseaudio'\n",
        );
        let blocks = StatusConfig::declared_blocks(&fs, path, None).unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].block, "sound");
        assert_eq!(blocks[0].string("driver"), Some("pulseaudio"));
    }

    #[test]
    fn names_are_searched_like_i3status_rs() {
        assert_eq!(
            candidates("config", None, Some("/home/u")),
            [
                "/home/u/.config/i3status-rust/config",
                "/home/u/.config/i3status-rust/config.toml",
                "/home/u/.local/share/i3status-rust/config",
                "/home/u/.local/share/i3status-rust/config.toml",
                "/usr/share/i3status-rust/config",
                "/usr/share/i3status-rust/config.toml",
            ]
        );
        assert_eq!(candidates("/etc/a.toml", None, None), ["/etc/a.toml"]);
        assert_eq!(
            candidates("x/slick", Some("themes"), None),
            [
                "/usr/share/i3status-rust/themes/x/slick",
                "/usr/share/i3status-rust/themes/x/slick.toml"
            ]
        );
        assert_eq!(
            candidates("a.", None, None),
            ["/usr/share/i3status-rust/a."]
        );
    }

    fn load(tree: &TempTree, text: &str) -> StatusConfig {
        tree.file("/home/u/.config/i3status-rust/config.toml", text);
        let fs = RootFs::new(tree.root()).unwrap();
        StatusConfig::load(&fs, "config", Some("/home/u")).unwrap()
    }

    #[test]
    fn configurations_load_or_are_refused() {
        let tree = TempTree::new();
        tree.file(
            "/usr/share/i3status-rust/themes/plain.toml",
            "idle_bg = \"#000000\"\n",
        );
        tree.file(
            "/usr/share/i3status-rust/icons/awesome6.toml",
            "bat = \"B\"\n",
        );
        let fs = RootFs::new(tree.root()).unwrap();
        assert_eq!(
            StatusConfig::load(&fs, "config", Some("/home/u"))
                .unwrap()
                .outcome,
            Outcome::Missing
        );

        let config = load(&tree, "");
        assert_eq!((config.outcome, config.blocks.len()), (Outcome::Loaded, 0));

        let config = load(
            &tree,
            "[theme]\ntheme = \"plain\"\n[icons]\nicons = \"awesome6\"\n\n[[block]]\nblock = \"time\"\ninterval = 5\n\n[[block]]\nblock = \"battery\"\ndevice = \"BAT0\"\n",
        );
        assert_eq!(config.outcome, Outcome::Loaded);
        assert_eq!(config.blocks[1].block, "battery");
        assert_eq!((config.blocks[0].line, config.blocks[1].line), (6, 10));
        assert_eq!(config.blocks[1].string("device"), Some("BAT0"));
        let span = config.blocks[1].spans["device"].clone();
        let text = std::fs::read_to_string(tree.path("/home/u/.config/i3status-rust/config.toml"))
            .unwrap();
        assert_eq!(&text[span], "\"BAT0\"");
        assert_eq!(config.blocks[1].index, 1);

        for (text, line) in [
            ("[[block]\nblock = \"time\"\n", Some(1)),
            ("[[block]]\nblock = \"nope\"\n", Some(2)),
            ("[[block]]\ninterval = 1\n", Some(1)),
            ("\nfoo = 1\n", Some(2)),
            ("theme = \"plain\"\n", Some(1)),
            ("icons = \"awesome6\"\n", Some(1)),
            ("[theme]\ntheme = \"no-such-theme\"\n", Some(1)),
            ("\n[icons]\nicons = \"awesome6\"\nextra = 1\n", Some(2)),
            ("[[block]]\nblock = \"maildir\"\n", Some(2)),
        ] {
            let config = load(&tree, text);
            assert_eq!(config.outcome, Outcome::Refused, "{text}");
            assert_eq!(config.refusal.unwrap().line, line, "{text}");
        }
        // Block keys are not judged.
        assert_eq!(
            load(&tree, "[[block]]\nblock = \"time\"\nnope = []\n").outcome,
            Outcome::Loaded
        );
    }

    #[test]
    fn regolith_look_is_a_boolean_in_theme_and_icons() {
        let tree = TempTree::new();
        tree.file(
            "/usr/share/i3status-rust/themes/semi-native.toml",
            "idle_bg = \"#000000\"\n",
        );
        tree.file(
            "/usr/share/i3status-rust/icons/awesome4.toml",
            "time = \"T\"\n",
        );
        // The head of the configuration Regolith's packages ship.
        let shipped = "[theme]\ntheme = \"semi-native\"\nregolith_look = true\n\n[icons]\nicons = \"awesome4\"\nregolith_look = true\n\n[[block]]\nblock = \"time\"\n";
        let config = load(&tree, shipped);
        assert_eq!((config.outcome, config.blocks.len()), (Outcome::Loaded, 1));
        for text in [
            "[theme]\ntheme = \"semi-native\"\nregolith_look = false\n",
            "[icons]\nregolith_look = true\n",
            "[theme]\ntheme = \"semi-native\"\nregolith_look = true\n[theme.overrides]\nidle_bg = \"#123456\"\n",
        ] {
            assert_eq!(load(&tree, text).outcome, Outcome::Loaded, "{text}");
        }
        for (text, message) in [
            (
                "\n[theme]\nregolith_look = \"yes\"\n",
                "`theme.regolith_look` must be true or false",
            ),
            (
                "\n[icons]\nicons = \"awesome4\"\nregolith_look = 1\n",
                "`icons.regolith_look` must be true or false",
            ),
            (
                "\n[icons]\nregolith-look = true\n",
                "unknown field `regolith-look` in `icons`",
            ),
        ] {
            let config = load(&tree, text);
            assert_eq!(config.outcome, Outcome::Refused, "{text}");
            let refusal = config.refusal.unwrap();
            assert_eq!(
                (refusal.line, refusal.message.as_str()),
                (Some(2), message),
                "{text}"
            );
        }
        // At the top level it is still an unknown key.
        let config = load(&tree, "regolith_look = true\n");
        assert_eq!(config.outcome, Outcome::Refused);
        assert_eq!(
            config.refusal.unwrap().message,
            "unknown field `regolith_look`"
        );
    }

    #[test]
    fn outcome_words_and_settings_as_json() {
        let words: Vec<&str> = [Outcome::Loaded, Outcome::Refused, Outcome::Missing]
            .into_iter()
            .map(Outcome::as_str)
            .collect();
        assert_eq!(words, ["loaded", "refused", "missing"]);
        let tree = TempTree::new();
        let config = load(
            &tree,
            "[[block]]\nblock = \"time\"\nformat = \"%H:%M\"\ninterval = 5\nratio = 1.5\nodd = nan\nshow = true\nsince = 1979-05-27T07:32:00Z\nlist = [1, \"a\"]\n[block.click]\nbutton = \"left\"\n",
        );
        assert_eq!(config.outcome, Outcome::Loaded);
        assert_eq!(
            config.blocks[0].settings_json(),
            serde_json::json!({
                "format": "%H:%M",
                "interval": 5,
                "ratio": 1.5,
                "odd": null,
                "show": true,
                "since": "1979-05-27T07:32:00Z",
                "list": [1, "a"],
                "click": { "button": "left" },
            })
        );
    }

    #[test]
    fn values_of_the_wrong_kind_are_refused() {
        let tree = TempTree::new();
        tree.file("/usr/share/i3status-rust/themes/plain.toml", "");
        let refusal = |text: &str| {
            let config = load(&tree, text);
            assert_eq!(config.outcome, Outcome::Refused, "{text}");
            let refusal = config.refusal.unwrap();
            (refusal.line, refusal.message)
        };
        assert_eq!(
            refusal("block = 1\n"),
            (Some(1), "`block` must be a list of tables".to_owned())
        );
        assert_eq!(
            refusal("[[block]]\nblock = 1\n"),
            (Some(2), "block must be a string".to_owned())
        );
        assert_eq!(
            refusal("theme = 1\n"),
            (Some(1), "`theme` must be a table".to_owned())
        );
        // Refusals of the look name the line of its table.
        assert_eq!(
            refusal("[theme]\ntheme = 1\n"),
            (Some(1), "`theme.theme` must be a string".to_owned())
        );
        // A known top-level setting is no block and no look.
        assert_eq!(
            load(&tree, "invert_scrolling = true\n").outcome,
            Outcome::Loaded
        );
    }

    #[test]
    fn files_that_cannot_be_read() {
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        // A configuration and a theme the user may not read.
        let config = load(&tree, "[theme]\ntheme = \"locked\"\n");
        let path = tree.path("/home/u/.config/i3status-rust/config.toml");
        tree.file("/usr/share/i3status-rust/themes/locked.toml", "");
        let locked = |path: &std::path::Path| {
            std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o000))
                .unwrap();
        };
        assert_eq!(config.outcome, Outcome::Refused);
        locked(&tree.path("/usr/share/i3status-rust/themes/locked.toml"));
        let config = StatusConfig::load(&fs, "config", Some("/home/u")).unwrap();
        let refusal = config.refusal.unwrap();
        assert_eq!(refusal.path, "/usr/share/i3status-rust/themes/locked.toml");
        assert_eq!(
            refusal.message,
            "Failed to read file: /usr/share/i3status-rust/themes/locked.toml"
        );
        locked(&path);
        let config = StatusConfig::load(&fs, "config", Some("/home/u")).unwrap();
        assert_eq!(
            config.refusal.unwrap().message,
            "Failed to read file: /home/u/.config/i3status-rust/config.toml"
        );
        // A file too large to read, and a name that is no path in the root,
        // are errors of the reader.
        tree.file("/etc/big.toml", "");
        let big = std::fs::File::options()
            .write(true)
            .open(tree.path("/etc/big.toml"))
            .unwrap();
        big.set_len(crate::rootfs::MAX_FILE_SIZE + 1).unwrap();
        assert!(matches!(
            StatusConfig::load(&fs, "/etc/big.toml", None),
            Err(FsError::TooLarge(_))
        ));
        assert!(matches!(
            find(&fs, "/etc/../x", None, None),
            Err(FsError::Forbidden(_))
        ));
    }
}
