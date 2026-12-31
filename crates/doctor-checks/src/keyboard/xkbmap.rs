//! The keymap files of an X11 login on the Xinit start-up family.
//!
//! Fedora's `xinitrc-common` runs `setxkbmap $(cat /etc/X11/Xkbmap)` and
//! then `setxkbmap $(cat ~/.Xkbmap)`, each only when the file is readable,
//! after Xorg has loaded localed's keyboard settings and before the session
//! starts. Each run reads the X server's current settings, replaces the
//! fields its arguments give and writes the result back, so the user's file
//! layers over the system file, which layers over localed's settings.
//!
//! The rules follow setxkbmap 1.3.4 (`setxkbmap.c`):
//!
//! - a file's words, split on blanks, tabs and newlines across all lines,
//!   are the arguments: `-layout`, `-variant`, `-model` and `-option`
//!   flags, and positional words that give the layout, then the variant,
//!   then options;
//! - the first `-layout`, `-variant` or `-model` value (or positional
//!   layout or variant) wins over a later one in the same file;
//! - a file that gives a layout without a variant clears the variant; a
//!   field it does not give keeps its current value;
//! - its options come first, followed by the current options it does not
//!   repeat; an `-option` with no value after it (the last word, or one
//!   followed by another flag) drops the current options and those listed
//!   before it;
//! - the other flags with a value (`-compat`, `-config`, `-device`,
//!   `-display`, `-geometry`, `-I`, `-keycodes`, `-keymap`, `-rules`,
//!   `-symbols`, `-types`, and `-v`/`-verbose` with a number) are skipped
//!   with their value, and `-synch` alone;
//! - a file whose run changes nothing is skipped: an unknown flag,
//!   `-help`, `-?`, `-version`, `-print`, `-query`, a `-device` without a
//!   value, or `-keymap` together with other settings.

use std::io;

use doctor_core::rootfs::FsError;
use doctor_core::session::X11Startup;
use doctor_core::xkb::Rmlvo;
use doctor_core::{CheckError, FileKind, RootFs};

use super::{Origin, OriginKind};

/// The system keymap file.
pub(crate) const SYSTEM: &str = "/etc/X11/Xkbmap";
/// The user's keymap file, relative to the home.
pub(crate) const USER: &str = ".Xkbmap";

/// A word of a keymap file and its line.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Word {
    text: String,
    line: u32,
}

/// A keymap file that the login applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Xkbmap {
    /// The file, as a path inside the root.
    pub(crate) path: String,
    words: Vec<Word>,
}

/// An XKB option of the keymap and where it was set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct XkbOption {
    /// The option.
    pub(crate) name: String,
    /// The keymap file and line that added it; `None` for an option of the
    /// settings the files layer over.
    pub(crate) file: Option<(String, u32)>,
    /// The words that added it, as written.
    pub(crate) written: String,
}

/// The keymap files of the Xinit family that are present, the system file
/// first: each counts when it is a regular file the doctor can read. None
/// on the other families, whose session scripts decide on their own.
pub(crate) fn files(fs: &RootFs, home: Option<&str>) -> Result<Vec<Xkbmap>, CheckError> {
    if X11Startup::of(fs)? != X11Startup::Xinit {
        return Ok(Vec::new());
    }
    let mut paths = vec![SYSTEM.to_owned()];
    paths.extend(home.map(|home| format!("{home}/{USER}")));
    let mut out = Vec::new();
    for path in paths {
        let Some(bytes) = login_file(fs, &path)? else {
            continue;
        };
        let words = words(&String::from_utf8_lossy(&bytes));
        out.push(Xkbmap { path, words });
    }
    Ok(out)
}

/// The bytes of a file that `xinitrc-common`'s `-r` test accepts: a regular
/// file (links followed inside the root) that can be read. `None` for
/// anything else, an unreadable file included.
pub(crate) fn login_file(fs: &RootFs, path: &str) -> Result<Option<Vec<u8>>, CheckError> {
    if fs.kind(path)? != FileKind::File {
        return Ok(None);
    }
    match fs.read(path) {
        Ok(bytes) => Ok(bytes),
        Err(FsError::Io { source, .. }) if source.kind() == io::ErrorKind::PermissionDenied => {
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}

/// The words of a file, as the shell splits an unquoted substitution.
fn words(text: &str) -> Vec<Word> {
    text.split('\n')
        .enumerate()
        .flat_map(|(index, line)| {
            line.split([' ', '\t'])
                .filter(|word| !word.is_empty())
                .map(move |word| Word {
                    text: word.to_owned(),
                    line: index as u32 + 1,
                })
        })
        .collect()
}

/// What one run of setxkbmap asks for.
#[derive(Default)]
struct Args {
    layout: Option<Word>,
    variant: Option<Word>,
    model: Option<Word>,
    options: Vec<XkbOption>,
    /// Whether the current options are dropped.
    clear: bool,
}

impl Args {
    fn add_options(&mut self, path: &str, word: &Word, written: String) {
        for name in word.text.split(',').filter(|name| !name.is_empty()) {
            if !self.options.iter().any(|o| o.name == name) {
                self.options.push(XkbOption {
                    name: name.to_owned(),
                    file: Some((path.to_owned(), word.line)),
                    written: written.clone(),
                });
            }
        }
    }

    /// The arguments of a file; `None` when the run changes nothing.
    fn parse(file: &Xkbmap) -> Option<Args> {
        let mut args = Args::default();
        let (mut keymap, mut components) = (false, false);
        let words = &file.words;
        let mut index = 0;
        while let Some(word) = words.get(index) {
            let next = words.get(index + 1);
            let flag = word.text.as_str();
            index += 1;
            if !flag.starts_with('-') {
                if args.layout.is_none() {
                    args.layout = Some(word.clone());
                } else if args.variant.is_none() {
                    args.variant = Some(word.clone());
                } else {
                    args.add_options(&file.path, word, word.text.clone());
                }
                continue;
            }
            match flag {
                "-layout" | "-variant" | "-model" => {
                    let slot = match flag {
                        "-layout" => &mut args.layout,
                        "-variant" => &mut args.variant,
                        _ => &mut args.model,
                    };
                    if slot.is_none() {
                        *slot = next.cloned();
                    }
                    index += 1;
                }
                "-compat" | "-config" | "-geometry" | "-keycodes" | "-symbols" | "-types" => {
                    components |= next.is_some();
                    index += 1;
                }
                "-keymap" => {
                    keymap |= next.is_some();
                    index += 1;
                }
                "-display" | "-rules" | "-I" => index += 1,
                "-device" => {
                    next?;
                    index += 1;
                }
                "-option" => match next.filter(|value| !value.text.starts_with('-')) {
                    Some(value) => {
                        let written = format!("-option {}", value.text);
                        args.add_options(&file.path, value, written);
                        index += 1;
                    }
                    None => {
                        args.options.clear();
                        args.clear = true;
                    }
                },
                "-v" | "-verbose" => {
                    if next
                        .is_some_and(|value| value.text.starts_with(|c: char| c.is_ascii_digit()))
                    {
                        index += 1;
                    }
                }
                "-synch" => {}
                attached if attached.starts_with("-I") => {}
                _ => return None,
            }
        }
        let named = args.layout.is_some() || args.variant.is_some() || args.model.is_some();
        if keymap && (components || named) {
            return None;
        }
        Some(args)
    }
}

/// The keymap the X server holds after the login's keymap files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Layered {
    /// Where the layouts come from.
    pub(crate) origin: Origin,
    /// The request (defaults not filled in).
    pub(crate) rmlvo: Rmlvo,
    /// Its options, in order, and where each was set.
    pub(crate) options: Vec<XkbOption>,
}

impl Layered {
    /// The keymap before any file: the given origin and request (localed's
    /// settings, or the defaults).
    pub(crate) fn new(origin: Origin, rmlvo: Rmlvo) -> Layered {
        let options = rmlvo
            .options
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .fold(Vec::<XkbOption>::new(), |mut list, name| {
                if !list.iter().any(|o| o.name == name) {
                    list.push(XkbOption {
                        name: name.to_owned(),
                        file: None,
                        written: name.to_owned(),
                    });
                }
                list
            });
        Layered {
            origin,
            rmlvo,
            options,
        }
    }

    /// Applies the files in order.
    pub(crate) fn apply_all(mut self, files: &[Xkbmap]) -> Layered {
        for file in files {
            self.apply(file);
        }
        self
    }

    fn apply(&mut self, file: &Xkbmap) {
        let Some(args) = Args::parse(file) else {
            return;
        };
        if let Some(layout) = args.layout {
            self.rmlvo.layout = layout.text;
            self.rmlvo.variant = args.variant.map(|v| v.text).unwrap_or_default();
            self.origin = Origin::new(OriginKind::Xkbmap, &file.path, Some(layout.line));
        } else if let Some(variant) = args.variant {
            if self.rmlvo.layout.is_empty() {
                self.rmlvo.layout = "us".to_owned();
            }
            self.rmlvo.variant = variant.text;
        }
        if let Some(model) = args.model {
            self.rmlvo.model = model.text;
        }
        if !args.clear && args.options.is_empty() {
            return;
        }
        let mut options = args.options;
        if !args.clear {
            for option in self.options.drain(..) {
                if !options.iter().any(|o| o.name == option.name) {
                    options.push(option);
                }
            }
        }
        self.options = options;
        let names: Vec<&str> = self.options.iter().map(|o| o.name.as_str()).collect();
        self.rmlvo.options = names.join(",");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, text: &str) -> Xkbmap {
        Xkbmap {
            path: path.to_owned(),
            words: words(text),
        }
    }

    fn localed(layout: &str, variant: &str, options: &str) -> Layered {
        Layered::new(
            Origin::new(OriginKind::Localed, "/etc/vconsole.conf", Some(4)),
            Rmlvo {
                layout: layout.to_owned(),
                variant: variant.to_owned(),
                options: options.to_owned(),
                model: "pc105".to_owned(),
                ..Rmlvo::default()
            },
        )
    }

    fn fields(layered: &Layered) -> (&str, &str, &str, &str) {
        let r = &layered.rmlvo;
        (&r.layout, &r.variant, &r.model, &r.options)
    }

    #[test]
    fn files_layer_by_setxkbmap_rules() {
        let start = localed("us", "intl", "ctrl:nocaps");
        let user = file("/h/.Xkbmap", "de nodeadkeys\n");
        let out = start.clone().apply_all(std::slice::from_ref(&user));
        assert_eq!(fields(&out), ("de", "nodeadkeys", "pc105", "ctrl:nocaps"));
        assert_eq!(out.origin.describe(), "xkbmap (/h/.Xkbmap:1)");

        // A layout alone clears the variant; options add in front.
        let user = file("/h/.Xkbmap", "\n-option grp:win_space_toggle -layout fr\n");
        let out = start.clone().apply_all(&[user]);
        assert_eq!(
            fields(&out),
            ("fr", "", "pc105", "grp:win_space_toggle,ctrl:nocaps")
        );
        assert_eq!(out.origin.line, Some(2));
        assert_eq!(out.options[0].file, Some(("/h/.Xkbmap".to_owned(), 2)));

        // Options only, or a variant only: the origin stays.
        let user = file("/h/.Xkbmap", "-option compose:ralt -variant dvorak");
        let out = start.clone().apply_all(&[user]);
        assert_eq!(
            fields(&out),
            ("us", "dvorak", "pc105", "compose:ralt,ctrl:nocaps")
        );
        assert_eq!(out.origin.kind, OriginKind::Localed);

        // A bare -option drops what came before it.
        let user = file("/h/.Xkbmap", "-option a -option -option b");
        assert_eq!(fields(&start.clone().apply_all(&[user])).3, "b");

        // The user file layers over the system file; first value wins.
        let system = file(SYSTEM, "-layout fr -model pc104 -layout it");
        let user = file("/h/.Xkbmap", "-variant azerty");
        let out = start.clone().apply_all(&[system, user]);
        assert_eq!(fields(&out), ("fr", "azerty", "pc104", "ctrl:nocaps"));
        assert_eq!(out.origin.path.as_deref(), Some(SYSTEM));

        // Runs that change nothing, and skipped flags.
        for text in [
            "-print de",
            "de -badflag",
            "-keymap x de",
            "de -device",
            "-help de",
        ] {
            let out = start.clone().apply_all(&[file(SYSTEM, text)]);
            assert_eq!(out, start, "{text}");
        }
        let out = start.clone().apply_all(&[file(
            SYSTEM,
            "-rules evdev -v 3 -synch -I/x de -symbols pc+de",
        )]);
        assert_eq!(fields(&out), ("de", "", "pc105", "ctrl:nocaps"));

        // An empty file changes nothing; a variant over the defaults keeps us.
        let default = Layered::new(
            Origin {
                kind: OriginKind::Default,
                path: None,
                line: None,
            },
            Rmlvo::default(),
        );
        assert_eq!(default.clone().apply_all(&[file(SYSTEM, "")]), default);
        let out = default.apply_all(&[file(SYSTEM, "-variant dvorak")]);
        assert_eq!(fields(&out), ("us", "dvorak", "", ""));
    }

    #[test]
    fn xinit_reads_system_then_user_and_keeps_empty_files() {
        use doctor_core::testutil::TempTree;

        let tree = TempTree::new();
        tree.file("/etc/X11/xinit/xinitrc-common", "");
        tree.file(SYSTEM, "\n-layout fr");
        tree.file("/h/.Xkbmap", "");
        let fs = RootFs::new(tree.root()).unwrap();
        assert_eq!(
            login_file(&fs, SYSTEM).unwrap(),
            Some(b"\n-layout fr".to_vec())
        );
        assert_eq!(login_file(&fs, "/h/.Xkbmap").unwrap(), Some(Vec::new()));
        assert_eq!(login_file(&fs, "/h").unwrap(), None);
        assert_eq!(login_file(&fs, "/h/missing").unwrap(), None);
        assert_eq!(files(&fs, None).unwrap(), [file(SYSTEM, "\n-layout fr")]);
        assert_eq!(
            files(&fs, Some("/h")).unwrap(),
            [file(SYSTEM, "\n-layout fr"), file("/h/.Xkbmap", "")]
        );
        tree.file("/h/.Xkbmap", "\n\tde nodeadkeys");
        let out = localed("us", "intl", "").apply_all(&files(&fs, Some("/h")).unwrap());
        assert_eq!(fields(&out), ("de", "nodeadkeys", "pc105", ""));
        assert_eq!(out.origin.describe(), "xkbmap (/h/.Xkbmap:2)");

        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            tree.path("/h/.Xkbmap"),
            std::fs::Permissions::from_mode(0o000),
        )
        .unwrap();
        assert_eq!(login_file(&fs, "/h/.Xkbmap").unwrap(), None);
        assert_eq!(
            files(&fs, Some("/h")).unwrap(),
            [file(SYSTEM, "\n-layout fr")]
        );

        tree.dir("/etc/X11/Xsession.d");
        assert!(files(&fs, Some("/h")).unwrap().is_empty());
        assert_eq!(
            login_file(&fs, SYSTEM).unwrap(),
            Some(b"\n-layout fr".to_vec())
        );
    }

    #[test]
    fn ignored_flags_leave_the_keymap_unchanged() {
        let start = localed("us", "intl", "ctrl:nocaps");
        for text in [
            "de -?",
            "de -version",
            "de -query",
            "-keymap x -types complete",
        ] {
            let input = file(SYSTEM, text);
            assert!(Args::parse(&input).is_none(), "{text}");
            let mut out = start.clone();
            out.apply(&input);
            assert_eq!(out, start, "{text}");
        }

        let input = file(
            SYSTEM,
            "-compat complete -config example -geometry pc(pc105) -keycodes evdev \
             -types complete -display :1 -I /usr/share/X11/xkb -device 3 -verbose -synch",
        );
        let args = Args::parse(&input).unwrap();
        assert!(args.layout.is_none() && args.variant.is_none() && args.model.is_none());
        assert!(args.options.is_empty() && !args.clear);
        let mut out = start.clone();
        out.apply(&input);
        assert_eq!(out, start);
    }

    #[test]
    fn options_keep_their_first_occurrence_and_record_the_value_line() {
        let start = localed("us", "", "ctrl:nocaps, compose:ralt,ctrl:nocaps");
        let input = file(
            SYSTEM,
            "de nodeadkeys compose:ralt,,compose:ralt\n-option\nctrl:nocaps,grp:win_space_toggle",
        );
        let out = start.apply_all(&[input]);
        assert_eq!(
            fields(&out),
            (
                "de",
                "nodeadkeys",
                "pc105",
                "compose:ralt,ctrl:nocaps,grp:win_space_toggle"
            )
        );
        assert_eq!(out.options[0].written, "compose:ralt,,compose:ralt");
        assert_eq!(out.options[1].file, Some((SYSTEM.to_owned(), 3)));
        assert_eq!(out.options[2].file, Some((SYSTEM.to_owned(), 3)));
    }
}
