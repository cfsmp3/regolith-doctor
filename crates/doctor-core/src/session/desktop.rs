//! Desktop entries as GLib reads them.
//!
//! - The file is a key file: `[Group]` headers, `key=value` lines (blanks
//!   around `=` dropped), comments starting with `#`, blank lines. A key
//!   given twice keeps its last value; localized keys (`Name[fr]`) are
//!   ignored. A key before any group, a line that is none of these, or
//!   bytes that are not UTF-8 make the file unreadable.
//! - GLib loads an entry only when its first group is `[Desktop Entry]`,
//!   `Type` is `Application`, and `TryExec`, when set, names a program
//!   that resolves (see [`programs`](super::programs)). `Exec` may be
//!   missing.
//! - Booleans are true for `true` and `1`, false for anything else.
//! - String lists are separated by `;`; `\;` is a literal semicolon.
//! - Whether an entry shows in a session: walking the session's desktop
//!   list in order, the first desktop named in `OnlyShowIn` shows it and
//!   the first named in `NotShowIn` hides it (`OnlyShowIn` is looked at
//!   first for each desktop); with no desktop named, it shows unless an
//!   `OnlyShowIn` key exists. Matching is case-sensitive.

use std::collections::BTreeMap;

/// A key's value and line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The raw value, escapes not resolved.
    pub value: String,
    /// 1-based line.
    pub line: u32,
}

/// The `[Desktop Entry]` group of a key file, or why there is none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyFile {
    /// The first group's name.
    pub first_group: Option<String>,
    /// The first header of the requested group, if present.
    pub group_line: Option<u32>,
    /// The keys of `[Desktop Entry]`, or of the group `parse_group` was
    /// asked for.
    pub keys: BTreeMap<String, Entry>,
    /// Whether the file could be read as a key file at all.
    pub valid: bool,
}

impl KeyFile {
    /// Reads the `[Desktop Entry]` group.
    pub fn parse(bytes: &[u8]) -> KeyFile {
        Self::parse_group(bytes, "Desktop Entry")
    }

    /// Reads one group of a key file.
    pub fn parse_group(bytes: &[u8], wanted: &str) -> KeyFile {
        let mut file = KeyFile::default();
        let Ok(text) = std::str::from_utf8(bytes) else {
            return file;
        };
        let mut group: Option<&str> = None;
        for (index, raw) in text.lines().enumerate() {
            let line = raw.trim_start_matches([' ', '\t']);
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') {
                let Some(name) = line
                    .trim_end()
                    .strip_prefix('[')
                    .and_then(|l| l.strip_suffix(']'))
                else {
                    return file;
                };
                if file.first_group.is_none() {
                    file.first_group = Some(name.to_owned());
                }
                if name == wanted && file.group_line.is_none() {
                    file.group_line = Some(index as u32 + 1);
                }
                group = Some(name);
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                return file;
            };
            let Some(current) = group else {
                return file;
            };
            let key = key.trim_end_matches([' ', '\t']);
            if current != wanted || key.contains('[') {
                continue;
            }
            file.keys.insert(
                key.to_owned(),
                Entry {
                    value: value.trim_start_matches([' ', '\t']).to_owned(),
                    line: index as u32 + 1,
                },
            );
        }
        file.valid = true;
        file
    }

    /// A key of the group.
    pub fn get(&self, key: &str) -> Option<&Entry> {
        self.keys.get(key)
    }

    /// A key's value with escapes resolved.
    pub fn string(&self, key: &str) -> Option<String> {
        self.get(key).map(|e| unescape(&e.value))
    }

    /// A boolean key: `None` when absent.
    pub fn boolean(&self, key: &str) -> Option<bool> {
        self.get(key).map(|e| {
            let v = e.value.trim_end();
            v == "true" || v == "1"
        })
    }

    /// A string list key: `None` when absent.
    pub fn list(&self, key: &str) -> Option<Vec<String>> {
        self.get(key).map(|e| string_list(&e.value))
    }
}

/// Resolves a key file string's escapes: `\s`, `\n`, `\t`, `\r`, `\\`.
pub fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => {}
        }
    }
    out
}

/// A `;`-separated list, `\;` standing for a literal semicolon; a final
/// `;` ends the list.
pub fn string_list(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut item = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(';') => item.push(';'),
                Some(other) => {
                    item.push('\\');
                    item.push(other);
                }
                None => {}
            },
            ';' => out.push(unescape(&std::mem::take(&mut item))),
            _ => item.push(c),
        }
    }
    if !item.is_empty() {
        out.push(unescape(&item));
    }
    out
}

/// A desktop entry and GLib's verdicts on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopEntry {
    /// The file.
    pub path: String,
    /// Its `[Desktop Entry]` keys.
    pub keys: KeyFile,
}

/// Why GLib refuses to load an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Not a key file, or its first group is not `[Desktop Entry]`.
    NoGroup,
    /// `Type` is missing or not `Application`.
    NotApplication,
    /// `TryExec` does not resolve.
    TryExec,
}

impl DesktopEntry {
    /// Reads an entry from its bytes.
    pub fn new(path: impl Into<String>, bytes: &[u8]) -> Self {
        DesktopEntry {
            path: path.into(),
            keys: KeyFile::parse(bytes),
        }
    }

    /// Whether GLib loads the entry; `resolves` says whether a `TryExec`
    /// program resolves.
    pub fn load(&self, resolves: &dyn Fn(&str) -> bool) -> Result<(), Refusal> {
        self.load_types(&["Application"], resolves)
    }

    /// Checks the group, a caller's accepted types and its `TryExec` rule.
    pub(super) fn load_types(
        &self,
        types: &[&str],
        resolves: &dyn Fn(&str) -> bool,
    ) -> Result<(), Refusal> {
        if !self.keys.valid || self.keys.first_group.as_deref() != Some("Desktop Entry") {
            return Err(Refusal::NoGroup);
        }
        if !self
            .keys
            .string("Type")
            .is_some_and(|kind| types.contains(&kind.as_str()))
        {
            return Err(Refusal::NotApplication);
        }
        if let Some(try_exec) = self.keys.string("TryExec").filter(|t| !t.is_empty()) {
            if !resolves(&try_exec) {
                return Err(Refusal::TryExec);
            }
        }
        Ok(())
    }

    /// A boolean key, false when absent.
    pub fn flag(&self, key: &str) -> bool {
        self.keys.boolean(key).unwrap_or(false)
    }

    /// Whether the entry shows in a session with this desktop list.
    pub fn shows_in(&self, desktops: &[String]) -> bool {
        show_in(
            self.keys.list("OnlyShowIn").as_deref(),
            self.keys.list("NotShowIn").as_deref(),
            desktops,
        )
    }

    /// The program `Exec` starts: its first word.
    pub fn program(&self) -> Option<String> {
        self.keys.string("Exec").and_then(|e| exec_program(&e))
    }
}

/// GLib's show-in rule.
pub fn show_in(only: Option<&[String]>, not: Option<&[String]>, desktops: &[String]) -> bool {
    for desktop in desktops {
        if only.is_some_and(|o| o.contains(desktop)) {
            return true;
        }
        if not.is_some_and(|n| n.contains(desktop)) {
            return false;
        }
    }
    only.is_none()
}

/// The first word of an `Exec` value, with the desktop entry quoting
/// rules (`"…"` with `\` escapes).
pub fn exec_program(exec: &str) -> Option<String> {
    let exec = exec.trim_start();
    let mut word = String::new();
    let mut chars = exec.chars();
    if exec.starts_with('"') {
        chars.next();
        while let Some(c) = chars.next() {
            match c {
                '"' => break,
                '\\' => word.extend(chars.next()),
                _ => word.push(c),
            }
        }
    } else {
        for c in chars {
            if c == ' ' || c == '\t' {
                break;
            }
            word.push(c);
        }
    }
    (!word.is_empty()).then_some(word)
}

/// The program word of a shell-quoted application command. An incomplete
/// escape or quote anywhere in the command makes the entry unloadable.
pub(super) fn command_program(command: &str) -> Option<String> {
    let mut chars = command.trim_start().chars().peekable();
    let mut program = String::new();
    let mut quote = None;
    let mut first = true;
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(end), c) if c == end => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, '\\') => {
                let escaped = chars.next()?;
                if first && escaped != '\n' {
                    program.push(escaped);
                }
            }
            (Some('"'), '\\') => {
                let escaped = chars.next()?;
                if first {
                    if !matches!(escaped, '"' | '\\' | '\n' | '$' | '`') {
                        program.push('\\');
                    }
                    if escaped != '\n' {
                        program.push(escaped);
                    }
                }
            }
            (None, c) if c.is_ascii_whitespace() => first = false,
            (_, c) if first => program.push(c),
            _ => {}
        }
    }
    (quote.is_none() && !program.is_empty()).then_some(program)
}

/// Whether this desktop command invokes gnome-session for Regolith Wayland.
pub(super) fn runs_gnome_wayland(exec: &str) -> bool {
    let mut chars = exec.chars().peekable();
    let mut word = || {
        while chars.next_if(|c| c.is_ascii_whitespace()).is_some() {}
        chars.peek()?;
        let mut token = String::new();
        let mut quoted = false;
        while let Some(c) = chars.next() {
            match c {
                '"' => quoted = !quoted,
                '\\' if quoted => token.push(chars.next()?),
                c if !quoted && c.is_ascii_whitespace() => break,
                c => token.push(c),
            }
        }
        (!quoted).then_some(token)
    };
    word().is_some_and(|program| program.rsplit('/').next() == Some("gnome-session"))
        && std::iter::from_fn(word).any(|arg| arg == "--session=regolith-wayland")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_program_requires_complete_quoting_through_the_last_argument() {
        for (exec, program) in [
            (r#"  "/usr/bin/file browser" "%f""#, "/usr/bin/file browser"),
            (r#"'/usr/bin/file browser' %f"#, "/usr/bin/file browser"),
            (r#"/usr/bin/file\ browser %f"#, "/usr/bin/file browser"),
            (r#""file\"browser" %F"#, "file\"browser"),
            (r#""file\q" %F"#, "file\\q"),
            (r#"file "%f\q""#, "file"),
            ("file\\\nbrowser --folder", "filebrowser"),
            ("\"file\\\nbrowser\" --folder", "filebrowser"),
        ] {
            assert_eq!(command_program(exec).as_deref(), Some(program), "{exec:?}");
        }
        for exec in ["", r#""""#, "run 'file", "run file\\", "run \"file\\"] {
            assert_eq!(command_program(exec), None, "{exec:?}");
        }
    }

    #[test]
    fn builtin_wayland_exec_names_the_gnome_session() {
        for exec in [
            "/usr/bin/gnome-session --builtin --session=regolith-wayland",
            "gnome-session --session=regolith-wayland",
            r#"gnome-session --builtin "--session=regolith-wayland""#,
        ] {
            assert!(runs_gnome_wayland(exec), "{exec}");
        }
        for exec in [
            "gnome-session --session=regolith",
            "/usr/bin/sway --session=regolith-wayland",
            r#"gnome-session "--session=regolith-wayland"#,
            r#"gnome-session "--session=regolith\_wayland""#,
            "gnome-session",
        ] {
            assert!(!runs_gnome_wayland(exec), "{exec}");
        }
    }
    fn desktops(list: &str) -> Vec<String> {
        list.split(':').map(str::to_owned).collect()
    }

    #[test]
    fn show_in_truth_table() {
        let x11 = desktops("Regolith:GNOME-Flashback:GNOME");
        let wl = desktops("Regolith-Wayland:GNOME:sway");
        let entry = |keys: &str| {
            DesktopEntry::new(
                "/x.desktop",
                format!("[Desktop Entry]\nType=Application\n{keys}").as_bytes(),
            )
        };
        let cases = [
            ("OnlyShowIn=GNOME;\n", true, true),
            ("OnlyShowIn=Regolith;\n", true, false),
            ("OnlyShowIn=sway;\n", false, true),
            ("NotShowIn=GNOME;\n", false, false),
            ("NotShowIn=Regolith;\n", false, true),
            ("OnlyShowIn=GNOME;\nNotShowIn=Regolith;\n", false, true),
            ("OnlyShowIn=Regolith;\nNotShowIn=GNOME;\n", true, false),
            ("OnlyShowIn=regolith;\n", false, false),
            ("OnlyShowIn=\n", false, false),
            ("OnlyShowIn=GNOME\n", true, true),
        ];
        for (keys, on_x11, on_wl) in cases {
            assert_eq!(entry(keys).shows_in(&x11), on_x11, "{keys} on X11");
            assert_eq!(entry(keys).shows_in(&wl), on_wl, "{keys} on Wayland");
        }
    }

    #[test]
    fn loading_and_booleans() {
        let yes = |_: &str| true;
        let no = |_: &str| false;
        let load =
            |text: &str, r: &dyn Fn(&str) -> bool| DesktopEntry::new("/x", text.as_bytes()).load(r);
        assert_eq!(load("[Desktop Entry]\nType=Application\n", &yes), Ok(()));
        assert_eq!(
            load("# c\n[Desktop Entry]\nType=Application\nTryExec=x\n", &no),
            Err(Refusal::TryExec)
        );
        assert_eq!(
            load("[Desktop Entry]\nType=Link\n", &yes),
            Err(Refusal::NotApplication)
        );
        assert_eq!(
            load("[Desktop Entry]\nName=x\n", &yes),
            Err(Refusal::NotApplication)
        );
        assert_eq!(
            load(
                "[Other]\nType=Application\n[Desktop Entry]\nType=Application\n",
                &yes
            ),
            Err(Refusal::NoGroup)
        );
        assert_eq!(load("Type=Application\n", &yes), Err(Refusal::NoGroup));
        let e = DesktopEntry::new(
            "/x",
            b"[Desktop Entry]\nHidden=True\nNoDisplay=1\nX=true\nName[fr]=y\nName = n \n",
        );
        assert!(!e.flag("Hidden"));
        assert!(e.flag("NoDisplay"));
        assert!(e.flag("X"));
        assert_eq!(e.keys.string("Name").as_deref(), Some("n "));
        assert!(e.keys.get("Name[fr]").is_none());
    }

    #[test]
    fn lists_and_exec() {
        assert_eq!(string_list("a;b\\;c;;d"), ["a", "b;c", "", "d"]);
        assert_eq!(
            string_list("Regolith;GNOME-Flashback;GNOME"),
            ["Regolith", "GNOME-Flashback", "GNOME"]
        );
        assert_eq!(exec_program("picom --config x").as_deref(), Some("picom"));
        assert_eq!(
            exec_program("\"/opt/my app/run\" %U").as_deref(),
            Some("/opt/my app/run")
        );
        assert_eq!(exec_program("  "), None);
    }

    #[test]
    fn key_files_stop_at_what_they_cannot_read() {
        let file = |text: &[u8]| KeyFile::parse(text);
        // Not UTF-8, a group header without its `]`, a line without `=`,
        // a key before any group: nothing after them is read.
        assert!(!file(b"\xff[Desktop Entry]\nType=Application\n").valid);
        assert_eq!(
            file(b"[Desktop Entry\nType=Application\n").first_group,
            None
        );
        assert!(
            file(b"[Desktop Entry]\njunk\nType=Application\n")
                .string("Type")
                .is_none()
        );
        assert!(
            file(b"Type=Application\n[Desktop Entry]\n")
                .first_group
                .is_none()
        );
        // A TryExec that resolves loads.
        let entry = DesktopEntry::new(
            "/x",
            b"[Desktop Entry]\nType=Application\nTryExec=x\nExec=\"/opt/a\\\"b\" -x\n",
        );
        assert_eq!(entry.load(&|_| true), Ok(()));
        assert_eq!(entry.program().as_deref(), Some("/opt/a\"b"));
        assert_eq!(exec_program("\"/opt/a\\").as_deref(), Some("/opt/a"));
    }

    #[test]
    fn escapes_in_strings_and_lists() {
        assert_eq!(
            unescape("a\\sb\\nc\\td\\re\\\\f\\xg\\"),
            "a b\nc\td\re\\f\\xg"
        );
        assert_eq!(string_list("a\\xb;c\\"), ["a\\xb", "c"]);
    }
}
