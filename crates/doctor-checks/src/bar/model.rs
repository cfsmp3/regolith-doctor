//! Installed bar models for the layered configuration checks.

use std::collections::BTreeMap;

use doctor_core::fix::{Edit, FileEdit, Proposal, Repair};
use doctor_core::i3status_rs::{StatusConfig, fragments};
use doctor_core::i3xrocks::{self, Bar, Outcome, is_leftover};
use doctor_core::rootfs::FileKind;
use doctor_core::{CheckError, Context, Evidence, FixClass, RootFs, Session, Severity};

use super::{
    BarFragments, BarParity, BarReturns, BarTime, I3, I3_STATUS_COMMAND, SWAY, files, program,
    sway_bar_name,
};
use crate::desktop::{Desktop, at, finding};

mod parity;
mod time;

const X11_BINARY: &str = "/usr/bin/i3xrocks";
const STATUS_COMMAND_KEY: &str = "wm.bar.status_command";
const X11_MARKER: &[u8] = b"user directory %s and directory %s";
const SWAY_MARKER: &[u8] = b"Skipped configuration fragments: ";
const X11_STOCK: &str = "/usr/share/i3xrocks/conf.d";
const SWAY_STOCK: &str = "/usr/share/regolith/i3status-rust/conf.d";
const SWAY_USER: &str = "~/.config/regolith3/i3status-rust/conf.d";

fn regular(fs: &RootFs, path: &str) -> bool {
    fs.kind(path).is_ok_and(|kind| kind == FileKind::File)
}

fn marker(fs: &RootFs, path: &str, needle: &[u8]) -> bool {
    regular(fs, path)
        && fs
            .read(path)
            .ok()
            .flatten()
            .is_some_and(|bytes| bytes.windows(needle.len()).any(|window| window == needle))
}

pub(super) struct X11 {
    pub(super) bar: Bar,
    pub(super) layered: bool,
}

#[derive(Default)]
pub(super) struct Model {
    i3: Option<Option<X11>>,
    sway: Option<Vec<Sway>>,
    binaries: BTreeMap<String, bool>,
    fragments: fragments::Reader,
    x11_catalogues: BTreeMap<String, Bar>,
    time_helper: Option<bool>,
}

impl Model {
    pub(super) fn i3(&mut self, desktop: &mut Desktop<'_>) -> Result<Option<&X11>, CheckError> {
        if self.i3.is_none() {
            self.i3 = Some(read_i3(desktop)?);
        }
        Ok(self.i3.as_ref().and_then(Option::as_ref))
    }

    fn sway(&mut self, desktop: &mut Desktop<'_>) -> Result<&[Sway], CheckError> {
        if self.sway.is_none() {
            self.sway = Some(self.read_sway(desktop)?);
        }
        Ok(self.sway.as_deref().unwrap_or_default())
    }

    fn x11_catalogue(&mut self, fs: &RootFs, folder: &str) -> &Bar {
        self.x11_catalogues
            .entry(folder.to_owned())
            .or_insert_with(|| Bar::load_layered(fs, "", folder))
    }

    fn read_sway(&mut self, desktop: &mut Desktop<'_>) -> Result<Vec<Sway>, CheckError> {
        if !desktop.installed(Session::Sway) {
            return Ok(Vec::new());
        }
        let commands = program::commands(desktop)?;
        let fs = &desktop.cx.fs;
        let mut result = Vec::new();
        let mut whole = BTreeMap::<String, std::rc::Rc<StatusConfig>>::new();
        let mut merged = BTreeMap::<_, std::rc::Rc<_>>::new();
        for command in commands {
            let options = Options::read(desktop, &command.words[1..]);
            let binary = command
                .program
                .path
                .as_ref()
                .filter(|path| regular(fs, path));
            let capable = binary.is_some_and(|path| {
                *self
                    .binaries
                    .entry(path.clone())
                    .or_insert_with(|| marker(fs, path, SWAY_MARKER))
            });
            let mode = if options.directories {
                if !capable {
                    Mode::Unsupported
                } else if options.config.is_some() {
                    Mode::Conflict
                } else {
                    let key = (options.shipped.clone(), options.user.clone());
                    let contents = merged.entry(key.clone()).or_insert_with(|| {
                        std::rc::Rc::new(self.fragments.merge(
                            fs,
                            key.0.as_deref(),
                            key.1.as_deref(),
                            desktop.home(),
                        ))
                    });
                    Mode::Fragments(contents.clone())
                }
            } else {
                let name = options.config.unwrap_or_else(|| {
                    sway_bar_name(desktop.resources(Session::Sway), desktop.home())
                });
                if !whole.contains_key(&name) {
                    whole.insert(
                        name.clone(),
                        std::rc::Rc::new(StatusConfig::load(fs, &name, desktop.home())?),
                    );
                }
                Mode::Whole(whole[&name].clone())
            };
            let evidence = command.resource.as_ref().map_or_else(
                || at(&command.program.bar_path, Some(command.line), &command.text),
                |source| at(&source.path, Some(source.line), &command.text),
            );
            result.push(Sway {
                mode,
                user: options.user,
                binary: binary.cloned(),
                evidence,
                command: command.text,
            });
        }
        Ok(result)
    }
}

/// The active brightness blocklet in the i3 bar's effective folder model.
pub(crate) fn brightness_block(cx: &Context) -> Result<Option<String>, CheckError> {
    let mut desktop = Desktop::load(cx)?;
    Ok(read_i3(&mut desktop)?.and_then(|model| {
        if model.bar.fatal {
            return None;
        }
        model
            .bar
            .files
            .into_iter()
            .find(|file| file.name == "80_brightness" && file.outcome == Outcome::Loaded)
            .map(|file| file.path)
    }))
}

fn read_i3(desktop: &mut Desktop<'_>) -> Result<Option<X11>, CheckError> {
    if !desktop.installed(Session::I3) {
        return Ok(None);
    }
    let fs = &desktop.cx.fs;
    if !marker(fs, X11_BINARY, X11_MARKER) {
        return Ok(desktop.i3_bar()?.map(|model| X11 {
            bar: model.bar,
            layered: false,
        }));
    }
    let command = desktop
        .resources(Session::I3)
        .value_or(STATUS_COMMAND_KEY, I3_STATUS_COMMAND);
    let Some((user, shipped)) = i3xrocks::folders(command, desktop.home()) else {
        return Ok(None);
    };
    if !desktop.i3_bar_runs(Some((user.clone(), shipped.clone())))? {
        return Ok(None);
    }
    Ok(Some(X11 {
        bar: Bar::load_layered(fs, &user, &shipped),
        layered: true,
    }))
}

#[derive(Default)]
struct Options {
    directories: bool,
    shipped: Option<String>,
    user: Option<String>,
    config: Option<String>,
}

impl Options {
    fn read(desktop: &Desktop<'_>, words: &[String]) -> Self {
        let mut options = Self::default();
        let mut words = words.iter().map(String::as_str);
        let mut positional = false;
        while let Some(word) = words.next() {
            if positional || !word.starts_with('-') || word == "-" {
                options
                    .config
                    .get_or_insert_with(|| desktop.expand_home(word));
            } else if word == "--" {
                positional = true;
            } else if let Some((user, value)) = directory_option(word) {
                options.directories = true;
                if let Some(value) = value.or_else(|| words.next()) {
                    let path = desktop.expand_home(value);
                    let trimmed = path.trim_end_matches('/');
                    let path = if trimmed.is_empty() && path.starts_with('/') {
                        "/"
                    } else {
                        trimmed
                    };
                    *if user {
                        &mut options.user
                    } else {
                        &mut options.shipped
                    } = Some(path.to_owned());
                }
            } else if matches!(word, "--font" | "--threads" | "-j" | "--doctor-worker") {
                words.next();
            }
        }
        options
    }
}

fn directory_option(word: &str) -> Option<(bool, Option<&str>)> {
    for (user, long, short) in [(true, "--user-conf-dir", "-u"), (false, "--conf-dir", "-d")] {
        if word == long || word == short {
            return Some((user, None));
        }
        if let Some(value) = word
            .strip_prefix(long)
            .and_then(|value| value.strip_prefix('='))
        {
            return Some((user, Some(value)));
        }
        if let Some(value) = word.strip_prefix(short) {
            return Some((user, Some(value.strip_prefix('=').unwrap_or(value))));
        }
    }
    None
}

enum Mode {
    Unsupported,
    Conflict,
    Whole(std::rc::Rc<StatusConfig>),
    Fragments(std::rc::Rc<fragments::Fragments>),
}

struct Sway {
    mode: Mode,
    user: Option<String>,
    binary: Option<String>,
    evidence: Evidence,
    command: String,
}

fn returns(desktop: &mut Desktop<'_>, model: &mut Model) -> Result<Vec<Proposal>, CheckError> {
    let Some(x11) = model.i3(desktop)?.filter(|x11| x11.layered) else {
        return Ok(Vec::new());
    };
    let fs = &desktop.cx.fs;
    let bar = &x11.bar;
    if !bar
        .files
        .iter()
        .any(|file| file.user && file.name == "01_setup")
    {
        return Ok(Vec::new());
    }
    let package_dir = bar.package_dir.clone();
    model.x11_catalogue(fs, &package_dir);
    let stock = &model.x11_catalogues[&package_dir];
    let bar = &model
        .i3
        .as_ref()
        .and_then(Option::as_ref)
        .expect("loaded X11 bar")
        .bar;
    Ok(bar
        .files
        .iter()
        .filter(|file| {
            !file.user
                && file.name != "01_setup"
                && !is_leftover(&file.name)
                && regular(fs, &file.path)
                && stock.blocks.iter().any(|block| block.path == file.path)
        })
        .map(|file| Proposal {
            finding: finding(
                BarReturns::ID,
                Severity::Warning,
                FixClass::Auto,
                I3,
                format!(
                    "The shipped blocks of {} return in the layered X11 bar",
                    file.name
                ),
                vec![
                    at(&file.path, None, "returns"),
                    at(
                        &bar.user_dir,
                        None,
                        "the user folder copied from the shipped configuration",
                    ),
                ],
                "Create an empty file of the same name to mask the shipped file.",
            ),
            repair: Repair::Edits(vec![FileEdit {
                path: format!("{}/{}", bar.user_dir.trim_end_matches('/'), file.name),
                edit: Edit::Create { bytes: Vec::new() },
            }]),
        })
        .collect())
}

fn fragment_findings(
    desktop: &mut Desktop<'_>,
    model: &mut Model,
) -> Result<Vec<Proposal>, CheckError> {
    let bars = model.sway(desktop)?;
    let mut out = Vec::new();
    let propose = |severity, message, evidence| {
        Proposal::manual(finding(
            BarFragments::ID,
            severity,
            FixClass::ReportOnly,
            SWAY,
            message,
            evidence,
            "Use the configuration format supported by the binary the bar starts.",
        ))
    };
    for bar in bars {
        let (kind, message) = match &bar.mode {
            Mode::Unsupported => (
                "unsupported",
                "i3status-rs cannot read fragment options; sway shows [error reading from status command]",
            ),
            Mode::Conflict => (
                "conflict",
                "i3status-rs refuses fragment options together with a configuration argument",
            ),
            Mode::Whole(_) => continue,
            Mode::Fragments(contents) => {
                for refusal in &contents.skipped {
                    if desktop.in_home(&refusal.path) {
                        out.push(propose(
                            Severity::Warning,
                            format!("i3status-rs skipped {}: {}", refusal.path, refusal.message),
                            vec![at(&refusal.path, refusal.line, "skipped")],
                        ));
                    }
                }
                continue;
            }
        };
        let mut evidence = vec![bar.evidence.clone().with_note(kind)];
        if let Some(binary) = &bar.binary {
            evidence.push(at(binary, None, "the i3status-rs binary the bar starts"));
        }
        out.push(propose(Severity::Error, message.to_owned(), evidence));
    }
    if !bars.is_empty() && desktop.home().is_some() {
        let folder = desktop.expand_home(SWAY_USER);
        if !bars.iter().any(|bar| bar.user.as_deref() == Some(&folder)) {
            let names = fragments::files(&desktop.cx.fs, &folder)
                .into_keys()
                .collect::<Vec<_>>();
            if !names.is_empty() {
                let commands = bars
                    .iter()
                    .map(|bar| bar.command.as_str())
                    .collect::<Vec<_>>()
                    .join("; ");
                out.push(propose(
                    Severity::Warning,
                    format!(
                        "No sway bar reads the fragment folder {folder}: {}",
                        names.join(", ")
                    ),
                    vec![
                        at(&folder, None, "ignored"),
                        bars[0].evidence.clone().with_note(commands),
                    ],
                ));
            }
        }
    }
    Ok(out)
}

/// BAR-001 on the installed X11 bar model.
pub(super) fn evaluate_files(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    files::evaluate(desktop, &mut Model::default())
}

/// BAR-008 on the installed X11 bar model.
pub(super) fn evaluate_returns(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    returns(desktop, &mut Model::default())
}

/// BAR-009 on the installed sway bar models.
pub(super) fn evaluate_fragments(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    fragment_findings(desktop, &mut Model::default())
}

/// BAR-010 on both installed bar models.
pub(super) fn evaluate_parity(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    parity::evaluate(desktop, &mut Model::default())
}

/// BAR-011 on both installed bar models.
pub(super) fn evaluate_time(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    time::evaluate(desktop, &mut Model::default())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use doctor_core::Context;
    use doctor_core::testutil::TempTree;

    #[test]
    fn a_build_marker_requires_file_contents() {
        let tree = TempTree::new();
        tree.file(
            "/tools/current",
            [b"prefix", X11_MARKER, b"suffix"].concat(),
        )
        .file("/tools/classic", "classic build")
        .link("/tools/alias", "/tools/current")
        .dir("/tools/catalogue");
        let fs = RootFs::new(tree.root()).unwrap();
        assert!(marker(&fs, "/tools/current", X11_MARKER));
        assert!(marker(&fs, "/tools/alias", X11_MARKER));
        for path in ["/tools/classic", "/tools/catalogue", "/tools/absent"] {
            assert!(!marker(&fs, path, X11_MARKER));
        }
    }

    #[test]
    fn short_and_long_folder_flags_resolve_to_the_same_paths() {
        let tree = TempTree::new();
        let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
        cx.home = Some(PathBuf::from("/home/u"));
        let desktop = Desktop::load(&cx).unwrap();
        for (package, user) in [
            ("-d /panel-system", "-u ~/parts/"),
            ("-d/panel-system", "-u~/parts/"),
            ("-d=/panel-system", "-u=~/parts/"),
            ("--conf-dir /panel-system", "--user-conf-dir ~/parts/"),
            ("--conf-dir=/panel-system", "--user-conf-dir=~/parts/"),
        ] {
            let options = Options::read(
                &desktop,
                &crate::wm_view::split_words(&format!(
                    "-j 6 {package} {user} --font mono status-view.toml"
                )),
            );
            assert!(options.directories);
            assert_eq!(options.shipped.as_deref(), Some("/panel-system"));
            assert_eq!(options.user.as_deref(), Some("/home/u/parts"));
            assert_eq!(options.config.as_deref(), Some("status-view.toml"));
        }
        let words = crate::wm_view::split_words("--threads=2 --font 'pango:monospace 9' -u /local");
        assert_eq!(Options::read(&desktop, &words).config, None);
        let words = crate::wm_view::split_words("-d / --doctor-worker 7 -u");
        let options = Options::read(&desktop, &words);
        assert!(options.directories);
        assert_eq!(options.shipped.as_deref(), Some("/"));
        assert_eq!(options.user, None);
        assert_eq!(options.config, None);
    }
}
