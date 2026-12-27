//! What the bar, keyboard and lock checks read from a session's window
//! manager configuration, taken from [`doctor_core::wm::Config`].
//!
//! The files, includes, variables, modes and bar blocks are the
//! configuration model's. On top of it this view keeps:
//!
//! - **Key presses.** Each `bindsym` binding's combo (as written and with
//!   variables replaced) parsed into modifier bits and a keysym:
//!   `Mod1`–`Mod5`, `Shift` and `Control`/`Ctrl` on both window managers,
//!   and `Alt`, `Super` and `Lock` on sway, in any letter case; the last
//!   `+`-separated part names the keysym, matched case-insensitively by
//!   sway (preferring the lower-case keysym) and exactly by i3. A combo
//!   with an unknown modifier or keysym has no keysym and can never be
//!   pressed. Mouse buttons (`buttonN`) are not keys and are skipped, and
//!   so is a binding with a flag the press model does not know (such as
//!   `--input-device`). Each `bindcode` binding is read the same way, with
//!   the keycode in place of the keysym, and kept apart; one with an
//!   unknown modifier or a keycode that is no number is left out.
//! - **Keyboard settings.** sway's `input IDENTIFIER xkb_* VALUE` lines,
//!   also when written as a block (`input type:keyboard { xkb_layout fr }`),
//!   whose inner lines take the block's opening words in front.
//! - **Bar settings.** The top-level setting lines of each `bar { … }`
//!   block (nested blocks such as `colors` left out).
//! - **Exec lines** with `--no-startup-id` dropped.
//! - **Who made a binding** ([`WmConfig::provenance`]): the binding's file
//!   lies in the home, or a variable its combo names (directly or through
//!   the value of a `set` line) is defined in the home, or is a
//!   `set_from_resource` variable whose value the user's own resource
//!   files supply in the session.

use std::collections::{BTreeSet, HashMap};

use doctor_core::Session;
use doctor_core::session::settings::Layer;
use doctor_core::wm::bind::BindKind;
use doctor_core::wm::lines::{split_args, strip_quotes};
use doctor_core::wm::{Config, Role, Statement};
use doctor_core::xkb::keysym;
use doctor_core::xres::session::{HomeFiles, Resolved as Resources};

pub(crate) use doctor_core::program::split_words;

/// The modifier bits of a binding, in X's order.
pub mod modifier {
    /// Shift.
    pub const SHIFT: u8 = 1;
    /// Lock.
    pub const LOCK: u8 = 1 << 1;
    /// Control.
    pub const CONTROL: u8 = 1 << 2;
    /// Mod1 (Alt).
    pub const MOD1: u8 = 1 << 3;
    /// Mod2.
    pub const MOD2: u8 = 1 << 4;
    /// Mod3.
    pub const MOD3: u8 = 1 << 5;
    /// Mod4 (Super).
    pub const MOD4: u8 = 1 << 6;
    /// Mod5.
    pub const MOD5: u8 = 1 << 7;
}

/// The folder name of a session's partials (`i3` or `sway`).
pub fn wm_name(session: Session) -> &'static str {
    doctor_core::wm::Wm::of(session).name()
}

/// Where a line comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// The file, as a path inside the root.
    pub path: String,
    /// The first line of the (possibly joined) line, counted from 1.
    pub line: u32,
    /// Whether the file lives in the home.
    pub user: bool,
}

/// A `bindsym` binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    /// Position in the loaded configuration, across binding types.
    pub(crate) order: usize,
    /// Where it is defined.
    pub place: Place,
    /// Its mode; `None` for the default mode.
    pub mode: Option<String>,
    /// The combo as written, variables not replaced.
    pub written: String,
    /// The combo with variables replaced.
    pub combo: String,
    /// The keysym; `None` when the combo has an unknown modifier or keysym,
    /// and for a `bindcode` binding.
    pub keysym: Option<u32>,
    /// The keycode of a `bindcode` binding.
    pub keycode: Option<u32>,
    /// The modifiers ([`modifier`] bits).
    pub mods: u8,
    /// `--release`.
    pub release: bool,
    /// `--locked`.
    pub locked: bool,
    /// `--to-code`.
    pub to_code: bool,
    /// Every flag, as written, in order.
    pub flags: Vec<String>,
    /// Definition indices supplying the combo, with whether they supply its key.
    pub(crate) definitions: Vec<(usize, bool)>,
    /// The command, variables replaced.
    pub command: String,
}

/// The flags sway compares when it decides that two bindings are the same
/// one (besides the device, the kind, the modifiers and the keys).
pub const SWAY_CONFLICT_FLAGS: [&str; 6] = [
    "--release",
    "--locked",
    "--border",
    "--whole-window",
    "--exclude-titlebar",
    "--inhibited",
];

impl Binding {
    /// The binding's flags among [`SWAY_CONFLICT_FLAGS`], sorted.
    pub fn conflict_flags(&self) -> BTreeSet<&str> {
        self.flags
            .iter()
            .map(String::as_str)
            .filter(|f| SWAY_CONFLICT_FLAGS.contains(f))
            .collect()
    }
}

/// One variable definition as the view keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Definition {
    /// The name without `$`.
    name: String,
    /// The value the window manager stores.
    value: String,
    /// Where it is defined.
    place: Place,
    /// The resource key of a `set_from_resource` line, and whether the
    /// session falls back to the line's default.
    resource: Option<(String, bool)>,
}

/// A resource of the user's own files that a binding's key comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserResource {
    /// The resource key.
    pub key: String,
    /// Its value, as the window manager reads it.
    pub value: String,
    /// The line in effect: file and line inside the root.
    pub path: String,
    /// The line.
    pub line: u32,
}

/// Who made a binding.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Provenance {
    /// Whether the user did: the binding's file lies in the home, or one of
    /// its keys or modifiers comes from a user `set` line or a user
    /// resource.
    pub user: bool,
    /// The user resources the binding's key (the last part of the combo)
    /// comes from, in the order the combo names them.
    pub key_resources: Vec<UserResource>,
}

/// An `input IDENTIFIER xkb_*` setting (sway).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputSetting {
    /// Where it is set.
    pub place: Place,
    /// The input identifier: `type:keyboard`, `*` or a device identifier.
    pub identifier: String,
    /// The setting: `xkb_layout`, `xkb_variant`, `xkb_options` or
    /// `xkb_model` or `xkb_file`.
    pub key: String,
    /// Its value, quotes removed.
    pub value: String,
}

/// A sway mapping directive with all its arguments and its source location.
#[derive(Debug, Clone)]
pub(crate) struct InputMapping {
    pub(crate) place: Place,
    pub(crate) identifier: String,
    pub(crate) directive: String,
    pub(crate) args: Vec<String>,
    pub(crate) text: String,
}

impl InputMapping {
    fn read(text: &str, place: Place) -> Option<Self> {
        if !first_word(text).0.eq_ignore_ascii_case("input") {
            return None;
        }
        let words = split_args(text);
        let [_, identifier, directive, args @ ..] = words.as_slice() else {
            return None;
        };
        let directive = directive.to_ascii_lowercase();
        if !matches!(directive.as_str(), "map_to_output" | "map_to_region") {
            return None;
        }
        Some(Self {
            place,
            identifier: strip_quotes(identifier).to_owned(),
            directive,
            args: args
                .iter()
                .map(|arg| strip_quotes(arg).to_owned())
                .collect(),
            text: text.to_owned(),
        })
    }
}

/// An `exec` or `exec_always` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exec {
    /// Where it is.
    pub place: Place,
    /// The command after `exec`, `exec_always` and `--no-startup-id`,
    /// variables replaced.
    pub command: String,
}

/// One setting line of a `bar { … }` block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarSetting {
    /// Its line.
    pub line: u32,
    /// The first word.
    pub keyword: String,
    /// The rest of the line, variables replaced.
    pub value: String,
    /// The assigning line when a status command starts with a resource value.
    pub resource: Option<doctor_core::wm::Origin>,
}

/// A `bar { … }` block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bar {
    /// Where it opens.
    pub place: Place,
    /// Its top-level setting lines, in order (nested blocks such as
    /// `colors` are left out).
    pub settings: Vec<BarSetting>,
}

impl Bar {
    /// The value of a setting, the last line naming it.
    pub fn get(&self, keyword: &str) -> Option<&BarSetting> {
        self.settings.iter().rev().find(|s| s.keyword == keyword)
    }
}

/// A session's configuration as the bar and keyboard checks read it.
#[derive(Debug, Clone, Default)]
pub struct WmConfig {
    /// The `bindsym` bindings, in reading order.
    pub bindings: Vec<Binding>,
    /// The `bindcode` bindings with known modifiers and a keycode, in
    /// reading order.
    pub codes: Vec<Binding>,
    /// The `input … xkb_*` settings, in reading order.
    pub inputs: Vec<InputSetting>,
    /// Cursor settings for sway seats, in configuration order.
    pub(crate) seat_cursors: Vec<SeatCursor>,
    /// Other `input` directives in the sway configuration.
    pub(crate) pointer_inputs: Vec<InputSetting>,
    /// Sway mapping directives in effective configuration read order.
    pub(crate) input_mappings: Vec<InputMapping>,
    /// The `exec` and `exec_always` lines, in reading order.
    pub execs: Vec<Exec>,
    /// Commands of key and mouse bindings, before filtering for key inspection.
    pub(crate) binding_commands: Vec<Exec>,
    /// Commands of the sway switch bindings retained by the core model.
    pub(crate) switch_commands: Vec<Exec>,
    /// The `bar` blocks, in reading order.
    pub bars: Vec<Bar>,
    /// Whether the root configuration was read: without it the session
    /// has no configuration to tell what runs.
    pub read: bool,
    /// The variables as defined, in reading order.
    variables: Vec<Definition>,
}

impl WmConfig {
    /// The view of a session's configuration.
    pub fn new(config: &Config) -> WmConfig {
        let session = config.session;
        let root_user = config.root.as_ref().is_some_and(|r| r.user);
        let user: Vec<bool> = config
            .files
            .iter()
            .map(|f| f.kind == Role::User || (f.kind == Role::Root && root_user))
            .collect();
        let place = |file: usize, line: usize| {
            let origin = config.origin(file, line);
            Place {
                path: origin.path,
                line: origin.line,
                user: user[file],
            }
        };
        let statements: HashMap<(usize, usize), &Statement> = config
            .statements
            .iter()
            .map(|s| ((s.file, s.line), s))
            .collect();
        let mut view = WmConfig {
            read: !config.files.is_empty(),
            ..WmConfig::default()
        };
        // Key bindings and key code bindings with the statement they are on.
        let keys = config
            .bindings
            .iter()
            .filter_map(|b| Some((b, *statements.get(&(b.file, b.line))?)));
        for (order, (b, statement)) in keys.enumerate() {
            let commands = match b.kind {
                BindKind::Bindsym | BindKind::Bindcode => &mut view.binding_commands,
                BindKind::Bindswitch => &mut view.switch_commands,
            };
            commands.push(Exec {
                place: place(b.file, b.line),
                command: b.command.clone(),
            });
            let mode = (b.mode != "default").then(|| b.mode.clone());
            let written = written_combo(config.raw(b.file, b.line));
            let found = binding(session, statement, written, place(b.file, b.line), mode)
                .map(|binding| Binding { order, ..binding });
            match b.kind {
                BindKind::Bindsym => view.bindings.extend(found),
                BindKind::Bindcode => view.codes.extend(found.and_then(|f| code(session, f))),
                BindKind::Bindswitch => {}
            }
        }
        if session == Session::Sway {
            let mut opener: Option<String> = None;
            for s in &config.statements {
                let line = if !s.in_block {
                    opener = s.opens.then(|| {
                        s.text
                            .trim_end()
                            .trim_end_matches('{')
                            .trim_end()
                            .to_owned()
                    });
                    (!s.opens).then(|| s.text.clone())
                } else {
                    match &opener {
                        Some(open) if !s.opens => Some(format!("{open} {}", s.text)),
                        _ => None,
                    }
                };
                let Some(line) = line else { continue };
                let origin = place(s.file, s.line);
                if let Some((theme, size)) = seat_cursor(&line) {
                    view.seat_cursors.push(SeatCursor {
                        place: origin.clone(),
                        written: config.raw(s.file, s.line).trim().to_owned(),
                        theme,
                        size,
                    });
                }
                view.input_mappings
                    .extend(InputMapping::read(&line, origin.clone()));
                if let Some(input) = input(&line, origin) {
                    if matches!(
                        input.key.as_str(),
                        "xkb_layout" | "xkb_variant" | "xkb_options" | "xkb_model" | "xkb_file"
                    ) {
                        view.inputs.push(input);
                    } else {
                        view.pointer_inputs.push(input);
                    }
                }
            }
        }
        for e in &config.execs {
            let command = e.command.trim_start();
            let command = match first_word(command) {
                ("--no-startup-id", rest) => rest,
                _ => command,
            };
            view.execs.push(Exec {
                place: place(e.file, e.line),
                command: command.to_owned(),
            });
        }
        // Each bar with its file and the index of its opening line there.
        let bars = config.bars.iter().filter_map(|bar| {
            let file = &config.files[bar.file];
            let open = file.lines.iter().position(|l| l.first == bar.origin.line)?;
            Some((bar, file, open))
        });
        for (bar, file, open) in bars {
            let mut settings = Vec::new();
            let mut depth = usize::from(file.lines[open].text.trim_end().ends_with('{'));
            for (index, line) in file.lines.iter().enumerate().skip(open + 1) {
                let raw = line.text.trim();
                if line.comment || raw.is_empty() {
                    continue;
                }
                if raw == "}" {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        break;
                    }
                    continue;
                }
                if raw == "{" || raw.ends_with('{') {
                    depth += 1;
                    continue;
                }
                if depth == 1 {
                    let statement = statements.get(&(bar.file, index));
                    let text = statement.map_or(raw, |s| s.text.as_str());
                    let (keyword, value) = first_word(text);
                    let resource = (keyword == "status_command")
                        .then(|| {
                            let start = text.len() - value.len();
                            statement?
                                .substitutions
                                .iter()
                                .find(|substitution| substitution.span.contains(&start))
                                .and_then(|substitution| {
                                    config.variables[substitution.definition].resource.as_ref()
                                })
                                .filter(|resource| resource.key == "wm.bar.status_command")
                                .and_then(|resource| resource.source.clone())
                        })
                        .flatten();
                    settings.push(BarSetting {
                        line: line.first,
                        keyword: keyword.to_owned(),
                        value: value.to_owned(),
                        resource,
                    });
                }
            }
            view.bars.push(Bar {
                place: place(bar.file, open),
                settings,
            });
        }
        view.variables = config
            .variables
            .iter()
            .map(|v| {
                let place = Place {
                    path: v.origin.path.clone(),
                    line: v.origin.line,
                    user: user[v.file],
                };
                Definition {
                    name: v.name.clone(),
                    value: v.value.clone(),
                    place,
                    resource: v.resource.as_ref().map(|r| (r.key.clone(), r.uses_default)),
                }
            })
            .collect();
        view
    }

    /// A variable's value, by its name without `$`, in any letter case:
    /// the last definition read.
    pub fn variable(&self, name: &str) -> Option<&str> {
        self.variables
            .iter()
            .rev()
            .find(|d| d.name.eq_ignore_ascii_case(name))
            .map(|d| d.value.as_str())
    }

    /// Where the definition [`WmConfig::variable`] reads is.
    pub fn definition(&self, name: &str) -> Option<&Place> {
        self.variables
            .iter()
            .rev()
            .find(|d| d.name.eq_ignore_ascii_case(name))
            .map(|d| &d.place)
    }

    /// Who made a binding: see [`Provenance`]. `resources` is the session's
    /// resolved resources and `home` the home's resource files.
    pub fn provenance(
        &self,
        binding: &Binding,
        resources: &Resources,
        home: Option<&HomeFiles>,
    ) -> Provenance {
        let mut out = Provenance {
            user: binding.place.user,
            ..Provenance::default()
        };
        for &(index, in_key) in &binding.definitions {
            let d = &self.variables[index];
            if d.place.user {
                out.user = true;
            }
            if let Some(resource) = self.user_resource(d, resources, home) {
                out.user = true;
                if in_key && !out.key_resources.contains(&resource) {
                    out.key_resources.push(resource);
                }
            }
        }
        out
    }

    /// The user resource a `set_from_resource` definition takes its value
    /// from: the session reads the key, does not fall back to the line's
    /// default, and the line in effect lies in the user's settings layer
    /// (or, outside every settings layer, in the home).
    fn user_resource(
        &self,
        definition: &Definition,
        resources: &Resources,
        home: Option<&HomeFiles>,
    ) -> Option<UserResource> {
        let (key, uses_default) = definition.resource.as_ref()?;
        if *uses_default {
            return None;
        }
        let entry = resources.lookup(key.as_bytes())?;
        let user = match resources.layers.layer_of(&entry.definition.path) {
            Some(layer) => layer == Layer::User,
            None => home.is_some_and(|home| home.contains(&entry.definition.path)),
        };
        user.then(|| UserResource {
            key: key.clone(),
            value: definition.value.clone(),
            path: entry.definition.path.clone(),
            line: entry.definition.line,
        })
    }
}

/// The first word of a line and the rest after the blanks that follow it.
fn first_word(line: &str) -> (&str, &str) {
    let line = line.trim_start_matches([' ', '\t']);
    match line.find([' ', '\t']) {
        Some(end) => (&line[..end], line[end..].trim_start_matches([' ', '\t'])),
        None => (line, ""),
    }
}

/// The words of a binding line after its keyword: the flags, then the
/// combo and the command. `None` for a flag the press model does not know.
fn split_binding(line: &str) -> Option<(Vec<&str>, &str, &str)> {
    let (_, mut rest) = first_word(line);
    let mut flags = Vec::new();
    loop {
        let (word, after) = first_word(rest);
        match word {
            "--release" | "--locked" | "--to-code" | "--whole-window" | "--border"
            | "--exclude-titlebar" | "--no-warn" | "--no-repeat" | "--inhibited" => {
                flags.push(word)
            }
            w if w.starts_with("--") => return None,
            _ => break,
        }
        rest = after;
    }
    let (combo, command) = first_word(rest);
    (!combo.is_empty()).then_some((flags, combo, command))
}

/// The combo of a binding line as written.
fn written_combo(raw: &str) -> String {
    split_binding(raw.trim()).map_or_else(String::new, |(_, combo, _)| combo.to_owned())
}

/// A binding from its line with variables replaced.
fn binding(
    session: Session,
    statement: &Statement,
    written: String,
    place: Place,
    mode: Option<String>,
) -> Option<Binding> {
    let (flags, combo, command) = split_binding(statement.text.trim())?;
    let combo = combo.trim_matches('"');
    let (keysym, mods) = match parse_combo(session, combo) {
        Combo::Key { keysym, mods } => (keysym, mods),
        Combo::Mouse => return None,
    };
    let start = combo.as_ptr() as usize - statement.text.as_ptr() as usize;
    let end = start + combo.len();
    let key = combo.rfind('+').map_or(start, |at| start + at + 1);
    let definitions = statement
        .substitutions
        .iter()
        .filter(|sub| sub.span.start < end && start < sub.span.end)
        .map(|sub| (sub.definition, sub.span.end > key))
        .collect();
    Some(Binding {
        order: 0,
        place,
        mode,
        written,
        combo: combo.to_owned(),
        keysym,
        keycode: None,
        mods,
        release: flags.contains(&"--release"),
        locked: flags.contains(&"--locked"),
        to_code: flags.contains(&"--to-code"),
        flags: flags.iter().map(|f| (*f).to_owned()).collect(),
        definitions,
        command: command.to_owned(),
    })
}

/// Whether the key of a binding line (variables replaced) is one `session`
/// can press, as KBD-002 reads it ([`Binding::keysym`]): known modifiers
/// and a keysym the session knows, a mouse button, or a keycode. Under i3
/// a flag only sway takes (`--no-warn`, `--to-code`…) is no flag: i3
/// reads it as the key, which names no keysym. A line the press model
/// does not read (an unknown flag, a switch) counts as pressable.
pub(crate) fn key_resolves(session: Session, kind: BindKind, line: &str) -> bool {
    if session != Session::Sway
        && doctor_core::wm::bind::sway_only(line)
            .iter()
            .any(|word| word.starts_with("--"))
    {
        return false;
    }
    let Some((_, combo, _)) = split_binding(line.trim()) else {
        return true;
    };
    let combo = combo.trim_matches('"');
    match kind {
        BindKind::Bindsym => match parse_combo(session, combo) {
            Combo::Key { keysym, .. } => keysym.is_some(),
            Combo::Mouse => true,
        },
        BindKind::Bindcode => {
            let (mods, key) = combo.rsplit_once('+').unwrap_or(("", combo));
            key.parse::<u32>().is_ok()
                && mods
                    .split('+')
                    .all(|name| name.is_empty() || modifier_bit(session, name).is_some())
        }
        BindKind::Bindswitch => true,
    }
}

/// A `bindcode` binding read as [`binding`] reads a `bindsym` one: its
/// last part is the keycode, in decimal as i3 reads it. `None` when a
/// modifier is unknown or the keycode is no number.
fn code(session: Session, mut binding: Binding) -> Option<Binding> {
    let (mods, key) = binding
        .combo
        .rsplit_once('+')
        .unwrap_or(("", &binding.combo));
    if mods
        .split('+')
        .any(|name| !name.is_empty() && modifier_bit(session, name).is_none())
    {
        return None;
    }
    binding.keycode = Some(key.parse().ok()?);
    binding.keysym = None;
    Some(binding)
}

/// A cursor setting for a sway seat.
#[derive(Debug, Clone)]
pub(crate) struct SeatCursor {
    pub(crate) place: Place,
    pub(crate) written: String,
    pub(crate) theme: String,
    pub(crate) size: Option<i32>,
}

fn seat_cursor(line: &str) -> Option<(String, Option<i32>)> {
    let (keyword, rest) = first_word(line);
    if !keyword.eq_ignore_ascii_case("seat") {
        return None;
    }
    let mut words = split_words(rest).into_iter();
    words.next()?;
    if !words.next()?.eq_ignore_ascii_case("xcursor_theme") {
        return None;
    }
    let theme = words.next()?;
    let size = match words.next() {
        Some(word) => Some(word.parse().ok()?),
        None => None,
    };
    words.next().is_none().then_some((theme, size))
}

#[cfg(test)]
#[test]
fn sway_seat_lines_keep_their_sources_and_unquote_themes() {
    let tree = crate::session::fixture::regolith("");
    let path = "/home/user/.config/regolith3/sway/config";
    tree.file(
        path,
        "seat * xcursor_theme \"Theme A\" 32\nseat seat0 {\n  xcursor_theme 'Theme B'\n}\n",
    );
    let fs = doctor_core::RootFs::new(tree.root()).unwrap();
    let config = doctor_core::wm::World::read(&fs, Some("/home/user")).config(&fs, Session::Sway);
    let view = WmConfig::new(&config);
    let [first, second] = view.seat_cursors.as_slice() else {
        panic!("expected two seat cursor lines");
    };
    assert_eq!(
        (&*first.theme, first.size, first.place.line),
        ("Theme A", Some(32), 1)
    );
    assert_eq!(
        (&*second.theme, second.size, second.place.line),
        ("Theme B", None, 3)
    );
    assert!(first.place.user && second.place.user);
}

#[cfg(test)]
#[test]
fn only_complete_seat_cursor_directives_set_the_cursor() {
    for line in [
        "output DP-1 scale 2",
        "seat",
        "seat * hide_cursor 5000",
        "seat * xcursor_theme",
        "seat * xcursor_theme Adwaita invalid",
        "seat * xcursor_theme Adwaita 24 extra",
    ] {
        assert_eq!(seat_cursor(line), None, "{line}");
    }
    assert_eq!(
        seat_cursor("SEAT * XCURSOR_THEME Adwaita 24"),
        Some(("Adwaita".into(), Some(24)))
    );
}

/// An `input IDENTIFIER PROPERTY VALUE` line.
fn input(line: &str, place: Place) -> Option<InputSetting> {
    let (keyword, rest) = first_word(line);
    if !keyword.eq_ignore_ascii_case("input") {
        return None;
    }
    let words = split_words(rest);
    let [identifier, key, value, ..] = words.as_slice() else {
        return None;
    };
    Some(InputSetting {
        place,
        identifier: identifier.clone(),
        key: key.clone(),
        value: value.clone(),
    })
}

/// What a combo names.
enum Combo {
    /// A key: its keysym (`None` when unknown) and modifiers.
    Key { keysym: Option<u32>, mods: u8 },
    /// A mouse button.
    Mouse,
}

/// The modifier bit of a name in a session; `None` for no modifier.
fn modifier_bit(session: Session, name: &str) -> Option<u8> {
    use modifier::*;
    let lower = name.to_ascii_lowercase();
    let bit = match lower.as_str() {
        "shift" => SHIFT,
        "control" | "ctrl" => CONTROL,
        "mod1" => MOD1,
        "mod2" => MOD2,
        "mod3" => MOD3,
        "mod4" => MOD4,
        "mod5" => MOD5,
        "alt" if session == Session::Sway => MOD1,
        "super" if session == Session::Sway => MOD4,
        "lock" if session == Session::Sway => LOCK,
        _ => return None,
    };
    Some(bit)
}

fn parse_combo(session: Session, combo: &str) -> Combo {
    let parts: Vec<&str> = combo.split('+').collect();
    let (key, mods) = parts.split_last().expect("split gives one part");
    let lower = key.to_ascii_lowercase();
    if lower
        .strip_prefix("button")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    {
        return Combo::Mouse;
    }
    let mut bits = 0;
    // Both window managers pass over an empty part: `Mod4++w` is Mod4+w.
    for name in mods.iter().filter(|name| !name.is_empty()) {
        match modifier_bit(session, name) {
            Some(bit) => bits |= bit,
            None => {
                return Combo::Key {
                    keysym: None,
                    mods: bits,
                };
            }
        }
    }
    let keysym = match session {
        Session::Sway => keysym::from_name_case_insensitive(key),
        _ => keysym::from_name(key),
    };
    Combo::Key { keysym, mods: bits }
}

/// The workspace number a combo's `$wsN_key` variable reference names, as
/// the two digits of its `wm.workspace.NN.key` resource.
pub fn workspace_key(written: &str) -> Option<String> {
    let lower = written.to_ascii_lowercase();
    let mut rest = lower.as_str();
    while let Some(at) = rest.find("$ws") {
        let after = &rest[at + 3..];
        let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
        if !digits.is_empty() && after[digits.len()..].starts_with("_key") {
            let number: u32 = digits.parse().ok()?;
            return Some(format!("{number:02}"));
        }
        rest = after;
    }
    None
}

#[cfg(test)]
mod tests {
    use doctor_core::RootFs;
    use doctor_core::testutil::TempTree;
    use doctor_core::wm::World;

    use super::*;

    #[test]
    fn keys_resolve_as_the_press_model_reads_them() {
        use BindKind::{Bindcode, Bindswitch, Bindsym};
        for (session, kind, line, resolves) in [
            (Session::I3, Bindsym, "bindsym Mod4+Return exec x", true),
            (Session::Sway, Bindsym, "bindsym Super+return exec x", true),
            (Session::I3, Bindsym, "bindsym Mod4+11:<span exec x", false),
            (
                Session::I3,
                Bindsym,
                "bindsym resize grow height 6 px",
                false,
            ),
            (Session::I3, Bindsym, "bindsym Super+x exec x", false),
            (Session::I3, Bindsym, "bindsym --release button3 kill", true),
            (
                Session::I3,
                Bindsym,
                "bindsym --no-warn Mod4+x exec x",
                false,
            ),
            (
                Session::Sway,
                Bindsym,
                "bindsym --no-warn Mod4+x exec x",
                true,
            ),
            // A flag the press model does not read: not judged here.
            (
                Session::Sway,
                Bindsym,
                "bindsym --input-device=1:1:kb Mod4+x exec x",
                true,
            ),
            (Session::I3, Bindcode, "bindcode Mod4+36 exec x", true),
            (Session::I3, Bindcode, "bindcode Mod4+x exec x", false),
            (Session::I3, Bindcode, "bindcode Hyper+36 exec x", false),
            (Session::Sway, Bindswitch, "bindswitch lid:on exec x", true),
        ] {
            assert_eq!(
                key_resolves(session, kind, line),
                resolves,
                "{session:?} {line}"
            );
        }
    }

    #[test]
    fn combos_follow_each_window_manager() {
        assert!(matches!(
            parse_combo(Session::Sway, "Super+Shift+A"),
            Combo::Key { keysym: Some(0x61), mods } if mods == modifier::MOD4 | modifier::SHIFT
        ));
        assert!(matches!(
            parse_combo(Session::I3, "Mod4+A"),
            Combo::Key {
                keysym: Some(0x41),
                ..
            }
        ));
        assert!(matches!(
            parse_combo(Session::I3, "Alt+a"),
            Combo::Key { keysym: None, .. }
        ));
        assert!(matches!(
            parse_combo(Session::I3, "ctrl+mod1+Return"),
            Combo::Key { keysym: Some(0xff0d), mods } if mods == modifier::CONTROL | modifier::MOD1
        ));
        assert!(matches!(
            parse_combo(Session::I3, "Mod2+Mod3+Mod5+a"),
            Combo::Key { keysym: Some(0x61), mods } if mods == modifier::MOD2 | modifier::MOD3 | modifier::MOD5
        ));
        // Lock is a modifier name in sway only.
        assert!(matches!(
            parse_combo(Session::Sway, "Lock+a"),
            Combo::Key { keysym: Some(0x61), mods } if mods == modifier::LOCK
        ));
        assert!(matches!(
            parse_combo(Session::I3, "Lock+a"),
            Combo::Key {
                keysym: None,
                mods: 0
            }
        ));
        assert!(matches!(parse_combo(Session::I3, "button4"), Combo::Mouse));
        assert_eq!(workspace_key("$mod+$ws10_key"), Some("10".into()));
        assert_eq!(workspace_key("$mod+Shift+$WS3_KEY"), Some("03".into()));
        assert_eq!(workspace_key("$mod+$ws1"), None);
    }

    #[test]
    fn key_provenance_distinguishes_home_resources_from_administrator_layers() {
        let tree = TempTree::new();
        let home = HomeFiles::new("/home/user");
        let standalone = "/home/user/.Xresources";
        let administrator = "/home/user/site/regolith3/Xresources";
        tree.file(
            "/etc/regolith/i3/config",
            "set_from_resource $home_key wm.key.home h\nset_from_resource $site_key wm.key.site s\n\
             bindsym Mod4+$home_key exec home\nbindsym Mod4+$site_key exec site\n",
        )
        .file(
            "/home/user/.xsessionrc",
            "export XDG_CONFIG_DIRS=/home/user/site\n",
        )
        .dir("/etc/X11/Xsession.d")
        .file(standalone, "! my keys\nwm.key.home: j\n")
        .file(administrator, "wm.key.site: k\n");
        let fs = RootFs::new(tree.root()).unwrap();
        let world = World::read(&fs, Some("/home/user"));
        let view = WmConfig::new(&world.config(&fs, Session::I3));
        let resources = doctor_core::xres::session::resolve(&fs, Some(&home), Session::I3);
        assert_eq!(resources.layers.layer_of(standalone), None);
        assert_eq!(
            resources.layers.layer_of(administrator),
            Some(Layer::Administrator("/home/user/site/regolith3".into()))
        );
        assert_eq!(view.bindings.len(), 2);
        assert_eq!(view.bindings[0].combo, "Mod4+j");
        assert_eq!(
            view.provenance(&view.bindings[0], &resources, Some(&home)),
            Provenance {
                user: true,
                key_resources: vec![UserResource {
                    key: "wm.key.home".into(),
                    value: "j".into(),
                    path: standalone.into(),
                    line: 2,
                }],
            }
        );
        assert_eq!(view.bindings[1].combo, "Mod4+k");
        assert_eq!(
            view.provenance(&view.bindings[1], &resources, Some(&home)),
            Provenance::default()
        );
    }

    #[test]
    fn the_view_groups_explicit_keymaps_with_keyboard_settings() {
        let tree = TempTree::new();
        tree.file(
            "/etc/regolith/sway/config",
            "input type:keyboard {\n  xkb_file /keymap\n}\ninput * accel_profile flat\n",
        );
        let fs = RootFs::new(tree.root()).unwrap();
        let view = WmConfig::new(&World::read(&fs, None).config(&fs, Session::Sway));
        assert_eq!(view.inputs[0].key, "xkb_file");
        assert_eq!(view.inputs[0].place.line, 2);
        assert_eq!(view.pointer_inputs[0].key, "accel_profile");
    }

    #[test]
    fn the_view_reads_bindings_modes_bars_and_inputs() {
        let tree = TempTree::new();
        tree.file(
            "/etc/regolith/sway/config",
            "set $mod Mod4\nset $alt Mod1\nset $back $alt+BackSpace\n\
             bindsym $mod+$back \\\n  exec x\nmode \"resize\" {\n  bindsym --release h resize\n}\n\
             bar {\n  font pango:Sans\n  bindsym button4 nop\n  colors {\n    background #000\n  }\n}\n\
             input type:keyboard {\n  xkb_layout de\n}\ninput * xkb_variant ''\nexec_always --no-startup-id setxkbmap us\n\
             bindcode 38 exec code\nbindsym button3 kill\nexec picom\nexec dunst --verbose\ninput * xkb_layout\n\
             bar {\n  # a comment\n\n  position top\n}\n",
        );
        let fs = RootFs::new(tree.root()).unwrap();
        let world = World::read(&fs, Some("/home/u"));
        let c = WmConfig::new(&world.config(&fs, Session::Sway));
        assert_eq!(c.bindings.len(), 2);
        assert_eq!(c.bindings[0].combo, "Mod4+Mod1+BackSpace");
        assert_eq!(c.bindings[0].written, "$mod+$back");
        assert_eq!(c.bindings[0].command, "exec x");
        assert_eq!(c.bindings[0].place.line, 4);
        assert_eq!(c.bindings[1].mode.as_deref(), Some("resize"));
        assert!(c.bindings[1].release);
        assert_eq!(c.bars.len(), 2);
        assert_eq!(c.bars[0].settings.len(), 2);
        assert_eq!(c.bars[0].get("font").unwrap().value, "pango:Sans");
        assert_eq!(c.inputs.len(), 2);
        assert_eq!(c.inputs[0].identifier, "type:keyboard");
        assert_eq!(c.inputs[0].value, "de");
        assert_eq!(c.inputs[1].value, "");
        assert_eq!(c.execs[0].command, "setxkbmap us");
        // A key code binding and a mouse binding are no key bindings; an
        // exec without --no-startup-id keeps its whole command; an input
        // line without a value sets nothing; a bar's comments and blank
        // lines are no settings.
        assert_eq!(c.bindings.len(), 2);
        assert_eq!(
            c.execs
                .iter()
                .map(|e| e.command.as_str())
                .collect::<Vec<_>>(),
            ["setxkbmap us", "picom", "dunst --verbose"]
        );
        assert_eq!(c.inputs.len(), 2);
        assert_eq!(c.bars[1].settings.len(), 1);
        assert_eq!(c.bars[1].get("position").unwrap().value, "top");
        assert_eq!(c.variable("BACK"), Some("Mod1+BackSpace"));
        assert_eq!(c.definition("mod").map(|p| p.line), Some(1));
    }
}
