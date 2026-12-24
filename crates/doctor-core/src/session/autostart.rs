//! What gnome-session starts on login, using the installed generation.
//!
//! Directories, in order: `~/.config/autostart`, `gnome/autostart`
//! beneath each `XDG_DATA_DIRS` entry, `autostart` beneath each
//! `XDG_CONFIG_DIRS` entry, with the session's own lists. Only
//! `*.desktop` files count. Per desktop-file id the first file that GLib
//! loads wins, subject to the current generation's phase restriction.
//! A winner then goes through the session's visibility and disable rules.

use std::collections::BTreeMap;

use super::desktop::{DesktopEntry, Refusal};
use super::programs;
use super::{DEFAULT_CONFIG_DIRS, DEFAULT_DATA_DIRS, Inputs, SessionModel};
use crate::gsettings::{Origin, Settings};
use crate::gvariant::Value;
use crate::rootfs::{FileKind, FsError, RootFs};

const BINARY: &str = "/usr/libexec/gnome-session-binary";
const MARKER: &[u8] = b"AutostartCondition";

/// The autostart behaviour of the installed gnome-session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Generation {
    /// Evaluates conditions and loads entries from all phases.
    Classic,
    /// Loads the application phase and uses the systemd skip key.
    Current,
}

impl Generation {
    /// The installed generation, read once for these inputs and shared by
    /// every session model built from them.
    pub fn of(inputs: &Inputs) -> Self {
        *inputs.autostart_generation.get_or_init(|| {
            if inputs
                .fs
                .read(BINARY)
                .ok()
                .flatten()
                .is_some_and(|bytes| bytes.windows(MARKER.len()).any(|window| window == MARKER))
            {
                Self::Classic
            } else {
                Self::Current
            }
        })
    }

    /// Whether the entry is in a phase that loads.
    pub fn accepts_phase(self, entry: &DesktopEntry) -> bool {
        self == Self::Classic
            || entry
                .keys
                .string("X-GNOME-Autostart-Phase")
                .as_deref()
                .is_none_or(|phase| phase == "Application")
    }
}

/// The input that decided an `AutostartCondition`.
#[derive(Debug, PartialEq, Eq)]
pub enum ConditionSource {
    /// The configured path, resolved inside the inspected root.
    Path(String),
    /// The GSettings value's origin, if the key could be resolved.
    Settings(Option<Origin>),
    /// A session comparison or an unrecognized condition.
    Other,
}

/// A condition's Boolean result and the source of that result.
#[derive(Debug, PartialEq, Eq)]
pub struct Condition {
    /// Whether the condition is satisfied.
    pub satisfied: bool,
    /// What the condition tested.
    pub source: ConditionSource,
}

/// Evaluates the condition against the files and environment of one session.
pub fn condition(inputs: &Inputs, model: &SessionModel, value: &str) -> Result<Condition, FsError> {
    let (form, args) = value
        .trim()
        .split_once(char::is_whitespace)
        .unwrap_or((value.trim(), ""));
    let args = args.trim();
    let mut source = ConditionSource::Other;
    let mut args_words = args.split_whitespace();
    let satisfied = if form.eq_ignore_ascii_case("GSettings") {
        let resolved = match (args_words.next(), args_words.next(), args_words.next()) {
            (Some(schema), Some(key), None) => {
                if inputs.autostart_settings.get().is_none() {
                    let settings = Settings::load(&inputs.fs, inputs.home.as_deref())?;
                    let _ = inputs.autostart_settings.set(settings);
                }
                let settings = inputs.autostart_settings.get().expect("settings loaded");
                settings.key(schema, key).and_then(|(schema, key)| {
                    let path = schema.path.as_deref()?;
                    Some(settings.resolve(schema, path, key, &model.desktops))
                })
            }
            _ => None,
        };
        let matches = resolved
            .as_ref()
            .is_some_and(|value| value.value == Value::Bool(true));
        source = ConditionSource::Settings(resolved.map(|value| value.origin));
        matches
    } else if (form.eq_ignore_ascii_case("if-exists") || form.eq_ignore_ascii_case("unless-exists"))
        && !args.is_empty()
    {
        let path = if args.starts_with('/') {
            Some(args.to_owned())
        } else {
            model
                .config_home(inputs)
                .map(|home| super::join(&home, args))
        };
        if let Some(path) = path {
            let exists = inputs.fs.exists_configured(&path)?;
            source = ConditionSource::Path(path);
            exists == form.eq_ignore_ascii_case("if-exists")
        } else {
            false
        }
    } else if form.eq_ignore_ascii_case("GNOME3") {
        // The builtin launcher spec uses the old desktop-file names.
        let name = super::Spec::of(model.spec.session)
            .unwrap_or(model.spec)
            .name;
        match (args_words.next(), args_words.next(), args_words.next()) {
            (Some("if-session"), Some(expected), None) => name == expected,
            (Some("unless-session"), Some(expected), None) => name != expected,
            _ => false,
        }
    } else {
        false
    };
    Ok(Condition { satisfied, source })
}

/// Why a winning entry does not start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// `X-GNOME-Autostart-enabled=false`.
    Disabled,
    /// `Hidden=true`.
    Hidden,
    /// The show-in rule.
    NotShown,
    /// `X-GNOME-HiddenUnderSystemd=true`.
    HiddenUnderSystemd,
    /// `X-systemd-skip=true`.
    SystemdSkip,
    /// The classic session evaluated `AutostartCondition` to false.
    Condition,
    /// No file of the id loads in this session.
    Ignored,
}

impl Reason {
    /// The reason's word.
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::Disabled => "disabled",
            Reason::Hidden => "hidden",
            Reason::NotShown => "not-shown",
            Reason::HiddenUnderSystemd => "hidden-under-systemd",
            Reason::SystemdSkip => "systemd-skip",
            Reason::Condition => "condition",
            Reason::Ignored => "ignored",
        }
    }
}

/// One autostart desktop-file id.
#[derive(Debug, Clone)]
pub struct Item {
    /// The id (`picom.desktop`).
    pub id: String,
    /// The winning file; `None` when no file counts.
    pub winner: Option<DesktopEntry>,
    /// Why it does not start; `None` when it starts.
    pub reason: Option<Reason>,
    /// The other files of the id, in directory order.
    pub shadowed: Vec<String>,
}

impl Item {
    /// Whether the entry starts.
    pub fn started(&self) -> bool {
        self.reason.is_none()
    }
}

/// The autostart directories of a session, in order.
pub fn dirs(inputs: &Inputs, model: &SessionModel) -> Vec<String> {
    let mut dirs: Vec<String> = Vec::new();
    dirs.extend(inputs.in_home(".config/autostart"));
    for dir in model.session_dirs("XDG_DATA_DIRS", DEFAULT_DATA_DIRS) {
        dirs.push(super::join(&dir, "gnome/autostart"));
    }
    for dir in model.session_dirs("XDG_CONFIG_DIRS", DEFAULT_CONFIG_DIRS) {
        dirs.push(super::join(&dir, "autostart"));
    }
    let mut seen = Vec::new();
    dirs.retain(|d| {
        let new = !seen.contains(d);
        seen.push(d.clone());
        new
    });
    dirs
}

/// The session's autostart entries, by id.
pub fn evaluate(inputs: &Inputs, model: &SessionModel) -> Result<Vec<Item>, FsError> {
    let fs = &inputs.fs;
    let generation = Generation::of(inputs);
    let path = model.session_path();
    let mut found: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for dir in dirs(inputs, model) {
        for (name, file) in desktop_files(fs, &dir)? {
            found.entry(name).or_default().push(file);
        }
    }
    let mut items = Vec::new();
    for (id, files) in found {
        let mut winner: Option<DesktopEntry> = None;
        let mut shadowed = Vec::new();
        for file in files {
            if winner.is_some() {
                shadowed.push(file);
                continue;
            }
            let bytes = fs.read(&file)?.unwrap_or_default();
            let entry = DesktopEntry::new(file.clone(), &bytes);
            let loads = loads(inputs, &entry, path.as_deref())?;
            if loads && generation.accepts_phase(&entry) {
                winner = Some(entry);
            } else {
                shadowed.push(file);
            }
        }
        let reason = match &winner {
            None => Some(Reason::Ignored),
            Some(entry) => disabled(inputs, model, entry, generation, true)?,
        };
        items.push(Item {
            id,
            winner,
            reason,
            shadowed,
        });
    }
    Ok(items)
}

/// The desktop-file basenames and regular file paths in an autostart directory.
pub fn desktop_files(fs: &RootFs, dir: &str) -> Result<Vec<(String, String)>, FsError> {
    let mut files = Vec::new();
    for name in fs.read_dir(dir)? {
        if name.ends_with(".desktop") {
            let path = super::join(dir, &name);
            if fs.kind(&path)? == FileKind::File {
                files.push((name, path));
            }
        }
    }
    Ok(files)
}

/// Whether GLib loads an entry, its `TryExec` resolved on `path`.
pub fn loads(
    inputs: &Inputs,
    entry: &DesktopEntry,
    path: Option<&[String]>,
) -> Result<bool, FsError> {
    Ok(load_status(inputs, entry, path)?.is_ok())
}

/// The load result with the key that prevented loading, if any.
pub fn load_status(
    inputs: &Inputs,
    entry: &DesktopEntry,
    path: Option<&[String]>,
) -> Result<Result<(), Refusal>, FsError> {
    load_types(inputs, entry, path, &["Application"])
}

pub(super) fn load_types(
    inputs: &Inputs,
    entry: &DesktopEntry,
    path: Option<&[String]>,
    types: &[&str],
) -> Result<Result<(), Refusal>, FsError> {
    let error = std::cell::RefCell::new(None);
    let loads = entry.load_types(types, &|program| match programs::resolve(
        &inputs.fs, program, path,
    ) {
        Ok(r) => r.may_exist(),
        Err(e) => {
            error.borrow_mut().get_or_insert(e);
            false
        }
    });
    match error.into_inner() {
        Some(e) => Err(e),
        None => Ok(loads),
    }
}

/// Why a loadable entry stays off. Omit the visibility test to find
/// whether a show-in entry would otherwise start.
pub fn disabled(
    inputs: &Inputs,
    model: &SessionModel,
    entry: &DesktopEntry,
    generation: Generation,
    check_visibility: bool,
) -> Result<Option<Reason>, FsError> {
    let reason = if entry.keys.boolean("X-GNOME-Autostart-enabled") == Some(false) {
        Some(Reason::Disabled)
    } else if entry.flag("Hidden") {
        Some(Reason::Hidden)
    } else if check_visibility && !entry.shows_in(&model.desktops) {
        Some(Reason::NotShown)
    } else if (generation == Generation::Current || model.builtin.is_none())
        && entry.flag("X-GNOME-HiddenUnderSystemd")
    {
        Some(Reason::HiddenUnderSystemd)
    } else if generation == Generation::Current && entry.flag("X-systemd-skip") {
        Some(Reason::SystemdSkip)
    } else if generation == Generation::Classic {
        match entry.keys.string("AutostartCondition") {
            Some(value) if !condition(inputs, model, &value)?.satisfied => Some(Reason::Condition),
            _ => None,
        }
    } else {
        None
    };
    Ok(reason)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    use super::super::SPECS;
    use super::super::tests::{read_inputs, sway_tree};
    use crate::testutil::TempTree;

    pub(in crate::session) const HOME: &str = "/srv/u";

    pub(in crate::session) fn autostart_tree() -> TempTree {
        let tree = sway_tree();
        tree.file(
            "/etc/passwd",
            format!("root:x:0:0:root:/:/bin/bash\nu:x:1000:1000:U:{HOME}:/bin/bash\n"),
        )
        .dir(HOME);
        tree
    }

    /// A desktop entry's text with `extra` lines.
    fn entry(extra: &str) -> String {
        format!("[Desktop Entry]\nType=Application\nName=x\nExec=x\n{extra}")
    }

    #[test]
    fn generation_is_cached_for_one_read_of_inputs() {
        let tree = autostart_tree();
        let mut cx = crate::Context::new(RootFs::new(tree.root()).unwrap());
        cx.home = Some(HOME.into());
        tree.file("/usr/bin/gnome-session", MARKER)
            .file(BINARY, b"current launcher");
        let inputs = Inputs::read(&cx).unwrap();
        assert_eq!(Generation::of(&inputs), Generation::Current);
        tree.file(BINARY, b"\xff\0AutostartCondition\0");
        assert_eq!(Generation::of(&inputs), Generation::Current);
        let fresh = Inputs::read(&cx).unwrap();
        assert_eq!(Generation::of(&fresh), Generation::Classic);
    }

    #[test]
    fn conditions_use_the_resolved_config_home_session_and_settings() {
        let tree = autostart_tree();
        let schema = "/usr/share/glib-2.0/schemas";
        tree.file("/etc/environment", "XDG_CONFIG_HOME=/prefs\n")
            .link(
                "/usr/lib/environment.d/99-environment.conf",
                "/etc/environment",
            )
            .file("/prefs/panel draft", "")
            .file(&format!("{HOME}/.config/shortcut"), "")
            .file(format!("{schema}/gschemas.compiled").as_str(), "")
            .file(
                format!("{schema}/ribbon.gschema.xml").as_str(),
                r#"<schemalist><schema id="ribbon" path="/ribbon/">
<key name="visible" type="b"><default>true</default></key>
<key name="label" type="s"><default>'true'</default></key>
</schema></schemalist>"#,
            )
            .file(
                format!("{schema}/80-ribbon.gschema.override").as_str(),
                "[ribbon:sway]\nvisible=false\n",
            );
        let inputs = read_inputs(&tree, Some(HOME), None);
        let model = SessionModel::build(&inputs, &SPECS[1]).unwrap();
        for (value, expected) in [
            ("IF-EXISTS panel draft", true),
            ("if-exists shortcut", false),
            ("If-Exists /prefs/../prefs", true),
            ("UNLESS-EXISTS /prefs/panel draft", false),
            ("unless-exists /lost-panel", true),
            ("gnome3 if-session regolith-wayland", true),
            ("GNOME3 unless-session regolith-wayland", false),
            ("GNOME3 unless-session regolith-x11", true),
            ("gsettings ribbon visible", false),
            ("GSettings ribbon label", false),
            ("GSettings ribbon nonkey", false),
            ("GSettings absent-schema visible", false),
            ("GSettings ribbon visible excess", false),
            ("GNOME flip-flag", false),
            ("GNOME3 unexpected regolith-wayland", false),
            ("if-exists", false),
            ("", false),
        ] {
            assert_eq!(
                condition(&inputs, &model, value).unwrap().satisfied,
                expected,
                "{value}"
            );
        }
        let origin = condition(&inputs, &model, "GSettings ribbon visible")
            .unwrap()
            .source;
        assert!(matches!(
            origin,
            ConditionSource::Settings(Some(Origin::Override { line: 2, .. }))
        ));
        let x11 = SessionModel::build(&inputs, &SPECS[0]).unwrap();
        assert!(
            condition(&inputs, &x11, "GSettings ribbon visible")
                .unwrap()
                .satisfied
        );
    }

    #[test]
    fn classic_and_current_keep_precedence_in_each_layout() {
        let tree = autostart_tree();
        let inputs = read_inputs(&tree, Some(HOME), None);
        let mut model = SessionModel::build(&inputs, &SPECS[1]).unwrap();
        let keys = [
            ("X-GNOME-Autostart-enabled=false\n", Reason::Disabled),
            ("Hidden=true\n", Reason::Hidden),
            ("OnlyShowIn=KDE;\n", Reason::NotShown),
            (
                "X-GNOME-HiddenUnderSystemd=true\n",
                Reason::HiddenUnderSystemd,
            ),
            ("X-systemd-skip=true\n", Reason::SystemdSkip),
            ("AutostartCondition=if-exists /no-ui\n", Reason::Condition),
        ];
        for builtin in [None, Some(super::super::Builtin::V31)] {
            model.builtin = builtin;
            for generation in [Generation::Classic, Generation::Current] {
                for start in 0..=keys.len() {
                    let text: String = keys[start..].iter().rev().map(|(key, _)| *key).collect();
                    let entry = DesktopEntry::new("entry", entry(&text).as_bytes());
                    let expected = keys[start..]
                        .iter()
                        .map(|(_, reason)| *reason)
                        .find(|reason| match (generation, reason) {
                            (Generation::Current, Reason::Condition)
                            | (Generation::Classic, Reason::SystemdSkip) => false,
                            (Generation::Classic, Reason::HiddenUnderSystemd) => builtin.is_none(),
                            _ => true,
                        });
                    assert_eq!(
                        disabled(&inputs, &model, &entry, generation, true).unwrap(),
                        expected
                    );
                }
            }
        }
    }

    #[test]
    fn autostart_entries_by_id_with_why_each_does_not_start() {
        let tree = sway_tree();
        tree.file(
            "/home/u/.profile",
            "export XDG_CONFIG_DIRS=/etc/xdg:/etc/xdg\n",
        )
        .file("/home/u/.config/autostart/a.desktop", entry(""))
        .file("/etc/xdg/autostart/a.desktop", entry(""))
        .file(
            "/home/u/.config/autostart/i.desktop",
            "[Desktop Entry]\nType=Link\n",
        )
        .file("/etc/xdg/autostart/i.desktop", entry(""))
        .file(
            "/etc/xdg/autostart/b.desktop",
            entry("X-GNOME-Autostart-enabled=false\n"),
        )
        .file("/etc/xdg/autostart/c.desktop", entry("Hidden=true\n"))
        .file("/etc/xdg/autostart/d.desktop", entry("OnlyShowIn=KDE;\n"))
        .file(
            "/etc/xdg/autostart/e.desktop",
            entry("X-GNOME-HiddenUnderSystemd=true\n"),
        )
        .file(
            "/etc/xdg/autostart/f.desktop",
            entry("X-systemd-skip=true\n"),
        )
        .file(
            "/usr/share/gnome/autostart/g.desktop",
            "[Desktop Entry]\nType=Link\n",
        )
        .file(
            "/etc/xdg/autostart/h.desktop",
            entry("X-GNOME-Autostart-Phase=Initialization\n"),
        )
        .dir("/etc/xdg/autostart/dir.desktop")
        .file("/etc/xdg/autostart/readme", "");
        let inputs = read_inputs(&tree, Some("/home/u"), None);
        let model = SessionModel::build(&inputs, &SPECS[1]).unwrap();
        assert_eq!(
            dirs(&inputs, &model),
            [
                "/home/u/.config/autostart",
                "/usr/local/share/gnome/autostart",
                "/usr/share/gnome/autostart",
                "/etc/xdg/autostart"
            ]
        );
        let items = evaluate(&inputs, &model).unwrap();
        let reasons: Vec<(&str, Option<&str>)> = items
            .iter()
            .map(|i| (i.id.as_str(), i.reason.map(Reason::as_str)))
            .collect();
        assert_eq!(
            reasons,
            [
                ("a.desktop", None),
                ("b.desktop", Some("disabled")),
                ("c.desktop", Some("hidden")),
                ("d.desktop", Some("not-shown")),
                ("e.desktop", Some("hidden-under-systemd")),
                ("f.desktop", Some("systemd-skip")),
                ("g.desktop", Some("ignored")),
                ("h.desktop", Some("ignored")),
                ("i.desktop", None),
            ]
        );
        assert!(items[0].started() && !items[1].started());
        assert_eq!(items[0].shadowed, ["/etc/xdg/autostart/a.desktop"]);
        // An entry that does not load gives way to the next one of its id.
        assert_eq!(items[8].shadowed, ["/home/u/.config/autostart/i.desktop"]);
        assert_eq!(
            items[8].winner.as_ref().map(|w| w.path.as_str()),
            Some("/etc/xdg/autostart/i.desktop")
        );
        assert!(items[6].winner.is_none());
    }

    #[test]
    fn a_try_exec_that_cannot_be_looked_up_is_an_error() {
        let tree = sway_tree();
        tree.link("/loop", "loop")
            .file("/etc/xdg/autostart/x.desktop", entry("TryExec=/loop/x\n"));
        let inputs = read_inputs(&tree, Some("/home/u"), None);
        let model = SessionModel::build(&inputs, &SPECS[1]).unwrap();
        assert!(matches!(
            evaluate(&inputs, &model),
            Err(FsError::TooManyLinks(_))
        ));
    }
}
