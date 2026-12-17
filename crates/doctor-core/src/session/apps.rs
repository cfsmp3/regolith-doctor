//! The application list a launcher presents in a session.
//!
//! Desktop-file ids come from `~/.local/share/applications`, then
//! `applications` beneath each `XDG_DATA_DIRS` entry; a file in a
//! subdirectory gets the id `dir-name.desktop`. The first file of an id
//! wins, whatever it holds. An application is listed when that file
//! loads (its `TryExec` resolving on the session's `PATH`), is not
//! `Hidden`, is not `NoDisplay` and shows in the session.

use std::collections::BTreeMap;

use super::autostart::loads;
use super::desktop::{DesktopEntry, Refusal};
use super::programs;
use super::{DEFAULT_DATA_DIRS, Inputs, SessionModel};
use crate::rootfs::{FileKind, FsError, RootFs};

/// How deep subdirectories are searched.
const MAX_DEPTH: usize = 8;

/// Why an application is not listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Listed.
    Listed,
    /// `NoDisplay=true`.
    NoDisplay,
    /// `Hidden=true`.
    Hidden,
    /// The show-in rule.
    NotShown,
    /// `TryExec` does not resolve.
    TryExec,
    /// Not an application GLib loads for another reason.
    NotLoaded,
}

/// One desktop-file id.
#[derive(Debug, Clone)]
pub struct App {
    /// The id.
    pub id: String,
    /// Every file of the id, the winner first.
    pub files: Vec<String>,
    /// The winning entry.
    pub entry: DesktopEntry,
    /// Its verdict.
    pub verdict: Verdict,
}

/// The directories applications come from, in order.
pub fn dirs(inputs: &Inputs, model: &SessionModel) -> Vec<String> {
    dirs_for(
        inputs,
        &model.session_dirs("XDG_DATA_DIRS", DEFAULT_DATA_DIRS),
    )
}

/// The directories applications come from when `XDG_DATA_DIRS` lists
/// `data_dirs`, in order.
pub fn dirs_for(inputs: &Inputs, data_dirs: &[String]) -> Vec<String> {
    let mut dirs: Vec<String> = Vec::new();
    dirs.extend(inputs.in_home(".local/share/applications"));
    for dir in data_dirs {
        dirs.push(super::join(dir, "applications"));
    }
    let mut seen = Vec::new();
    dirs.retain(|d| {
        let new = !seen.contains(d);
        seen.push(d.clone());
        new
    });
    dirs
}

/// Every id with its files, in directory order.
pub fn files(fs: &RootFs, dirs: &[String]) -> Result<BTreeMap<String, Vec<String>>, FsError> {
    let mut found: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for dir in dirs {
        collect(fs, dir, "", 0, &mut found)?;
    }
    Ok(found)
}

/// Collects the desktop files of `dir`: its own files first, then those
/// of its subdirectories, so a file of the directory wins over a
/// subdirectory's file that gets the same id.
fn collect(
    fs: &RootFs,
    dir: &str,
    prefix: &str,
    depth: usize,
    found: &mut BTreeMap<String, Vec<String>>,
) -> Result<(), FsError> {
    let mut subdirs = Vec::new();
    for name in fs.read_dir(dir)? {
        let path = super::join(dir, &name);
        match fs.kind(&path)? {
            FileKind::Dir if depth < MAX_DEPTH => subdirs.push((name, path)),
            FileKind::File if name.ends_with(".desktop") => {
                found
                    .entry(format!("{prefix}{name}"))
                    .or_default()
                    .push(path);
            }
            _ => {}
        }
    }
    for (name, path) in subdirs {
        collect(fs, &path, &format!("{prefix}{name}-"), depth + 1, found)?;
    }
    Ok(())
}

/// The verdict on one entry in a session.
pub fn verdict(
    inputs: &Inputs,
    model: &SessionModel,
    entry: &DesktopEntry,
) -> Result<Verdict, FsError> {
    let path = model.session_path();
    if !loads(inputs, entry, path.as_deref())? {
        let refusal = entry.load(&|program| {
            programs::resolve(&inputs.fs, program, path.as_deref())
                .map(|r| r.may_exist())
                .unwrap_or(false)
        });
        return Ok(match refusal {
            Err(Refusal::TryExec) => Verdict::TryExec,
            _ => Verdict::NotLoaded,
        });
    }
    Ok(if entry.flag("Hidden") {
        Verdict::Hidden
    } else if entry.flag("NoDisplay") {
        Verdict::NoDisplay
    } else if !entry.shows_in(&model.desktops) {
        Verdict::NotShown
    } else {
        Verdict::Listed
    })
}

/// The session's applications, by id.
pub fn evaluate(inputs: &Inputs, model: &SessionModel) -> Result<Vec<App>, FsError> {
    let mut apps = Vec::new();
    for (id, files) in files(&inputs.fs, &dirs(inputs, model))? {
        let bytes = inputs.fs.read(&files[0])?.unwrap_or_default();
        let entry = DesktopEntry::new(files[0].clone(), &bytes);
        let verdict = verdict(inputs, model, &entry)?;
        apps.push(App {
            id,
            files,
            entry,
            verdict,
        });
    }
    Ok(apps)
}

#[cfg(test)]
mod tests {
    use super::*;

    use super::super::SPECS;
    use super::super::tests::{read_inputs, sway_tree};

    /// A desktop entry's text with `extra` lines.
    fn entry(extra: &str) -> String {
        format!("[Desktop Entry]\nType=Application\nName=x\nExec=x\n{extra}")
    }

    #[test]
    fn the_application_list_of_a_session() {
        let tree = sway_tree();
        let deep = format!("/usr/share/applications/{}deep.desktop", "d/".repeat(9));
        tree.file(
            "/home/u/.profile",
            "export XDG_DATA_DIRS=/usr/share:/usr/share/\n",
        )
        .file("/home/u/.local/share/applications/a.desktop", entry(""))
        .file("/usr/share/applications/a.desktop", entry("Hidden=true\n"))
        .file(
            "/usr/share/applications/sub/b.desktop",
            entry("Hidden=true\n"),
        )
        .file(
            "/usr/share/applications/c.desktop",
            entry("NoDisplay=true\n"),
        )
        .file(
            "/usr/share/applications/d.desktop",
            entry("OnlyShowIn=KDE;\n"),
        )
        .file(
            "/usr/share/applications/e.desktop",
            entry("TryExec=no-such-program\n"),
        )
        .file(
            "/usr/share/applications/f.desktop",
            "[Desktop Entry]\nType=Link\n",
        )
        .file("/usr/share/applications/notes.txt", "")
        .file(&deep, entry(""));
        let inputs = read_inputs(&tree, Some("/home/u"), None);
        let model = SessionModel::build(&inputs, &SPECS[1]).unwrap();
        assert_eq!(
            dirs(&inputs, &model),
            [
                "/home/u/.local/share/applications",
                "/usr/share/applications"
            ]
        );
        let apps = evaluate(&inputs, &model).unwrap();
        let verdicts: Vec<(&str, Verdict)> =
            apps.iter().map(|a| (a.id.as_str(), a.verdict)).collect();
        assert_eq!(
            verdicts,
            [
                ("a.desktop", Verdict::Listed),
                ("c.desktop", Verdict::NoDisplay),
                ("d.desktop", Verdict::NotShown),
                ("e.desktop", Verdict::TryExec),
                ("f.desktop", Verdict::NotLoaded),
                ("sub-b.desktop", Verdict::Hidden),
            ]
        );
        // The first file of an id wins; the others are kept in order.
        assert_eq!(
            apps[0].files,
            [
                "/home/u/.local/share/applications/a.desktop",
                "/usr/share/applications/a.desktop"
            ]
        );
        assert_eq!(
            apps[0].entry.path,
            "/home/u/.local/share/applications/a.desktop"
        );
    }
}
