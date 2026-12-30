//! polybar 3.7's command line, configuration search, INI sections with
//! `inherit`, and bar lookup.

use super::exists;
use crate::{FsError, RootFs};

/// Where the configuration of a start comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Located {
    /// The file polybar loads.
    Found(String),
    /// The `-c` path, which does not exist.
    Missing(String),
    /// No search-list path exists; the paths searched.
    NotFound(Vec<String>),
    /// `--config PATH` with a space, which polybar refuses.
    SpaceConfig(String),
    /// A relative path or an unknown variable: not judged.
    Unknown,
}

/// A start's command line, as polybar reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arguments {
    /// The `-c` path, when given.
    pub config: Option<String>,
    /// The bar name, the first positional word.
    pub name: Option<String>,
    /// More than one positional word: polybar refuses the command line.
    pub refused: bool,
    /// `--config PATH` with a space.
    pub space_config: Option<String>,
}

/// Reads polybar's options: `-l`, `-c`, `-d` and `-p` (and their long
/// forms) take a value; every other option is a flag.
pub fn arguments(args: &[String]) -> Arguments {
    let mut out = Arguments {
        config: None,
        name: None,
        refused: false,
        space_config: None,
    };
    let mut positional = 0;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if let Some(path) = arg
            .strip_prefix("--config=")
            .or_else(|| arg.strip_prefix("-c="))
        {
            out.config = Some(path.to_owned());
        } else if arg == "-c" {
            out.config = iter.next().cloned();
        } else if arg == "--config" {
            out.space_config = Some(iter.next().cloned().unwrap_or_default());
        } else if matches!(
            arg.as_str(),
            "-l" | "--log" | "-d" | "--dump" | "-p" | "--png"
        ) {
            iter.next();
        } else if arg.starts_with('-') {
        } else {
            positional += 1;
            if out.name.is_none() {
                out.name = Some(arg.clone());
            }
        }
    }
    out.refused = positional > 1;
    out
}

/// Expands a `-c` path as polybar does: a component starting with `~` is
/// the home, `$HOME` is the home; any other variable or a relative path
/// leaves it unknown.
pub fn expand(path: &str, home: Option<&str>) -> Option<String> {
    let home = home.map(|h| h.trim_end_matches('/'));
    let mut parts = Vec::new();
    for component in path.split('/') {
        if let Some(rest) = component.strip_prefix('~') {
            if rest.contains('$') {
                return None;
            }
            parts.push(format!("{}{rest}", home?));
        } else if let Some(name) = component.strip_prefix('$') {
            if !matches!(name, "HOME" | "{HOME}") {
                return None;
            }
            parts.push(home?.to_owned());
        } else {
            if component.contains('$') {
                return None;
            }
            parts.push(component.to_owned());
        }
    }
    let joined = parts.join("/");
    joined.starts_with('/').then_some(joined)
}

/// The search list without `-c`.
pub fn search_list(config_home: Option<&str>, home: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    let default = home.map(|h| format!("{}/.config", h.trim_end_matches('/')));
    let mut homes: Vec<String> = config_home.map(str::to_owned).into_iter().collect();
    if let Some(default) = default {
        if !homes.contains(&default) {
            homes.push(default);
        }
    }
    for dir in homes {
        let dir = dir.trim_end_matches('/');
        out.push(format!("{dir}/polybar/config"));
        out.push(format!("{dir}/polybar/config.ini"));
    }
    out.push("/etc/xdg/polybar/config.ini".to_owned());
    out.push("/etc/polybar/config.ini".to_owned());
    out
}

/// Finds the configuration a start loads.
pub fn locate(
    fs: &RootFs,
    args: &Arguments,
    config_home: Option<&str>,
    home: Option<&str>,
) -> Result<Located, FsError> {
    if let Some(path) = &args.space_config {
        return Ok(Located::SpaceConfig(path.clone()));
    }
    if let Some(path) = &args.config {
        let Some(path) = expand(path, home) else {
            return Ok(Located::Unknown);
        };
        return Ok(if exists(fs, &path)? {
            Located::Found(path)
        } else {
            Located::Missing(path)
        });
    }
    let list = search_list(config_home, home);
    for path in &list {
        if exists(fs, path)? {
            return Ok(Located::Found(path.clone()));
        }
    }
    Ok(Located::NotFound(list))
}

/// One key of a section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    /// Its name.
    pub name: String,
    /// Its value, one pair of enclosing double quotes removed.
    pub value: String,
    /// Its line.
    pub line: u32,
}

/// One section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// Its name, as in `bar/main`.
    pub name: String,
    /// Its line.
    pub line: u32,
    /// Its keys, as written.
    pub keys: Vec<Key>,
}

/// A polybar configuration file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ini {
    /// Its path.
    pub path: String,
    /// Its sections.
    pub sections: Vec<Section>,
}

impl Ini {
    /// Reads the file's sections; `include-file` and `include-directory`
    /// are not followed.
    pub fn parse(path: &str, text: &str) -> Ini {
        let mut sections: Vec<Section> = Vec::new();
        for (index, raw) in text.lines().enumerate() {
            let line = raw.trim();
            let number = index as u32 + 1;
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                sections.push(Section {
                    name: line[1..line.len() - 1].trim().to_owned(),
                    line: number,
                    keys: Vec::new(),
                });
                continue;
            }
            let Some((name, value)) = line.split_once('=') else {
                continue;
            };
            let Some(section) = sections.last_mut() else {
                continue;
            };
            let value = value.trim();
            let value = value
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or(value);
            section.keys.push(Key {
                name: name.trim().to_owned(),
                value: value.to_owned(),
                line: number,
            });
        }
        Ini {
            path: path.to_owned(),
            sections,
        }
    }

    /// A section by name.
    pub fn section(&self, name: &str) -> Option<&Section> {
        self.sections.iter().find(|s| s.name == name)
    }

    fn bases(section: &Section) -> impl Iterator<Item = &str> {
        section.keys.iter().flat_map(|key| match key.name.as_str() {
            "inherit" => key.value.split_whitespace().collect::<Vec<_>>(),
            name if name.starts_with("inherit") => vec![key.value.trim()],
            _ => Vec::new(),
        })
    }

    /// Whether a section names a base that is absent from the file.
    pub fn has_missing_base(&self) -> bool {
        self.sections
            .iter()
            .flat_map(Self::bases)
            .any(|base| self.section(base).is_none())
    }

    /// A section's keys with `inherit` applied: its own keys win, then
    /// each base in order, an earlier base winning over a later one. Keys
    /// whose value has a `${` reference are left out.
    pub fn keys(&self, name: &str) -> Vec<Key> {
        let Some(section) = self.section(name) else {
            return Vec::new();
        };
        let readable = |key: &Key| !key.value.contains("${");
        let mut out: Vec<Key> = section
            .keys
            .iter()
            .filter(|k| !k.name.starts_with("inherit"))
            .filter(|key| readable(key))
            .cloned()
            .collect();
        let mut own: Vec<String> = section.keys.iter().map(|k| k.name.clone()).collect();
        for base in Self::bases(section) {
            let Some(base) = self.section(base) else {
                continue;
            };
            for key in base.keys.iter().filter(|k| !k.name.starts_with("inherit")) {
                if own.contains(&key.name) {
                    continue;
                }
                own.push(key.name.clone());
                if readable(key) {
                    out.push(key.clone());
                }
            }
        }
        out
    }

    /// The value of a key in a section, `inherit` applied.
    pub fn key(&self, section: &str, name: &str) -> Option<Key> {
        self.keys(section).into_iter().find(|k| k.name == name)
    }

    /// The bar sections' names, in order.
    pub fn bars(&self) -> Vec<&str> {
        self.sections
            .iter()
            .filter_map(|s| s.name.strip_prefix("bar/"))
            .collect()
    }

    /// The bar polybar picks for a name, or why it stops.
    pub fn pick(&self, name: Option<&str>) -> Result<String, NoBar> {
        let bars = self.bars();
        match name {
            Some(name) if bars.contains(&name) => Ok(name.to_owned()),
            Some(name) => Err(NoBar::Undefined(name.to_owned())),
            None => match bars.as_slice() {
                [one] => Ok((*one).to_owned()),
                [] => Err(NoBar::None),
                _ => Err(NoBar::Several),
            },
        }
    }

    /// The modules a bar lists, with the `type =` key of each module
    /// section that has one.
    pub fn modules(&self, bar: &str) -> Vec<Key> {
        let section = format!("bar/{bar}");
        let mut out = Vec::new();
        for list in ["modules-left", "modules-center", "modules-right"] {
            let Some(key) = self.key(&section, list) else {
                continue;
            };
            for module in key.value.split_whitespace() {
                if let Some(kind) = self.key(&format!("module/{module}"), "type") {
                    out.push(kind);
                }
            }
        }
        out
    }
}

/// Why polybar finds no bar to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoBar {
    /// The named bar is not defined.
    Undefined(String),
    /// No bar section, and no name given.
    None,
    /// Several bar sections, and no name given.
    Several,
}

/// Whether a value is a true boolean.
pub fn truthy(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "true" | "yes" | "on" | "1"
    )
}

#[cfg(test)]
mod tests;
