//! The include line of regolith-wm-config's alternate terminal key, and the
//! file `/usr/bin/regolith-terminal-alt` writes for it.
//!
//! regolith-wm-config ships, in `/usr/share/regolith/<wm>/config.d/
//! 15_base_launchers`, one line per window manager ([`form`]):
//!
//! - i3: `include $(/usr/bin/regolith-terminal-alt binding i3
//!   '$wm.binding.terminal_alt')`
//! - sway: `include "$(/usr/bin/regolith-terminal-alt binding sway
//!   '$wm.binding.terminal_alt')"`
//!
//! Both window managers replace the variable before the shell runs the
//! command, so the helper gets the variable's value (the key combination)
//! as one single-quoted word. [`combination`] gives that value only when no
//! character in it could change how the line is split or what the shell
//! runs.
//!
//! On each load the helper decides whether Regolith binds the key
//! ([`bound`]) and writes the file the line then includes ([`render`]):
//! a comment saying `bound` or `not bound`, for i3 a comment with the
//! binding's command, and, when bound, the binding itself. The key runs
//! what Super+Enter runs; i3 gets the modifiers Alt, Super and Logo as
//! Mod1 and Mod4.

use super::Wm;
use crate::gsettings::{Schema, Settings};

/// The helper.
pub const PROGRAM: &str = "/usr/bin/regolith-terminal-alt";

/// Where the helper writes its file, under `$XDG_RUNTIME_DIR`.
pub const OUTPUT_DIR: &str = "regolith3/terminal-alt";

/// The command of the binding, as the helper writes it.
pub const COMMAND: &str = "exec --no-startup-id systemd-run --user --scope $wm.program.terminal";

const MEDIA_KEYS: &str = "org.gnome.settings-daemon.plugins.media-keys";
const CUSTOM_KEYBINDING: &str = "org.gnome.settings-daemon.plugins.media-keys.custom-keybinding";

/// The variable the shipped line passes.
const VARIABLE: &str = "$wm.binding.terminal_alt";

/// The line as regolith-wm-config ships it for a window manager, byte for
/// byte: sway's argument is in double quotes, since sway before 1.11
/// takes one argument only.
pub fn form(wm: Wm) -> String {
    match wm {
        Wm::I3 => format!("include $({PROGRAM} binding i3 '{VARIABLE}')"),
        Wm::Sway => format!("include \"$({PROGRAM} binding sway '{VARIABLE}')\""),
    }
}

/// The combination a shipped line passes to the helper, from the line's
/// text after variables. `None` when the text is not the shipped line with
/// the variable replaced, or when the value holds a `'`, `"`, `\`, a
/// backquote, `$(` or a control character: any of those could end the
/// quoted word, change how the window manager splits the line, or run
/// something. An unset variable stays as written, which the helper takes
/// as no combination.
pub fn combination(wm: Wm, text: &str) -> Option<&str> {
    let (open, close) = match wm {
        Wm::I3 => (format!("include $({PROGRAM} binding i3 '"), "')"),
        Wm::Sway => (format!("include \"$({PROGRAM} binding sway '"), "')\""),
    };
    let value = text.strip_prefix(open.as_str())?.strip_suffix(close)?;
    let unsafe_char = |c: char| matches!(c, '\'' | '"' | '\\' | '`') || c.is_control();
    (!value.chars().any(unsafe_char) && !value.contains("$(")).then_some(value)
}

/// A combination's options and its one combination, or `None` for
/// `none`, an unset variable and anything else that is no combination.
fn wm_words(combination: &str) -> Option<(Vec<&str>, &str)> {
    let (options, rest): (Vec<&str>, Vec<&str>) = combination
        .split_whitespace()
        .partition(|w| w.starts_with("--"));
    let [combo] = rest[..] else {
        return None;
    };
    if combo.to_lowercase() == "none" || !is_combination(combo) {
        return None;
    }
    options
        .iter()
        .all(|o| is_option(o))
        .then_some((options, combo))
}

/// Words of `[A-Za-z0-9_]` joined by `+`, optionally ending in `++`.
fn is_combination(text: &str) -> bool {
    let body = text.strip_suffix("++").unwrap_or(text);
    !body.is_empty()
        && body
            .split('+')
            .all(|w| !w.is_empty() && w.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
}

/// `--name` or `--name=value`: a name of lower-case letters and `-`
/// starting with a letter, a value of `[A-Za-z0-9_:.-]`.
fn is_option(option: &str) -> bool {
    let Some(rest) = option.strip_prefix("--") else {
        return false;
    };
    let (name, value) = match rest.split_once('=') {
        Some((name, value)) => (name, Some(value)),
        None => (rest, None),
    };
    name.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
        && value.is_none_or(|v| {
            !v.is_empty()
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_:.-".contains(&b))
        })
}

/// The modifiers and the key of a combination; a final `++` is the plus
/// key.
fn split_combination(text: &str) -> (Vec<&str>, &str) {
    if let Some(body) = text.strip_suffix("++") {
        let modifiers = if body.is_empty() {
            Vec::new()
        } else {
            body.split('+').collect()
        };
        return (modifiers, "plus");
    }
    let mut parts: Vec<&str> = text.split('+').collect();
    let key = parts.pop().unwrap_or_default();
    (parts, key)
}

/// A set of keys: modifier names as X modifiers, sorted, and the key in
/// lower case.
type Keys = (Vec<String>, String);

fn keys(mut modifiers: Vec<String>, key: &str) -> Keys {
    modifiers.sort();
    modifiers.dedup();
    (modifiers, key.to_lowercase())
}

/// The X modifier a window manager's modifier name stands for.
fn wm_modifier(name: &str) -> String {
    let lower = name.to_lowercase();
    match lower.as_str() {
        "shift" => "shift",
        "ctrl" | "control" => "control",
        "mod1" | "alt" => "mod1",
        "mod2" => "mod2",
        "mod3" => "mod3",
        "mod4" | "super" | "logo" => "mod4",
        "mod5" => "mod5",
        "lock" | "caps" => "lock",
        _ => return lower,
    }
    .to_owned()
}

/// The X modifier a desktop modifier name stands for; `Some(None)` for
/// `release`, which names none, and `None` for an unknown name.
fn desktop_modifier(name: &str) -> Option<Option<&'static str>> {
    Some(Some(match name {
        "shift" | "shft" => "shift",
        "control" | "ctrl" | "ctl" | "primary" => "control",
        "alt" | "mod1" | "meta" => "mod1",
        "mod2" => "mod2",
        "mod3" => "mod3",
        "mod4" | "super" | "hyper" => "mod4",
        "mod5" => "mod5",
        "release" => return Some(None),
        _ => return None,
    }))
}

/// The keys of a combination, or `None` when it is no combination.
fn wm_keys(combination: &str) -> Option<Keys> {
    let (_, combo) = wm_words(combination)?;
    let (modifiers, key) = split_combination(combo);
    Some(keys(modifiers.into_iter().map(wm_modifier).collect(), key))
}

/// The keys of a desktop accelerator such as `<Primary><Alt>t`, or `None`
/// when it is empty. An unknown modifier counts under its own name.
fn desktop_keys(accelerator: &str) -> Option<Keys> {
    let mut modifiers = Vec::new();
    let mut rest = accelerator.trim();
    while rest.starts_with('<') {
        let end = rest.find('>')?;
        let name = rest[1..end].to_lowercase();
        rest = &rest[end + 1..];
        match desktop_modifier(&name) {
            Some(Some(modifier)) => modifiers.push(modifier.to_owned()),
            Some(None) => {}
            None => modifiers.push(name),
        }
    }
    let key = rest.trim();
    (!key.is_empty()).then(|| keys(modifiers, key))
}

/// The combination as the window manager binds it: its options, then the
/// combination, with Alt, Super and Logo written Mod1 and Mod4 for i3.
fn wm_binding(wm: Wm, combination: &str) -> Option<String> {
    let (mut words, combo) = wm_words(combination)?;
    let i3_combo;
    let combo = match wm {
        Wm::I3 => {
            let (modifiers, key) = split_combination(combo);
            let mut parts: Vec<&str> = modifiers
                .into_iter()
                .map(|m| match m.to_lowercase().as_str() {
                    "alt" => "Mod1",
                    "super" | "logo" => "Mod4",
                    _ => m,
                })
                .collect();
            parts.push(key);
            i3_combo = parts.join("+");
            i3_combo.as_str()
        }
        Wm::Sway => combo,
    };
    words.push(combo);
    Some(words.join(" "))
}

/// Whether the helper binds `combination` in a session whose desktop list
/// is `desktops`. Not for `none` or anything that is no combination;
/// always when the settings cannot be read or have no media-keys schema;
/// never when that schema has a `terminal` key (the desktop's own terminal
/// shortcut); otherwise unless one of the custom shortcuts the schema's
/// `custom-keybindings` list names is on the same keys. Keys compare as
/// keys: modifier names by the X modifier they stand for, in any order and
/// case, and the key without case.
pub fn bound(settings: Option<&Settings>, desktops: &[String], combination: &str) -> bool {
    let Some(keys) = wm_keys(combination) else {
        return false;
    };
    let Some(settings) = settings else {
        return true;
    };
    let Some(media) = settings.schema(MEDIA_KEYS) else {
        return true;
    };
    if media.keys.contains_key("terminal") {
        return false;
    }
    !custom_keys(settings, media, desktops).contains(&keys)
}

/// The keys of every custom shortcut the effective `custom-keybindings`
/// list names that has a binding.
fn custom_keys(settings: &Settings, media: &Schema, desktops: &[String]) -> Vec<Keys> {
    let (Some(path), Some(list), Some(custom)) = (
        media.path.as_deref(),
        media.keys.get("custom-keybindings"),
        settings.schema(CUSTOM_KEYBINDING),
    ) else {
        return Vec::new();
    };
    let Some(binding) = custom.keys.get("binding").filter(|k| k.ty.as_str() == "s") else {
        return Vec::new();
    };
    let value = settings.resolve(media, path, list, desktops).value;
    value
        .as_strs()
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.starts_with('/') && p.ends_with('/') && !p.contains("//"))
        .filter_map(|p| {
            let resolved = settings.resolve(custom, p, binding, desktops);
            desktop_keys(resolved.value.as_str()?)
        })
        .collect()
}

/// The binding line the helper writes for a combination, without its
/// newline; `None` when it is no combination.
pub fn binding(wm: Wm, combination: &str) -> Option<String> {
    wm_binding(wm, combination).map(|combo| format!("bindsym {combo} {COMMAND}"))
}

/// The file the helper writes for a window manager and combination.
pub fn render(wm: Wm, combination: &str, bound: bool) -> Vec<u8> {
    let mut text = format!(
        "# regolith-terminal-alt: {}\n",
        if bound { "bound" } else { "not bound" }
    );
    if wm == Wm::I3 {
        text.push_str(&format!("# regolith-terminal-alt command: {COMMAND}\n"));
    }
    if let Some(line) = binding(wm, combination).filter(|_| bound) {
        text.push_str(&line);
        text.push('\n');
    }
    text.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shipped_forms() {
        assert_eq!(
            form(Wm::I3),
            "include $(/usr/bin/regolith-terminal-alt binding i3 '$wm.binding.terminal_alt')"
        );
        assert_eq!(
            form(Wm::Sway),
            "include \"$(/usr/bin/regolith-terminal-alt binding sway '$wm.binding.terminal_alt')\""
        );
    }

    #[test]
    fn the_combination_comes_from_the_replaced_line() {
        let i3 = "include $(/usr/bin/regolith-terminal-alt binding i3 'Ctrl+Alt+t')";
        assert_eq!(combination(Wm::I3, i3), Some("Ctrl+Alt+t"));
        assert_eq!(combination(Wm::Sway, i3), None);
        let sway = "include \"$(/usr/bin/regolith-terminal-alt binding sway '--release Mod4+t')\"";
        assert_eq!(combination(Wm::Sway, sway), Some("--release Mod4+t"));
        // An unset variable stays as written.
        assert_eq!(
            combination(Wm::I3, &form(Wm::I3)),
            Some("$wm.binding.terminal_alt")
        );
        for value in [
            "a'b",
            "a\"b",
            "a\\b",
            "a`id`",
            "$(id)",
            "a\rb",
            "a\tb",
            "x'; touch /tmp/x; '",
        ] {
            let line = format!("include $(/usr/bin/regolith-terminal-alt binding i3 '{value}')");
            assert_eq!(combination(Wm::I3, &line), None, "{value:?}");
        }
        for line in [
            "include $(/usr/bin/regolith-terminal-alt binding i3 'Ctrl+t') ",
            "include $(/usr/bin/regolith-terminal-alt binding i3 'Ctrl+t'; id)",
            "include $(/usr/bin/regolith-terminal-alt binding i3 Ctrl+t)",
            "include $(/usr/bin/regolith-terminal-alt follow i3 'Ctrl+t')",
            "include $(regolith-terminal-alt binding i3 'Ctrl+t')",
        ] {
            assert_eq!(combination(Wm::I3, line), None, "{line:?}");
        }
    }

    #[test]
    fn combinations_follow_the_helper() {
        assert_eq!(
            wm_keys("Ctrl+Alt+t"),
            Some((vec!["control".into(), "mod1".into()], "t".into()))
        );
        assert_eq!(wm_keys("alt+CONTROL+T"), wm_keys("Ctrl+Mod1+t"));
        assert_eq!(
            wm_keys("Mod4++"),
            Some((vec!["mod4".into()], "plus".into()))
        );
        assert_eq!(
            wm_keys("--release --to-code Ctrl+t"),
            Some((vec!["control".into()], "t".into()))
        );
        for no in [
            "none",
            "None",
            "",
            "$wm.binding.terminal_alt",
            "Ctrl+Alt+t Ctrl+t",
            "Ctrl+",
            "Ctrl+Alt+ä",
            "--Release Ctrl+t",
            "--x= Ctrl+t",
        ] {
            assert_eq!(wm_keys(no), None, "{no:?}");
        }
        assert_eq!(
            desktop_keys("<Primary><Alt>T"),
            Some((vec!["control".into(), "mod1".into()], "t".into()))
        );
        assert_eq!(desktop_keys("<Alt><Control>t"), wm_keys("Ctrl+Alt+t"));
        assert_eq!(desktop_keys("<Release><Super>x"), wm_keys("Mod4+x"));
        assert_eq!(desktop_keys(""), None);
        assert_eq!(desktop_keys("<Primary>"), None);
        assert_eq!(desktop_keys("<Primary"), None);
    }

    const SCHEMAS: &str = "/usr/share/glib-2.0/schemas";

    /// Settings with the media-keys schema (with a `terminal` key or not)
    /// and the user's custom shortcuts at `/c/a/` and `/c/b/`, the list
    /// naming `listed`.
    fn settings(terminal: bool, listed: &[&str], bindings: &[(&str, &str)]) -> Settings {
        use crate::gvariant::{Type, Value};
        use crate::testutil::{TempTree, gvdb, variant};
        let terminal = if terminal {
            "<key name='terminal' type='as'><default>['&lt;Primary&gt;&lt;Alt&gt;t']</default></key>"
        } else {
            ""
        };
        let schema = format!(
            "<schemalist>
  <schema id='{MEDIA_KEYS}' path='/org/gnome/settings-daemon/plugins/media-keys/'>
    <key name='custom-keybindings' type='as'><default>[]</default></key>
    {terminal}
  </schema>
  <schema id='{CUSTOM_KEYBINDING}'>
    <key name='binding' type='s'><default>''</default></key>
  </schema>
</schemalist>"
        );
        let list = Value::Array(
            Type::parse("as").unwrap(),
            listed.iter().map(|p| Value::String((*p).into())).collect(),
        );
        let mut values = vec![(
            "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings".to_owned(),
            variant(&list),
        )];
        for (path, binding) in bindings {
            values.push((
                format!("{path}binding"),
                variant(&Value::String((*binding).into())),
            ));
        }
        let values: Vec<(&str, Vec<u8>)> = values
            .iter()
            .map(|(k, v)| (k.as_str(), v.clone()))
            .collect();
        let tree = TempTree::new();
        tree.file(&format!("{SCHEMAS}/gschemas.compiled"), "")
            .file(&format!("{SCHEMAS}/media-keys.gschema.xml"), schema)
            .file("/home/u/.config/dconf/user", gvdb(&values, &[]));
        let fs = crate::rootfs::RootFs::new(tree.root()).unwrap();
        Settings::load(&fs, Some("/home/u")).unwrap()
    }

    #[test]
    fn the_desktop_decides_whether_the_key_is_bound() {
        let desktops = ["Regolith".to_owned()];
        // No settings, or no media-keys schema: Regolith's.
        assert!(bound(None, &desktops, "Ctrl+Alt+t"));
        assert!(!bound(None, &desktops, "none"));
        assert!(!bound(None, &desktops, "$wm.binding.terminal_alt"));
        // The desktop's own terminal shortcut: never, whatever the lists.
        let ubuntu = settings(true, &[], &[]);
        assert!(!bound(Some(&ubuntu), &desktops, "Ctrl+Alt+t"));
        assert!(!bound(Some(&ubuntu), &desktops, "Mod4+F12"));
        // A custom shortcut on the same keys, in another spelling.
        let custom = settings(
            false,
            &["/c/a/", "bad path"],
            &[("/c/a/", "<Alt><Primary>T"), ("/c/b/", "<Super>F12")],
        );
        assert!(!bound(Some(&custom), &desktops, "Ctrl+Alt+t"));
        assert!(!bound(Some(&custom), &desktops, "control+mod1+T"));
        // One the list does not name, or on other keys.
        assert!(bound(Some(&custom), &desktops, "Mod4+F12"));
        assert!(bound(Some(&custom), &desktops, "Ctrl+Shift+t"));
        let empty = settings(false, &["/c/a/"], &[("/c/a/", "")]);
        assert!(bound(Some(&empty), &desktops, "Ctrl+Alt+t"));
    }

    #[test]
    fn the_file_is_what_the_helper_writes() {
        assert_eq!(
            String::from_utf8(render(Wm::I3, "Ctrl+Alt+t", true)).unwrap(),
            "# regolith-terminal-alt: bound\n\
             # regolith-terminal-alt command: exec --no-startup-id systemd-run --user --scope $wm.program.terminal\n\
             bindsym Ctrl+Mod1+t exec --no-startup-id systemd-run --user --scope $wm.program.terminal\n"
        );
        assert_eq!(
            String::from_utf8(render(Wm::Sway, "Ctrl+Alt+t", true)).unwrap(),
            "# regolith-terminal-alt: bound\n\
             bindsym Ctrl+Alt+t exec --no-startup-id systemd-run --user --scope $wm.program.terminal\n"
        );
        assert_eq!(
            String::from_utf8(render(Wm::I3, "Ctrl+Alt+t", false)).unwrap(),
            "# regolith-terminal-alt: not bound\n\
             # regolith-terminal-alt command: exec --no-startup-id systemd-run --user --scope $wm.program.terminal\n"
        );
        assert_eq!(
            String::from_utf8(render(Wm::Sway, "none", false)).unwrap(),
            "# regolith-terminal-alt: not bound\n"
        );
        assert_eq!(
            wm_binding(Wm::I3, "--release super+Logo++").as_deref(),
            Some("--release Mod4+Mod4+plus")
        );
        assert_eq!(
            wm_binding(Wm::Sway, "--release super+Logo++").as_deref(),
            Some("--release super+Logo++")
        );
    }

    #[test]
    fn every_modifier_name_and_option_value() {
        assert_eq!(
            wm_keys("Mod2+Mod3+Mod5+Lock+Hyper+t"),
            Some((
                vec![
                    "hyper".into(),
                    "lock".into(),
                    "mod2".into(),
                    "mod3".into(),
                    "mod5".into()
                ],
                "t".into()
            ))
        );
        assert_eq!(wm_keys("Caps+t"), wm_keys("Lock+t"));
        assert_eq!(
            wm_keys("--input-device=1:1:kbd Ctrl+t"),
            Some((vec!["control".into()], "t".into()))
        );
        assert!(!is_option("input-device"));
        // An unknown desktop modifier counts under its own name.
        assert_eq!(
            desktop_keys("<Shft><Mod2><Mod3><Mod5><Foo>t"),
            Some((
                vec![
                    "foo".into(),
                    "mod2".into(),
                    "mod3".into(),
                    "mod5".into(),
                    "shift".into()
                ],
                "t".into()
            ))
        );
        assert_eq!(desktop_keys("<Shift>t"), wm_keys("Shift+t"));
        assert_eq!(split_combination("++"), (Vec::new(), "plus"));
    }

    /// Settings from one schema file and no values.
    fn schemas(xml: &str) -> Settings {
        let tree = crate::testutil::TempTree::new();
        tree.file(&format!("{SCHEMAS}/gschemas.compiled"), "")
            .file(&format!("{SCHEMAS}/media-keys.gschema.xml"), xml);
        let fs = crate::rootfs::RootFs::new(tree.root()).unwrap();
        Settings::load(&fs, Some("/home/u")).unwrap()
    }

    #[test]
    fn custom_shortcuts_that_cannot_be_read_take_no_key() {
        let desktops = ["Regolith".to_owned()];
        let media = format!(
            "<schema id='{MEDIA_KEYS}' path='/org/gnome/settings-daemon/plugins/media-keys/'>
    <key name='custom-keybindings' type='as'><default>['/c/a/']</default></key>
  </schema>"
        );
        // No schema for the custom shortcuts.
        let alone = schemas(&format!("<schemalist>{media}</schemalist>"));
        assert!(bound(Some(&alone), &desktops, "Ctrl+Alt+t"));
        // A binding that is not a string.
        let odd = schemas(&format!(
            "<schemalist>{media}
  <schema id='{CUSTOM_KEYBINDING}'>
    <key name='binding' type='as'><default>['&lt;Primary&gt;&lt;Alt&gt;t']</default></key>
  </schema>
</schemalist>"
        ));
        assert!(bound(Some(&odd), &desktops, "Ctrl+Alt+t"));
    }
}
