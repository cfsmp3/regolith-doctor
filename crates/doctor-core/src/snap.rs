//! Strictly confined snaps read as files: which snaps have a desktop
//! export and a current revision, how they are confined, and what snapd
//! binds into them from other snaps.
//!
//! - The model applies only where the package database has `snapd`.
//! - A snap is judged when `/var/lib/snapd/desktop/applications` holds a
//!   `<snap>_*.desktop` file, `/snap/<snap>/current` names a revision, and
//!   that revision's `meta/snap.yaml` exists with a top-level
//!   `confinement:` of `strict` or none at all.
//! - What the snap sees under its revision directory comes from its mount
//!   profile `/var/lib/snapd/mount/snap.<snap>.fstab`: the `bind` lines
//!   whose destination is the revision directory or lies beneath it. A
//!   path resolves through the line with the longest such destination.
//! - Nothing here runs `snap` or reads snapd's state: every fact comes from
//!   those files.

use crate::dpkg;
use crate::installed;
use crate::rootfs::{FileKind, FsError, RootFs};

/// The package whose presence turns the model on.
pub const PACKAGE: &str = "snapd";
/// Where snap revisions are mounted.
pub const SNAP_DIR: &str = "/snap";
/// Where snapd exports the snaps' desktop entries.
pub const DESKTOP_DIR: &str = "/var/lib/snapd/desktop/applications";
/// Where snapd writes each snap's mount profile.
pub const MOUNT_DIR: &str = "/var/lib/snapd/mount";

/// Whether the package database records `snapd`.
pub fn installed(fs: &RootFs) -> Result<bool, FsError> {
    let packages = installed::read_database(fs)?.unwrap_or_default();
    Ok(dpkg::installed_version(&packages, PACKAGE).is_some())
}

/// Whether a word can be a snap name or a revision: one path component.
fn is_component(word: &str) -> bool {
    !word.is_empty() && word != "." && word != ".." && !word.contains(['/', '\0'])
}

/// The value of the top-level `confinement:` key of a `snap.yaml`, quotes
/// and a trailing comment removed; `None` when the key never appears at
/// the top level.
pub fn confinement(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let rest = line.strip_prefix("confinement:")?;
        let value = rest.split(" #").next().unwrap_or_default().trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
            .unwrap_or(value);
        Some(value.to_owned())
    })
}

/// A profile field with its octal escapes (`\040` for a space) decoded.
pub fn unescape(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let octal = bytes.get(index + 1..index + 4).filter(|digits| {
            bytes[index] == b'\\' && digits.iter().all(|d| (b'0'..=b'7').contains(d))
        });
        match octal {
            Some(digits) => {
                let value = digits
                    .iter()
                    .fold(0u32, |acc, d| acc * 8 + u32::from(d - b'0'));
                out.push((value & 0xff) as u8);
                index += 4;
            }
            None => {
                out.push(bytes[index]);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A path without trailing `/` (the root stays `/`).
fn trimmed(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() { "/" } else { trimmed }
}

/// Whether `path` is `dir` or lies beneath it.
fn within(path: &str, dir: &str) -> bool {
    path == dir
        || path
            .strip_prefix(dir)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// One bind mount into a snap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    /// What is mounted.
    pub source: String,
    /// Where, at or beneath the revision directory.
    pub destination: String,
}

/// The mounts a profile gives a revision directory: the lines with `bind`
/// among their options whose destination is `dir` or lies beneath it, in
/// file order. Every other line counts for nothing.
pub fn parse_profile(text: &str, dir: &str) -> Vec<Mount> {
    let dir = trimmed(dir);
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 4 || !fields[3].split(',').any(|option| option == "bind") {
            continue;
        }
        let source = unescape(fields[0]);
        let destination = unescape(fields[1]);
        let destination = trimmed(&destination);
        if !source.starts_with('/') || !within(destination, dir) {
            continue;
        }
        out.push(Mount {
            source: trimmed(&source).to_owned(),
            destination: destination.to_owned(),
        });
    }
    out
}

/// A judged snap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snap {
    /// Its name.
    pub name: String,
    /// The revision `current` names.
    pub revision: String,
    /// `/snap/<snap>/<rev>`.
    pub dir: String,
    /// Its mount profile, when snapd left one.
    pub profile: Option<String>,
    /// The bind mounts into the revision directory.
    pub mounts: Vec<Mount>,
}

impl Snap {
    /// Where a path at or beneath the revision directory leads: the source
    /// of the mount with the longest destination at or above it, with the
    /// rest of the path appended; the path itself when no mount covers it.
    pub fn resolve(&self, path: &str) -> String {
        let path = trimmed(path);
        let mut best: Option<&Mount> = None;
        for mount in &self.mounts {
            if within(path, &mount.destination)
                && best.is_none_or(|b| mount.destination.len() > b.destination.len())
            {
                best = Some(mount);
            }
        }
        match best {
            Some(mount) => format!("{}{}", mount.source, &path[mount.destination.len()..]),
            None => path.to_owned(),
        }
    }

    /// The names of the entries a directory beneath the revision directory
    /// shows: those of the folder it resolves to, and those mounted
    /// directly onto a child of it.
    pub fn entries(&self, fs: &RootFs, dir: &str) -> Result<Vec<String>, FsError> {
        let dir = trimmed(dir);
        let mut names = fs.read_dir(self.resolve(dir))?;
        for mount in &self.mounts {
            let Some(child) = mount
                .destination
                .strip_prefix(dir)
                .and_then(|r| r.strip_prefix('/'))
            else {
                continue;
            };
            if is_component(child) && !names.iter().any(|n| n == child) {
                names.push(child.to_owned());
            }
        }
        Ok(names)
    }

    /// Whether a path beneath the revision directory leads to a directory.
    pub fn is_dir(&self, fs: &RootFs, path: &str) -> Result<bool, FsError> {
        Ok(fs.kind(self.resolve(path))? == FileKind::Dir)
    }
}

/// The names of the snaps with a desktop export, sorted, each once.
pub fn exported(fs: &RootFs) -> Result<Vec<String>, FsError> {
    let mut names = Vec::new();
    for file in fs.read_dir(DESKTOP_DIR)? {
        if !file.ends_with(".desktop") {
            continue;
        }
        let Some((name, _)) = file.split_once('_') else {
            continue;
        };
        if !is_component(name) || fs.kind(format!("{DESKTOP_DIR}/{file}"))? != FileKind::File {
            continue;
        }
        if !names.iter().any(|n| n == name) {
            names.push(name.to_owned());
        }
    }
    names.sort();
    Ok(names)
}

/// A snap, when it is judged: a revision named by `current`, its
/// `meta/snap.yaml` present, and strict confinement (or none stated).
pub fn read(fs: &RootFs, name: &str) -> Result<Option<Snap>, FsError> {
    if !is_component(name) {
        return Ok(None);
    }
    let Some(target) = fs.link_target(format!("{SNAP_DIR}/{name}/current"))? else {
        return Ok(None);
    };
    let Some(revision) = target
        .file_name()
        .and_then(|r| r.to_str())
        .filter(|r| is_component(r))
    else {
        return Ok(None);
    };
    let dir = format!("{SNAP_DIR}/{name}/{revision}");
    let Some(yaml) = fs.read(format!("{dir}/meta/snap.yaml"))? else {
        return Ok(None);
    };
    match confinement(&String::from_utf8_lossy(&yaml)).as_deref() {
        None | Some("strict") => {}
        Some(_) => return Ok(None),
    }
    let profile_path = format!("{MOUNT_DIR}/snap.{name}.fstab");
    let (profile, mounts) = match fs.read(&profile_path)? {
        Some(bytes) => (
            Some(profile_path),
            parse_profile(&String::from_utf8_lossy(&bytes), &dir),
        ),
        None => (None, Vec::new()),
    };
    Ok(Some(Snap {
        name: name.to_owned(),
        revision: revision.to_owned(),
        dir,
        profile,
        mounts,
    }))
}

/// Every judged snap, sorted by name.
pub fn judged(fs: &RootFs) -> Result<Vec<Snap>, FsError> {
    let mut out = Vec::new();
    for name in exported(fs)? {
        if let Some(snap) = read(fs, &name)? {
            out.push(snap);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempTree;

    const FIREFOX: &str = "/snap/firefox/8107";

    fn snap(mounts: &[(&str, &str)]) -> Snap {
        Snap {
            name: "firefox".into(),
            revision: "8107".into(),
            dir: FIREFOX.into(),
            profile: None,
            mounts: mounts
                .iter()
                .map(|(source, destination)| Mount {
                    source: (*source).into(),
                    destination: (*destination).into(),
                })
                .collect(),
        }
    }

    #[test]
    fn profiles_keep_only_bind_lines_into_the_revision() {
        let text = "\
# a comment
/snap/gtk-common-themes/1535/share/themes/Yaru /snap/firefox/8107/data-dir/themes/Yaru none bind,ro 0 0
/snap/a\\040b/1/x /snap/firefox/8107/data-dir/icons/My\\040Icons none ro,bind 0 0
/snap/gtk-common-themes/1535/share/themes/Other /snap/firefox/8000/data-dir/themes/Other none bind,ro 0 0
tmpfs /snap/firefox/8107/usr/share/themes tmpfs rw 0 0
/snap/x/1/y /snap/firefox/81070/z none bind,ro 0 0
/snap/x/1/y /snap/firefox/8107/rbound none rbind,ro 0 0
/snap/gnome-46-2404/153 /snap/firefox/8107/gnome-platform/ none bind,ro 0 0
";
        let mounts = parse_profile(text, FIREFOX);
        let pairs: Vec<(&str, &str)> = mounts
            .iter()
            .map(|m| (m.source.as_str(), m.destination.as_str()))
            .collect();
        assert_eq!(
            pairs,
            [
                (
                    "/snap/gtk-common-themes/1535/share/themes/Yaru",
                    "/snap/firefox/8107/data-dir/themes/Yaru"
                ),
                (
                    "/snap/a b/1/x",
                    "/snap/firefox/8107/data-dir/icons/My Icons"
                ),
                (
                    "/snap/gnome-46-2404/153",
                    "/snap/firefox/8107/gnome-platform"
                ),
            ]
        );
        assert_eq!(unescape("a\\011b\\134c\\9"), "a\tb\\c\\9");
    }

    #[test]
    fn the_longest_destination_decides() {
        let snap = snap(&[
            (
                "/snap/gnome-46-2404/153",
                "/snap/firefox/8107/gnome-platform",
            ),
            (
                "/srv/empty",
                "/snap/firefox/8107/gnome-platform/usr/share/themes/Nordic",
            ),
        ]);
        assert_eq!(
            snap.resolve("/snap/firefox/8107/gnome-platform/usr/share/themes/Yaru/gtk-3.0"),
            "/snap/gnome-46-2404/153/usr/share/themes/Yaru/gtk-3.0"
        );
        assert_eq!(
            snap.resolve("/snap/firefox/8107/gnome-platform/usr/share/themes/Nordic/gtk-3.0"),
            "/srv/empty/gtk-3.0"
        );
        assert_eq!(
            snap.resolve("/snap/firefox/8107/gnome-platformx/a"),
            "/snap/firefox/8107/gnome-platformx/a"
        );
        assert_eq!(
            snap.resolve("/snap/firefox/8107/share/themes"),
            "/snap/firefox/8107/share/themes"
        );
    }

    #[test]
    fn entries_include_children_mounted_onto_the_folder() {
        let tree = TempTree::new();
        tree.file("/snap/firefox/8107/data-dir/themes/Own/gtk-3.0/gtk.css", "")
            .dir("/snap/gtk-common-themes/1535/share/themes/Yaru/gtk-3.0");
        let fs = RootFs::new(tree.root()).unwrap();
        let snap = snap(&[(
            "/snap/gtk-common-themes/1535/share/themes/Yaru",
            "/snap/firefox/8107/data-dir/themes/Yaru",
        )]);
        let mut names = snap
            .entries(&fs, "/snap/firefox/8107/data-dir/themes")
            .unwrap();
        names.sort();
        assert_eq!(names, ["Own", "Yaru"]);
        assert!(
            snap.is_dir(&fs, "/snap/firefox/8107/data-dir/themes/Yaru/gtk-3.0")
                .unwrap()
        );
    }

    #[test]
    fn confinement_reads_the_top_level_key_only() {
        assert_eq!(
            confinement("name: a\nconfinement: strict\n").as_deref(),
            Some("strict")
        );
        assert_eq!(
            confinement("confinement: 'classic'\n").as_deref(),
            Some("classic")
        );
        assert_eq!(
            confinement("confinement: devmode # testing\n").as_deref(),
            Some("devmode")
        );
        assert_eq!(confinement("apps:\n  a:\n    confinement: classic\n"), None);
    }

    fn snap_tree() -> TempTree {
        let tree = TempTree::new();
        tree.file("/etc/os-release", "ID=ubuntu\n").file(
            "/var/lib/dpkg/status",
            "Package: snapd\nStatus: install ok installed\nArchitecture: amd64\nVersion: 2.70\n",
        );
        tree
    }

    #[test]
    fn exports_and_current_revisions_require_usable_names_and_files() {
        let tree = snap_tree();
        tree.file(&format!("{DESKTOP_DIR}/undelimited.desktop"), "")
            .dir(&format!("{DESKTOP_DIR}/dir_app.desktop"))
            .file(&format!("{DESKTOP_DIR}/._app.desktop"), "")
            .file(&format!("{DESKTOP_DIR}/pathless_app.desktop"), "")
            .link("/snap/pathless/current", "/");
        let fs = RootFs::new(tree.root()).unwrap();
        assert_eq!(exported(&fs).unwrap(), ["pathless"]);
        assert!(read(&fs, "../pathless").unwrap().is_none());
        assert!(read(&fs, "pathless").unwrap().is_none());
        assert_eq!(
            confinement("confinement: \"strict\"").as_deref(),
            Some("strict")
        );
    }

    fn install(tree: &TempTree, name: &str, yaml: &str) {
        tree.file(
            &format!("{DESKTOP_DIR}/{name}_{name}.desktop"),
            "[Desktop Entry]\nName=x\n",
        )
        .file(&format!("/snap/{name}/12/meta/snap.yaml"), yaml)
        .link(&format!("/snap/{name}/current"), "12");
    }

    #[test]
    fn discovery_needs_an_export_a_current_link_and_strict_confinement() {
        let tree = snap_tree();
        install(
            &tree,
            "strict-app",
            "name: strict-app\nconfinement: strict\n",
        );
        install(&tree, "plain", "name: plain\n");
        install(
            &tree,
            "classic-app",
            "name: classic-app\nconfinement: classic\n",
        );
        install(
            &tree,
            "devmode-app",
            "name: devmode-app\nconfinement: devmode\n",
        );
        tree.file(&format!("{DESKTOP_DIR}/plain_second.desktop"), "")
            .file(&format!("{DESKTOP_DIR}/nolink_nolink.desktop"), "")
            .file("/snap/nolink/3/meta/snap.yaml", "name: nolink\n")
            .file("/snap/noexport/3/meta/snap.yaml", "name: noexport\n")
            .link("/snap/noexport/current", "3")
            .file(&format!("{DESKTOP_DIR}/nometa_x.desktop"), "")
            .dir("/snap/nometa/4")
            .link("/snap/nometa/current", "4")
            .file(&format!("{DESKTOP_DIR}/README"), "");
        tree.file(
            "/var/lib/snapd/mount/snap.plain.fstab",
            "/snap/t/1/share/themes/A /snap/plain/12/data-dir/themes/A none bind,ro 0 0\n",
        );
        let fs = RootFs::new(tree.root()).unwrap();
        assert!(installed(&fs).unwrap());
        assert_eq!(
            exported(&fs).unwrap(),
            [
                "classic-app",
                "devmode-app",
                "nolink",
                "nometa",
                "plain",
                "strict-app"
            ]
        );
        let snaps = judged(&fs).unwrap();
        let names: Vec<&str> = snaps.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["plain", "strict-app"]);
        assert_eq!(snaps[0].dir, "/snap/plain/12");
        assert_eq!(
            snaps[0].profile.as_deref(),
            Some("/var/lib/snapd/mount/snap.plain.fstab")
        );
        assert_eq!(snaps[0].mounts.len(), 1);
        assert_eq!(snaps[1].profile, None);
    }

    #[test]
    fn the_gate_is_the_snapd_package() {
        let tree = TempTree::new();
        tree.file("/etc/os-release", "ID=debian\n").file(
            "/var/lib/dpkg/status",
            "Package: flatpak\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.16\n",
        );
        let fs = RootFs::new(tree.root()).unwrap();
        assert!(!installed(&fs).unwrap());
    }
}
