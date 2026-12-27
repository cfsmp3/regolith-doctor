use std::collections::{BTreeMap, BTreeSet};

use doctor_core::installed::PackageSystem;
use doctor_core::session::join;
use doctor_core::wm::{self, Config, ExecKind, Model, Origin, Role, Variable, Wm};
use doctor_core::{CheckError, RootFs, Session};

use crate::session::{World, capture_folders, input_methods};

pub(super) const I3_PACKAGE: &str = "regolith-i3-touchpad-gestures";
pub(super) const SWAY_PACKAGE: &str = "regolith-sway-touchpad-gestures";
pub(super) const I3_PARTIAL: &str = "/usr/share/regolith/i3/config.d/61_touchpad_gestures";
pub(super) const SWAY_PARTIAL: &str = "/usr/share/regolith/sway/config.d/61_touchpad_guestures";
pub(super) const RWM: &str = "/usr/bin/rwm";
const CONFIG_DIR: &str = "regolith/rwm/conf.d";
const RWM_MARKER: &[u8] = b"Usage: rwm gestures [--variable NAME=VALUE]";
const XORG_MARKER: &[u8] = b"InitGestureClassDeviceStruct";
const LOOK: [&str; 2] = ["-t", "$ilia.stylesheet"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Direction {
    Right,
    Left,
    Up,
    Down,
}

impl Direction {
    fn parse(word: &str) -> Option<Self> {
        match word {
            "right" => Some(Self::Right),
            "left" => Some(Self::Left),
            "up" => Some(Self::Up),
            "down" => Some(Self::Down),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Right => "right",
            Self::Left => "left",
            Self::Up => "up",
            Self::Down => "down",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Swipe {
    pub fingers: u32,
    pub directions: BTreeSet<Direction>,
}

impl Swipe {
    fn single(fingers: u32, direction: Direction) -> Self {
        Self {
            fingers,
            directions: BTreeSet::from([direction]),
        }
    }

    pub(super) fn label(&self) -> String {
        let directions = self.directions.iter().map(|d| d.name()).collect::<Vec<_>>();
        format!("swipe:{}:{}", self.fingers, directions.join("+"))
    }
}

pub(super) fn shipped() -> impl Iterator<Item = (Swipe, String)> {
    [("three", 3), ("four", 4)]
        .into_iter()
        .flat_map(|(name, fingers)| {
            [
                Direction::Right,
                Direction::Left,
                Direction::Up,
                Direction::Down,
            ]
            .into_iter()
            .map(move |dir| {
                (
                    Swipe::single(fingers, dir),
                    format!("wm.guesture.swipe.{name}_{}", dir.name()),
                )
            })
        })
}

#[derive(Debug, Default)]
struct Arguments {
    bindings: BTreeMap<Swipe, String>,
}

impl Arguments {
    fn read(words: &[String]) -> Self {
        let mut args = words.iter();
        let mut variables = BTreeMap::new();
        let mut bindings = BTreeMap::new();
        while let Some(word) = args.next() {
            let variable = if word == "--variable" {
                args.next().map(String::as_str)
            } else {
                word.strip_prefix("--variable=")
            };
            if let Some(variable) = variable {
                if let Some((name, value)) = variable
                    .split_once('=')
                    .filter(|(name, _)| !name.is_empty())
                {
                    variables.insert(format!("${name}"), value);
                }
                continue;
            }
            let Some((key, command)) = word.split_once('=') else {
                continue;
            };
            let Some(gesture) = Gesture::parse(key).and_then(|key| key.concrete()) else {
                continue;
            };
            if gesture.fingers < 3 || gesture.directions.len() != 1 {
                continue;
            }
            if command.is_empty() {
                bindings.remove(&gesture);
            } else {
                bindings.insert(gesture, command.to_owned());
            }
        }
        let mut variables = variables.into_iter().collect::<Vec<_>>();
        variables.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
        for command in bindings.values_mut() {
            for (name, value) in &variables {
                if command.contains(name) {
                    *command = command.replace(name, value);
                }
            }
        }
        Self { bindings }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Gesture {
    fingers: Option<u32>,
    directions: BTreeSet<Direction>,
}

impl Gesture {
    fn parse(text: &str) -> Option<Self> {
        let mut fields = text.split(':');
        if fields.next()? != "swipe" {
            return None;
        }
        let mut fingers = None;
        let mut directions = BTreeSet::new();
        if let Some(value) = fields.next() {
            let direction = if let Ok(count) = value.parse::<u32>() {
                if count == 0 {
                    return None;
                }
                fingers = Some(count);
                fields.next()
            } else {
                Some(value)
            };
            if let Some(direction) = direction {
                directions = direction
                    .split('+')
                    .map(Direction::parse)
                    .collect::<Option<_>>()?;
            }
        }
        fields.next().is_none().then_some(Self {
            fingers,
            directions,
        })
    }

    fn concrete(&self) -> Option<Swipe> {
        Some(Swipe {
            fingers: self.fingers.filter(|_| !self.directions.is_empty())?,
            directions: self.directions.clone(),
        })
    }

    fn overlaps(&self, swipe: &Swipe) -> bool {
        self.fingers.is_none_or(|count| count == swipe.fingers)
            && self.directions.is_subset(&swipe.directions)
    }
}

#[derive(Debug)]
pub(super) struct Binding {
    gesture: Gesture,
    input: String,
    exact: bool,
    pub home: bool,
    pub packaged: bool,
    pub origin: Origin,
}

impl Binding {
    fn read(text: &str, home: bool, packaged: bool, origin: Origin) -> Option<Self> {
        let words = wm::lines::split_args(text);
        let mut words = words.iter().skip(1);
        let mut exact = false;
        let mut input = "*".to_owned();
        while let Some(word) = words.next() {
            let word = wm::lines::strip_quotes(word);
            match word {
                "--exact" => exact = true,
                "--no-warn" => {}
                word if word.starts_with("--input-device=") => {
                    let device = wm::lines::strip_quotes(word.strip_prefix("--input-device=")?);
                    if device.is_empty() {
                        return None;
                    }
                    input = device.to_owned();
                }
                _ if words.next().is_some() => {
                    return Some(Self {
                        gesture: Gesture::parse(word)?,
                        input,
                        exact,
                        home,
                        packaged,
                        origin,
                    });
                }
                _ => return None,
            }
        }
        None
    }

    pub(super) fn concrete(&self) -> Option<Swipe> {
        self.gesture
            .concrete()
            .filter(|swipe| swipe.directions.len() == 1)
    }

    pub(super) fn pairs(&self, swipe: &Swipe) -> bool {
        if self.exact {
            self.gesture.fingers == Some(swipe.fingers)
                && self.gesture.directions == swipe.directions
        } else {
            self.gesture.overlaps(swipe)
        }
    }

    pub(super) fn supplants(&self, swipe: &Swipe, after_packaged: bool) -> bool {
        self.pairs(swipe) && (self.input != "*" || (self.exact && after_packaged))
    }

    pub(super) fn exact_default(&self, swipe: &Swipe) -> bool {
        self.exact && self.input == "*" && self.pairs(swipe)
    }

    pub(super) fn ineffective(&self, swipe: &Swipe) -> bool {
        self.input == "*" && !self.exact_default(swipe) && self.gesture.overlaps(swipe)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Handler {
    Helper,
    Rwm,
}

pub(super) struct Start {
    pub handler: Handler,
    pub origin: Origin,
    pub home: bool,
    pub kind: ExecKind,
    packaged: bool,
    args: Arguments,
}

impl Start {
    pub(super) fn swipes(&self) -> impl Iterator<Item = &Swipe> {
        self.args.bindings.keys()
    }
}

pub(super) struct ModuleSetting {
    pub enabled: bool,
    pub origin: Origin,
}

fn enabled_line(text: &str) -> Option<(bool, u32)> {
    let mut gestures = false;
    let mut setting = None;
    for (index, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or_default().trim();
        if line.starts_with('[') {
            gestures = line
                .strip_prefix('[')
                .and_then(|line| line.strip_suffix(']'))
                .is_some_and(|name| {
                    matches!(name.trim(), "gestures" | "\"gestures\"" | "'gestures'")
                });
        } else if gestures {
            let enabled = line
                .split_once('=')
                .filter(|(key, _)| matches!(key.trim(), "enabled" | "\"enabled\"" | "'enabled'"))
                .and_then(|(_, value)| value.trim().parse::<bool>().ok());
            if let Some(enabled) = enabled {
                setting = Some((enabled, index as u32 + 1));
            }
        }
    }
    setting
}

fn rwm_module(fs: &RootFs, config_home: Option<&str>) -> Result<Option<ModuleSetting>, CheckError> {
    let mut files = BTreeMap::new();
    for dir in [
        "/usr/share/regolith/rwm/conf.d".to_owned(),
        "/etc/regolith/rwm/conf.d".to_owned(),
    ]
    .into_iter()
    .chain(config_home.map(|home| join(home, CONFIG_DIR)))
    {
        for entry in fs.entries(&dir)?.unwrap_or_default() {
            if entry.name.ends_with(".toml") && !entry.name.starts_with('.') && !entry.is_dir() {
                let path = join(&dir, &entry.name);
                files.insert(entry.name, path);
            }
        }
    }
    let mut setting = None;
    for path in files.into_values() {
        if let Some((enabled, line)) = fs.read_to_string(&path)?.as_deref().and_then(enabled_line) {
            setting = Some(ModuleSetting {
                enabled,
                origin: Origin { path, line },
            });
        }
    }
    Ok(setting)
}

fn look_lines(bytes: &[u8], wm: Wm) -> Vec<(u32, bool)> {
    wm::lines::logical(bytes, wm)
        .into_iter()
        .filter_map(|line| {
            let (keyword, args) = wm::lines::first_word(line.text.trim_start());
            let words = wm::lines::split_args(args);
            let launcher = words.get(1).is_some_and(|key| {
                matches!(
                    key.as_str(),
                    "wm.guesture.swipe.three_up" | "wm.guesture.swipe.three_down"
                )
            });
            (keyword.eq_ignore_ascii_case("set_from_resource") && launcher)
                .then(|| (line.first, words.windows(2).any(|pair| pair == LOOK)))
        })
        .collect()
}

/// The sway partial's launcher swipe lines without the look, when the i3
/// partial gives both launcher swipes the look.
fn unstyled_sway_lines(fs: &RootFs) -> Result<Vec<u32>, CheckError> {
    let Some(i3_partial) = fs.read(I3_PARTIAL)? else {
        return Ok(Vec::new());
    };
    let styled = look_lines(&i3_partial, Wm::I3)
        .iter()
        .filter(|(_, styled)| *styled)
        .count();
    if styled != 2 {
        return Ok(Vec::new());
    }
    let Some(sway_partial) = fs.read(SWAY_PARTIAL)? else {
        return Ok(Vec::new());
    };
    Ok(look_lines(&sway_partial, Wm::Sway)
        .into_iter()
        .filter_map(|(line, styled)| (!styled).then_some(line))
        .collect())
}

fn home_file(config: &Config, file: usize) -> bool {
    let file = &config.files[file];
    file.kind == Role::User
        || (file.kind == Role::Root && config.root.as_ref().is_some_and(|root| root.user))
}

pub(super) struct Gestures {
    pub world: World,
    pub i3: Config,
    pub sway: Config,
    pub i3_package: bool,
    pub sway_package: bool,
    pub starts: Vec<Start>,
    pub replacement: Option<String>,
    pub rwm_marker: bool,
    pub module: Option<ModuleSetting>,
    pub xorg: &'static str,
    pub server_marker: Option<bool>,
    pub sway_look_missing: Vec<u32>,
    pub sway_partial_loaded: bool,
    pub sway_bindings: Vec<Binding>,
    pub resources: [BTreeMap<String, usize>; 2],
}

pub(super) fn session_index(session: Session) -> usize {
    usize::from(session == Session::Sway)
}

impl Gestures {
    pub(super) fn read(cx: &doctor_core::Context) -> Result<Self, CheckError> {
        let world = World::read(cx)?;
        let inputs = &world.inputs;
        let fs = &inputs.fs;
        let configs = wm::World::read(fs, inputs.home.as_deref());
        let i3 = configs.config(fs, Session::I3);
        let sway = configs.config(fs, Session::Sway);
        let i3_package = inputs.is_installed(I3_PACKAGE);
        let sway_package = inputs.is_installed(SWAY_PACKAGE);
        let starts: Vec<_> = i3
            .execs
            .iter()
            .filter_map(|exec| {
                let words = wm::program_words(&exec.command);
                let (program, args) = words.split_first()?;
                let (handler, args) = match wm::base_name(program) {
                    I3_PACKAGE => (Handler::Helper, args),
                    "rwm" if args.first().is_some_and(|word| word == "gestures") => {
                        (Handler::Rwm, &args[1..])
                    }
                    _ => return None,
                };
                Some(Start {
                    handler,
                    origin: exec.origin.clone(),
                    home: home_file(&i3, exec.file),
                    kind: exec.kind,
                    packaged: i3.files[exec.file].entry == I3_PARTIAL,
                    args: Arguments::read(args),
                })
            })
            .collect();
        let replacement = i3
            .files
            .iter()
            .find(|file| {
                i3.model == Some(Model::Replacement)
                    && file.kind == Role::User
                    && file.replaces.iter().any(|path| path == I3_PARTIAL)
                    && !starts.iter().any(|start| start.origin.path == file.path)
            })
            .map(|file| file.path.clone());
        let has_rwm = i3.installed && starts.iter().any(|start| start.handler == Handler::Rwm);
        let rwm_marker = has_rwm && input_methods::marker(fs, RWM, RWM_MARKER)? == Some(true);
        let module = if rwm_marker {
            let config = world
                .models
                .iter()
                .find(|model| model.spec.session == Session::I3)
                .and_then(|model| {
                    capture_folders::config_home(&model.env.session, inputs.home.as_deref())
                })
                .or_else(|| inputs.in_home(".config"));
            rwm_module(fs, config.as_deref())?
        } else {
            None
        };
        let xorg = match inputs.system {
            PackageSystem::Dpkg => "/usr/lib/xorg/Xorg",
            PackageSystem::Rpm => "/usr/libexec/Xorg",
        };
        let server_marker = if i3.installed && i3_package && !starts.is_empty() {
            input_methods::marker(fs, xorg, XORG_MARKER)?
        } else {
            None
        };
        let sway_partial_loaded = sway.files.iter().any(|file| file.entry == SWAY_PARTIAL);
        let i3_packaged_start = i3.installed
            && starts.iter().any(|start| {
                start.packaged
                    && (start.handler == Handler::Helper
                        || module.as_ref().is_some_and(|setting| setting.enabled))
            });
        let sway_look_missing = if sway.installed
            && sway_package
            && sway_partial_loaded
            && i3_package
            && i3_packaged_start
        {
            unstyled_sway_lines(fs)?
        } else {
            Vec::new()
        };
        let sway_bindings = sway
            .statements
            .iter()
            .filter(|stmt| stmt.keyword == "bindgesture")
            .filter_map(|stmt| {
                Binding::read(
                    &stmt.text,
                    home_file(&sway, stmt.file),
                    sway.files[stmt.file].entry == SWAY_PARTIAL,
                    sway.origin(stmt.file, stmt.line),
                )
            })
            .collect();
        let resources = [&i3, &sway].map(|config| {
            config
                .variables
                .iter()
                .enumerate()
                .filter_map(|(index, var)| {
                    let resource = var.resource.as_ref()?;
                    resource
                        .key
                        .starts_with("wm.guesture.swipe.")
                        .then(|| (resource.key.clone(), index))
                })
                .collect()
        });
        Ok(Self {
            world,
            i3,
            sway,
            i3_package,
            sway_package,
            starts,
            replacement,
            rwm_marker,
            module,
            xorg,
            server_marker,
            sway_look_missing,
            sway_partial_loaded,
            sway_bindings,
            resources,
        })
    }

    pub(super) fn config(&self, session: Session) -> Option<&Config> {
        match session {
            Session::I3 => Some(&self.i3),
            Session::Sway => Some(&self.sway),
            Session::Gnome => None,
        }
    }

    pub(super) fn resource(&self, session: Session, key: &str) -> Option<&Variable> {
        let config = self.config(session)?;
        self.resources[session_index(session)]
            .get(key)
            .map(|&index| &config.variables[index])
    }

    pub(super) fn rwm_enabled(&self) -> bool {
        self.rwm_marker && self.module.as_ref().is_some_and(|module| module.enabled)
    }

    pub(super) fn start_enabled(&self, start: &Start) -> bool {
        match start.handler {
            Handler::Helper => self.i3_package,
            Handler::Rwm => self.rwm_enabled(),
        }
    }

    pub(super) fn i3_handler_active(&self) -> bool {
        self.i3.installed && self.starts.iter().any(|start| self.start_enabled(start))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::testutil::TempTree;

    #[test]
    fn helper_expands_longer_names_first_and_removes_cleared_swipes() {
        let arguments = wm::program_words(
            "helper --variable desk=prior --variable=desk=current --variable=desk.next=next \
             'swipe:3:left=workspace $desk.next/$desk/$unbound=z' \
             'swipe:4:left=workspace 6' 'swipe:4:left=' 'swipe:2:down=unused'",
        );
        let args = Arguments::read(&arguments[1..]);
        assert_eq!(args.bindings.len(), 1);
        assert_eq!(
            args.bindings[&Swipe::single(3, Direction::Left)],
            "workspace next/current/$unbound=z"
        );
    }

    #[test]
    fn malformed_gestures_do_not_become_swipe_bindings() {
        let args = Arguments::read(&wm::program_words(
            "--variable=invalid --variable==empty 'pinch:3:up=nop' \
             'swipe:0:left=nop' 'swipe:4:diagonal=nop' 'swipe:4:left:extra=nop' \
             'swipe:3:up+right=nop' 'swipe:4:down=nop' --variable",
        ));
        assert_eq!(
            args.bindings,
            BTreeMap::from([(Swipe::single(4, Direction::Down), "nop".to_owned())])
        );
        for line in [
            "bindgesture --input-device= swipe:4:down nop",
            "bindgesture swipe:4:down",
            "bindgesture --exact",
        ] {
            assert!(
                Binding::read(
                    line,
                    true,
                    false,
                    Origin {
                        path: "/etc/sway/config".into(),
                        line: 1,
                    },
                )
                .is_none(),
                "{line}"
            );
        }
    }

    #[test]
    fn gesture_dropins_resolve_by_name_then_by_directory() {
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        let on = "[gestures]\nenabled = true\n";
        let off = "[gestures]\nenabled = false\n";
        let home = "/srv/window-user/.config";
        assert!(rwm_module(&fs, Some(home)).unwrap().is_none());
        tree.file("/usr/share/regolith/rwm/conf.d/52-swipe.toml", off)
            .file("/usr/share/regolith/rwm/conf.d/63-swipe.toml", on)
            .file("/etc/regolith/rwm/conf.d/52-swipe.toml", on)
            .file("/etc/regolith/rwm/conf.d/63-swipe.toml", "")
            .file("/etc/regolith/rwm/conf.d/84-swipe.conf", off)
            .file("/etc/regolith/rwm/conf.d/.84-swipe.toml", off)
            .link(
                "/srv/window-user/.config/regolith/rwm/conf.d/52-swipe.toml",
                "/dev/null",
            )
            .file(
                "/srv/window-user/.config/regolith/rwm/conf.d/21-swipe.toml",
                on,
            )
            .file(
                "/etc/regolith/rwm/conf.d/95-swipe.toml",
                format!("{on}enabled = false\n"),
            );
        let setting = rwm_module(&fs, Some(home)).unwrap().unwrap();
        assert!(!setting.enabled);
        assert_eq!(setting.origin.line, 3);
        assert!(setting.origin.path.ends_with("/95-swipe.toml"));
        tree.file("/etc/regolith/rwm/conf.d/95-swipe.toml", "")
            .file(
                "/srv/window-user/.config/regolith/rwm/conf.d/21-swipe.toml",
                "",
            );
        assert!(rwm_module(&fs, Some(home)).unwrap().is_none());
    }

    #[test]
    fn invalid_dropin_settings_keep_the_last_valid_value() {
        let text = "[gestures]\nenabled = true\nenabled = maybe\nsensitivity = 3\n";
        assert_eq!(enabled_line(text), Some((true, 2)));
    }

    #[test]
    fn device_and_exact_flags_determine_swipe_precedence() {
        let swipe = Swipe::single(3, Direction::Left);
        for (key, pairs, supplants, ineffective) in [
            ("--exact swipe:3:left", true, true, false),
            ("--exact swipe:left", false, false, true),
            ("--no-warn swipe:3", true, false, true),
            ("swipe", true, false, true),
            ("swipe:3:left+right", false, false, false),
            (
                "--input-device=21:34:Touch_Surface swipe:left",
                true,
                true,
                false,
            ),
            (
                "--input-device=21:34:Touch_Surface --exact swipe:4:left",
                false,
                false,
                false,
            ),
        ] {
            let binding = Binding::read(
                &format!("bindgesture {key} focus left"),
                true,
                false,
                Origin {
                    path: "/etc/sway/config".into(),
                    line: 1,
                },
            )
            .unwrap();
            assert_eq!(
                (
                    binding.pairs(&swipe),
                    binding.supplants(&swipe, true),
                    binding.ineffective(&swipe)
                ),
                (pairs, supplants, ineffective),
                "{key}"
            );
        }
    }

    #[test]
    fn launcher_styles_need_readable_partials_in_both_sessions() {
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        assert!(unstyled_sway_lines(&fs).unwrap().is_empty());
        tree.file(
            I3_PARTIAL,
            "set_from_resource $apps wm.guesture.swipe.three_up exec ilia -p apps -t $ilia.stylesheet\n\
             set_from_resource $windows wm.guesture.swipe.three_down exec ilia -p windows -t $ilia.stylesheet\n",
        );
        assert!(unstyled_sway_lines(&fs).unwrap().is_empty());
    }
}
