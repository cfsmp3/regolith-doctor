//! File access relative to the `--root` directory.
//!
//! Every check reads files through [`RootFs`]. Callers always use the
//! absolute path the file would have on the inspected system
//! (`/etc/os-release`); `RootFs` looks it up under the root directory. With
//! the default root `/` this is the live system; with a fixture tree or a
//! mounted image it is that tree.
//!
//! Lookups behave as if the process had `chroot`ed into the root:
//!
//! - A symbolic link with an absolute target restarts the lookup at the
//!   root; one with a relative target continues from the directory that
//!   holds the link. Links in the middle of a path resolve the same way.
//! - `..` in a link target never climbs above the root.
//! - Nothing outside the root is ever opened.
//! - A link that leads nowhere is an absent file. More than [`MAX_LINKS`]
//!   links in one lookup is an error ([`FsError::TooManyLinks`]).
//! - Only regular files are read. A FIFO, a socket, a device or a directory
//!   where a file is expected is passed over without being opened, as if it
//!   were absent, so a read does not block.
//! - A file larger than [`MAX_FILE_SIZE`] is an error
//!   ([`FsError::TooLarge`]) rather than being read into memory.
//!
//! These guarantees hold for a tree that does not change while it is read:
//! each path is examined one component at a time before the file is
//! opened, and a component swapped for a link in between is not noticed.
//!
//! Paths passed by callers must be absolute and must not contain `..`;
//! paths taken from configuration files (such as an apt `Signed-By` value)
//! go through [`RootFs::read_configured`], which clamps `..` at the root.

use std::ffi::OsString;
use std::fs::{self, Metadata};
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

/// Most symbolic links followed during one lookup, as on Linux.
pub const MAX_LINKS: usize = 40;

/// Largest file read, in bytes. Far above any file the checks read (dpkg's
/// status file on a large system is a few tens of MiB).
pub const MAX_FILE_SIZE: u64 = 256 * 1024 * 1024;

/// Errors from [`RootFs`].
#[derive(Debug, thiserror::Error)]
pub enum FsError {
    /// The root directory does not exist or is not a directory.
    #[error("root `{0}` is not a directory")]
    BadRoot(PathBuf),
    /// Callers must pass absolute paths.
    #[error("`{0}` is not an absolute path")]
    NotAbsolute(PathBuf),
    /// The path contains `..` or another component that could leave the root.
    #[error("`{0}` contains a component that is not allowed (`..` or a prefix)")]
    Forbidden(PathBuf),
    /// Resolving the path followed more than [`MAX_LINKS`] symbolic links.
    #[error("cannot read `{0}`: too many levels of symbolic links")]
    TooManyLinks(PathBuf),
    /// The file is larger than [`MAX_FILE_SIZE`].
    #[error("cannot read `{0}`: larger than {MAX_FILE_SIZE} bytes")]
    TooLarge(PathBuf),
    /// Reading failed for a reason other than the file being absent.
    #[error("cannot read `{path}`: {source}")]
    Io {
        /// The path as seen inside the root.
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: io::Error,
    },
}

/// What a path inside the root resolves to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    /// Nothing, or a link chain that ends nowhere.
    Missing,
    /// A regular file.
    File,
    /// A directory.
    Dir,
    /// Anything else: a FIFO, a socket or a device.
    Other,
}

/// What [`RootFs::stat`] found at a path, every link followed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stat {
    /// What the path is.
    pub kind: FileKind,
    /// Permission bits, set-id and sticky bits included.
    pub mode: u32,
    /// Last modification, when the filesystem records it.
    pub modified: Option<std::time::SystemTime>,
}

impl Stat {
    /// Whether this is a regular file somebody may execute.
    pub fn is_executable_file(&self) -> bool {
        self.kind == FileKind::File && self.mode & 0o111 != 0
    }
}

/// One directory entry as [`RootFs::entries`] lists it, the entry itself
/// not followed when it is a link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The entry's name.
    pub name: String,
    /// `st_mode`: the file type and the permission bits.
    pub mode: u32,
    /// The owner's id.
    pub uid: u32,
    /// The group's id.
    pub gid: u32,
    /// The size in bytes.
    pub size: u64,
    /// Last modification, in seconds since the Unix epoch.
    pub mtime: i64,
    /// Where a symbolic link points, as written in the link.
    pub target: Option<String>,
}

impl Entry {
    /// Whether the entry is a directory (not a link to one).
    pub fn is_dir(&self) -> bool {
        self.mode & 0o170_000 == 0o040_000
    }
}

/// Read-only view of a filesystem tree rooted at a directory.
#[derive(Debug, Clone)]
pub struct RootFs {
    root: PathBuf,
}

/// A path that resolved to something: where the lookup ended, as a path
/// inside the root and on the host, and the metadata found there.
struct Resolved {
    logical: PathBuf,
    host: PathBuf,
    meta: Metadata,
}

impl RootFs {
    /// Opens a root directory.
    pub fn new(root: impl Into<PathBuf>) -> Result<Self, FsError> {
        let root = root.into();
        if !root.is_dir() {
            return Err(FsError::BadRoot(root));
        }
        Ok(RootFs { root })
    }

    /// The root directory on the host.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Maps an absolute path inside the root to the host path, lexically:
    /// symbolic links are not resolved. Reads go through the methods below,
    /// which do resolve them.
    pub fn host_path(&self, path: impl AsRef<Path>) -> Result<PathBuf, FsError> {
        let path = path.as_ref();
        let parts = caller_parts(path)?;
        let mut host = self.root.clone();
        host.extend(parts);
        Ok(host)
    }

    /// What the path resolves to.
    pub fn kind(&self, path: impl AsRef<Path>) -> Result<FileKind, FsError> {
        let path = path.as_ref();
        let parts = caller_parts(path)?;
        Ok(kind_of(self.resolve(path, parts)?.as_ref()))
    }

    /// The numeric owner of the file or directory the path resolves to.
    pub fn owner_uid(&self, path: impl AsRef<Path>) -> Result<Option<u32>, FsError> {
        let path = path.as_ref();
        let parts = caller_parts(path)?;
        Ok(self
            .resolve(path, parts)?
            .map(|resolved| resolved.meta.uid()))
    }

    /// Whether something (of any kind) exists at the path.
    pub fn exists(&self, path: impl AsRef<Path>) -> Result<bool, FsError> {
        Ok(self.kind(path)? != FileKind::Missing)
    }

    /// What a path recorded in a package database resolves to, such as a
    /// file list entry or a conffile. Such a path that is not absolute or
    /// that contains a `..` component names no file and reads as missing.
    pub fn recorded_kind(&self, path: &str) -> Result<FileKind, FsError> {
        if path.starts_with('/') && !path.split('/').any(|c| c == "..") {
            self.kind(path)
        } else {
            Ok(FileKind::Missing)
        }
    }

    /// Reads a regular file. Returns `Ok(None)` when the path is absent,
    /// leads nowhere, or is not a regular file.
    pub fn read(&self, path: impl AsRef<Path>) -> Result<Option<Vec<u8>>, FsError> {
        let path = path.as_ref();
        let parts = caller_parts(path)?;
        let resolved = self.resolve(path, parts)?;
        read_resolved(path, resolved)
    }

    /// Opens a regular file for reading, for callers that stream it rather
    /// than read it whole. Returns `Ok(None)` like [`RootFs::read`].
    pub fn open(&self, path: impl AsRef<Path>) -> Result<Option<fs::File>, FsError> {
        let path = path.as_ref();
        let parts = caller_parts(path)?;
        let resolved = self.resolve(path, parts)?;
        open_resolved(path, resolved)
    }

    /// Where the path leads: the absolute path inside the root at which
    /// the lookup ends, after every link is followed. `None` when the path
    /// leads nowhere.
    pub fn canonical(&self, path: impl AsRef<Path>) -> Result<Option<PathBuf>, FsError> {
        let path = path.as_ref();
        let parts = caller_parts(path)?;
        Ok(self.resolve(path, parts)?.map(|r| r.logical))
    }

    /// Whether anything, a dangling link included, exists at the path
    /// itself. Links in the directories leading to it are followed; a link
    /// in the last component is not.
    pub fn entry_exists(&self, path: impl AsRef<Path>) -> Result<bool, FsError> {
        let path = path.as_ref();
        let mut parts = caller_parts(path)?;
        let Some(name) = parts.pop() else {
            return Ok(true);
        };
        let Some(parent) = self.resolve(path, parts)? else {
            return Ok(false);
        };
        if !parent.meta.is_dir() {
            return Ok(false);
        }
        match fs::symlink_metadata(parent.host.join(name)) {
            Ok(_) => Ok(true),
            Err(e) if is_absent(&e) => Ok(false),
            Err(source) => Err(FsError::Io {
                path: path.to_owned(),
                source,
            }),
        }
    }

    /// What the path resolves to, with its permission bits and
    /// modification time. `None` when the path leads nowhere.
    pub fn stat(&self, path: impl AsRef<Path>) -> Result<Option<Stat>, FsError> {
        Ok(self.stat_with_owner(path)?.map(|(stat, _, _)| stat))
    }

    /// The followed file's stat, numeric owner and numeric group.
    pub fn stat_with_owner(
        &self,
        path: impl AsRef<Path>,
    ) -> Result<Option<(Stat, u32, u32)>, FsError> {
        let path = path.as_ref();
        let parts = caller_parts(path)?;
        Ok(self.resolve(path, parts)?.map(|r| {
            let stat = Stat {
                kind: kind_of(Some(&r)),
                mode: r.meta.permissions().mode() & 0o7777,
                modified: r.meta.modified().ok(),
            };
            (stat, r.meta.uid(), r.meta.gid())
        }))
    }

    /// Whether the path itself is a symbolic link. Links in the
    /// directories leading to it are followed; the last component is not.
    pub fn is_link(&self, path: impl AsRef<Path>) -> Result<bool, FsError> {
        let path = path.as_ref();
        let mut parts = caller_parts(path)?;
        let Some(name) = parts.pop() else {
            return Ok(false);
        };
        let Some(parent) = self.resolve(path, parts)? else {
            return Ok(false);
        };
        if !parent.meta.is_dir() {
            return Ok(false);
        }
        match fs::symlink_metadata(parent.host.join(name)) {
            Ok(meta) => Ok(meta.file_type().is_symlink()),
            Err(e) if is_absent(&e) => Ok(false),
            Err(source) => Err(FsError::Io {
                path: path.to_owned(),
                source,
            }),
        }
    }

    /// The target of the symbolic link at the path, exactly as stored, or
    /// `None` when the path is not a link. Links in the directories leading
    /// to it are followed; the last component is not.
    pub fn link_target(&self, path: impl AsRef<Path>) -> Result<Option<PathBuf>, FsError> {
        let path = path.as_ref();
        let mut parts = caller_parts(path)?;
        let Some(name) = parts.pop() else {
            return Ok(None);
        };
        let Some(parent) = self.resolve(path, parts)? else {
            return Ok(None);
        };
        if !parent.meta.is_dir() {
            return Ok(None);
        }
        match fs::read_link(parent.host.join(name)) {
            Ok(target) => Ok(Some(target)),
            Err(e) if is_absent(&e) || e.kind() == io::ErrorKind::InvalidInput => Ok(None),
            Err(source) => Err(FsError::Io {
                path: path.to_owned(),
                source,
            }),
        }
    }

    /// Reads a text file like [`RootFs::read`]. Invalid UTF-8 is replaced
    /// rather than rejected, because config files in the wild are not always
    /// clean.
    pub fn read_to_string(&self, path: impl AsRef<Path>) -> Result<Option<String>, FsError> {
        Ok(self.read(path)?.map(|bytes| {
            String::from_utf8(bytes)
                .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
        }))
    }

    /// Reads a file whose path comes from configuration rather than from
    /// code, such as an apt `Signed-By` value. `..` is clamped at the root
    /// instead of being rejected, and a path that is not absolute is treated
    /// as absent.
    pub fn read_configured(&self, path: &str) -> Result<Option<Vec<u8>>, FsError> {
        let logical = Path::new(path);
        read_resolved(logical, self.resolve_configured(logical)?)
    }

    /// Tests a configured path for existence, following links inside the root.
    pub fn exists_configured(&self, path: &str) -> Result<bool, FsError> {
        Ok(self.resolve_configured(Path::new(path))?.is_some())
    }

    fn resolve_configured(&self, logical: &Path) -> Result<Option<Resolved>, FsError> {
        if !logical.has_root() {
            return Ok(None);
        }
        let parts = logical
            .components()
            .filter_map(|c| match c {
                Component::Normal(part) => Some(part.to_owned()),
                Component::ParentDir => Some(OsString::from("..")),
                Component::RootDir | Component::CurDir | Component::Prefix(_) => None,
            })
            .collect();
        self.resolve(logical, parts)
    }

    /// Names of the entries of a directory, sorted bytewise so that output
    /// never depends on the order entries were created in. An absent path
    /// or one that is not a directory gives an empty list. Names that are
    /// not valid UTF-8 are left out.
    pub fn read_dir(&self, path: impl AsRef<Path>) -> Result<Vec<String>, FsError> {
        Ok(self
            .read_dir_names(path)?
            .into_iter()
            .filter_map(|name| name.into_string().ok())
            .collect())
    }

    /// Directory names in byte order, including names that are not UTF-8.
    pub fn read_dir_names(
        &self,
        path: impl AsRef<Path>,
    ) -> Result<Vec<std::ffi::OsString>, FsError> {
        let path = path.as_ref();
        let parts = caller_parts(path)?;
        let Some(resolved) = self.resolve(path, parts)? else {
            return Ok(Vec::new());
        };
        if !resolved.meta.is_dir() {
            return Ok(Vec::new());
        }
        let io_error = |source| FsError::Io {
            path: path.to_owned(),
            source,
        };
        let mut names = Vec::new();
        for entry in fs::read_dir(&resolved.host).map_err(io_error)? {
            names.push(entry.map_err(io_error)?.file_name());
        }
        names.sort_unstable();
        Ok(names)
    }

    /// The entries of a directory, each as `lstat` sees it: links on the
    /// way to the directory are followed, an entry that is a link is not.
    /// Sorted bytewise by name; names that are not valid UTF-8 are left
    /// out. `None` when the path leads to no directory.
    pub fn entries(&self, path: impl AsRef<Path>) -> Result<Option<Vec<Entry>>, FsError> {
        let path = path.as_ref();
        let parts = caller_parts(path)?;
        let Some(resolved) = self.resolve(path, parts)? else {
            return Ok(None);
        };
        if !resolved.meta.is_dir() {
            return Ok(None);
        }
        let io_error = |source| FsError::Io {
            path: path.to_owned(),
            source,
        };
        let mut entries = Vec::new();
        for entry in fs::read_dir(&resolved.host).map_err(io_error)? {
            let Ok(name) = entry.map_err(io_error)?.file_name().into_string() else {
                continue;
            };
            let host = resolved.host.join(&name);
            let meta = fs::symlink_metadata(&host).map_err(io_error)?;
            let target = if meta.file_type().is_symlink() {
                Some(
                    fs::read_link(&host)
                        .map_err(io_error)?
                        .to_string_lossy()
                        .into_owned(),
                )
            } else {
                None
            };
            entries.push(Entry {
                name,
                mode: meta.mode(),
                uid: meta.uid(),
                gid: meta.gid(),
                size: meta.size(),
                mtime: meta.mtime(),
                target,
            });
        }
        entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        Ok(Some(entries))
    }

    /// Resolves `parts` (the components of `logical`, possibly with `..`)
    /// like a lookup inside a chroot. `None` means the path leads nowhere.
    fn resolve(&self, logical: &Path, parts: Vec<OsString>) -> Result<Option<Resolved>, FsError> {
        let io_error = |source| FsError::Io {
            path: logical.to_owned(),
            source,
        };
        // Components still to walk, last one on top.
        let mut pending: Vec<OsString> = parts.into_iter().rev().collect();
        // Directories already resolved, all real directories under the root.
        let mut current: Vec<OsString> = Vec::new();
        let mut last: Option<Metadata> = None;
        let mut links = 0;
        // Every source of components (caller paths, configured paths and
        // link targets) leaves out empty and `.` components.
        while let Some(part) = pending.pop() {
            if part == ".." {
                current.pop();
                last = None;
                continue;
            }
            let mut host = self.root.clone();
            host.extend(&current);
            host.push(&part);
            let meta = match fs::symlink_metadata(&host) {
                Ok(meta) => meta,
                Err(e) if is_absent(&e) => return Ok(None),
                Err(e) => return Err(io_error(e)),
            };
            if meta.file_type().is_symlink() {
                links += 1;
                if links > MAX_LINKS {
                    return Err(FsError::TooManyLinks(logical.to_owned()));
                }
                let target = match fs::read_link(&host) {
                    Ok(target) => target,
                    Err(e) if is_absent(&e) => return Ok(None),
                    Err(e) => return Err(io_error(e)),
                };
                if target.as_os_str().is_empty() {
                    return Ok(None);
                }
                if target.has_root() {
                    current.clear();
                }
                for component in target.components().rev() {
                    match component {
                        Component::Normal(name) => pending.push(name.to_owned()),
                        Component::ParentDir => pending.push(OsString::from("..")),
                        Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
                    }
                }
                last = None;
                continue;
            }
            if !meta.is_dir() && !pending.is_empty() {
                // A file used as a directory: ENOTDIR, which counts as absent.
                return Ok(None);
            }
            current.push(part);
            last = Some(meta);
        }
        let mut host = self.root.clone();
        host.extend(&current);
        let mut in_root = PathBuf::from("/");
        in_root.extend(&current);
        let meta = match last {
            Some(meta) => meta,
            None => match fs::symlink_metadata(&host) {
                Ok(meta) => meta,
                Err(e) if is_absent(&e) => return Ok(None),
                Err(e) => return Err(io_error(e)),
            },
        };
        Ok(Some(Resolved {
            logical: in_root,
            host,
            meta,
        }))
    }
}

/// Checks a path given by code and splits it into its components.
fn caller_parts(path: &Path) -> Result<Vec<OsString>, FsError> {
    if !path.is_absolute() {
        return Err(FsError::NotAbsolute(path.to_owned()));
    }
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(part) => parts.push(part.to_owned()),
            Component::ParentDir | Component::Prefix(_) => {
                return Err(FsError::Forbidden(path.to_owned()));
            }
        }
    }
    Ok(parts)
}

fn kind_of(resolved: Option<&Resolved>) -> FileKind {
    match resolved {
        None => FileKind::Missing,
        Some(r) if r.meta.is_file() => FileKind::File,
        Some(r) if r.meta.is_dir() => FileKind::Dir,
        Some(_) => FileKind::Other,
    }
}

fn open_resolved(logical: &Path, resolved: Option<Resolved>) -> Result<Option<fs::File>, FsError> {
    let Some(resolved) = resolved else {
        return Ok(None);
    };
    if !resolved.meta.is_file() {
        return Ok(None);
    }
    let io_error = |source| FsError::Io {
        path: logical.to_owned(),
        source,
    };
    let file = match fs::File::open(&resolved.host) {
        Ok(file) => file,
        Err(e) if is_absent(&e) => return Ok(None),
        Err(e) => return Err(io_error(e)),
    };
    // The entry may have been swapped since it was examined; never read
    // anything but a regular file.
    if !file.metadata().map_err(io_error)?.is_file() {
        return Ok(None);
    }
    Ok(Some(file))
}

fn read_resolved(logical: &Path, resolved: Option<Resolved>) -> Result<Option<Vec<u8>>, FsError> {
    let Some(file) = open_resolved(logical, resolved)? else {
        return Ok(None);
    };
    let io_error = |source| FsError::Io {
        path: logical.to_owned(),
        source,
    };
    let mut bytes = Vec::new();
    file.take(MAX_FILE_SIZE + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.len() as u64 > MAX_FILE_SIZE {
        return Err(FsError::TooLarge(logical.to_owned()));
    }
    Ok(Some(bytes))
}

fn is_absent(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempTree;

    fn fixture_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/env-001/ubuntu-noble")
    }

    #[test]
    fn maps_absolute_paths_under_the_root() {
        let fs = RootFs::new(fixture_root()).unwrap();
        assert_eq!(
            fs.host_path("/etc/os-release").unwrap(),
            fixture_root().join("etc/os-release")
        );
        assert!(fs.read_to_string("/etc/os-release").unwrap().is_some());
        assert!(fs.exists("/etc").unwrap());
    }

    #[test]
    fn missing_files_are_none_not_errors() {
        let fs = RootFs::new(fixture_root()).unwrap();
        assert_eq!(fs.read_to_string("/etc/does-not-exist").unwrap(), None);
        assert_eq!(fs.read_to_string("/etc/os-release/child").unwrap(), None);
        assert!(!fs.exists("/nope").unwrap());
    }

    #[test]
    fn rejects_relative_and_escaping_paths() {
        let fs = RootFs::new(fixture_root()).unwrap();
        assert!(matches!(
            fs.read_to_string("etc/os-release"),
            Err(FsError::NotAbsolute(_))
        ));
        assert!(matches!(
            fs.read_to_string("/etc/../../outside"),
            Err(FsError::Forbidden(_))
        ));
    }

    #[test]
    fn root_must_be_a_directory() {
        assert!(matches!(
            RootFs::new(fixture_root().join("etc/os-release")),
            Err(FsError::BadRoot(_))
        ));
    }

    #[test]
    fn absolute_links_restart_at_the_root() {
        let tree = TempTree::new();
        tree.file("root/usr/lib/os-release", "ID=inside\n");
        tree.file("usr/lib/os-release", "ID=outside\n");
        tree.link("root/etc/os-release", "/usr/lib/os-release");
        let fs = RootFs::new(tree.path("root")).unwrap();
        assert_eq!(
            fs.read_to_string("/etc/os-release").unwrap().as_deref(),
            Some("ID=inside\n")
        );
    }

    #[test]
    fn relative_links_start_in_the_link_directory_and_clamp_dotdot() {
        let tree = TempTree::new();
        tree.file("root/usr/lib/os-release", "ID=inside\n");
        tree.file("secret", "outside\n");
        tree.link("root/etc/os-release", "../usr/lib/os-release");
        tree.link("root/etc/escape", "../../../../secret");
        tree.link("root/etc/up", "../../../../usr/lib/os-release");
        let fs = RootFs::new(tree.path("root")).unwrap();
        assert_eq!(
            fs.read_to_string("/etc/os-release").unwrap().as_deref(),
            Some("ID=inside\n")
        );
        assert_eq!(fs.read_to_string("/etc/escape").unwrap(), None);
        assert_eq!(
            fs.read_to_string("/etc/up").unwrap().as_deref(),
            Some("ID=inside\n")
        );
    }

    #[test]
    fn links_inside_directory_paths_resolve_in_the_root() {
        let tree = TempTree::new();
        tree.file("root/srv/apt/sources.list.d/a.list", "deb x y z\n");
        tree.file("outside/sources.list.d/a.list", "bait\n");
        tree.link("root/etc/apt", "/srv/apt");
        tree.link("root/etc/bait", tree.path("outside").to_str().unwrap());
        let fs = RootFs::new(tree.path("root")).unwrap();
        assert_eq!(fs.read_dir("/etc/apt/sources.list.d").unwrap(), ["a.list"]);
        assert!(fs.read("/etc/apt/sources.list.d/a.list").unwrap().is_some());
        assert_eq!(fs.read("/etc/bait/sources.list.d/a.list").unwrap(), None);
    }

    #[test]
    fn dangling_links_are_absent_and_loops_are_errors() {
        let tree = TempTree::new();
        tree.dir("root/etc");
        tree.link("root/etc/dangling", "/nowhere");
        tree.link("root/etc/a", "b");
        tree.link("root/etc/b", "a");
        let fs = RootFs::new(tree.path("root")).unwrap();
        assert_eq!(fs.read("/etc/dangling").unwrap(), None);
        assert!(!fs.exists("/etc/dangling").unwrap());
        assert!(matches!(
            fs.read("/etc/a"),
            Err(FsError::TooManyLinks(p)) if p == Path::new("/etc/a")
        ));
    }

    #[test]
    fn forty_links_are_followed_and_forty_one_are_not() {
        let tree = TempTree::new();
        tree.file("root/target", "ok");
        for i in 0..41 {
            let next = if i == 0 {
                "/target".to_owned()
            } else {
                format!("l{}", i - 1)
            };
            tree.link(&format!("root/l{i}"), &next);
        }
        let fs = RootFs::new(tree.path("root")).unwrap();
        assert_eq!(fs.read("/l39").unwrap().as_deref(), Some(&b"ok"[..]));
        assert!(matches!(fs.read("/l40"), Err(FsError::TooManyLinks(_))));
    }

    #[test]
    fn non_regular_files_are_passed_over() {
        let tree = TempTree::new();
        tree.dir("root/etc/os-release");
        tree.socket("root/etc/socket");
        let fs = RootFs::new(tree.path("root")).unwrap();
        assert_eq!(fs.read("/etc/os-release").unwrap(), None);
        assert_eq!(fs.kind("/etc/os-release").unwrap(), FileKind::Dir);
        assert_eq!(fs.read("/etc/socket").unwrap(), None);
        assert_eq!(fs.kind("/etc/socket").unwrap(), FileKind::Other);
    }

    #[test]
    fn canonical_paths_and_entries_without_following_the_last_link() {
        let tree = TempTree::new();
        tree.file("root/usr/bin/ptyxis", "");
        tree.link("root/bin", "usr/bin");
        tree.link("root/etc/alternatives/x-terminal-emulator", "/bin/ptyxis");
        tree.link("root/etc/alternatives/dangling", "/usr/bin/gone");
        let fs = RootFs::new(tree.path("root")).unwrap();
        assert_eq!(
            fs.canonical("/etc/alternatives/x-terminal-emulator")
                .unwrap(),
            Some(PathBuf::from("/usr/bin/ptyxis"))
        );
        assert_eq!(fs.canonical("/").unwrap(), Some(PathBuf::from("/")));
        assert_eq!(fs.canonical("/etc/alternatives/dangling").unwrap(), None);
        assert!(fs.entry_exists("/etc/alternatives/dangling").unwrap());
        assert!(!fs.entry_exists("/etc/alternatives/none").unwrap());
        assert!(!fs.entry_exists("/usr/bin/ptyxis/child").unwrap());
        assert!(fs.open("/bin/ptyxis").unwrap().is_some());
        assert!(fs.open("/usr/bin").unwrap().is_none());
    }

    #[test]
    fn configured_paths_clamp_dotdot_and_need_a_leading_slash() {
        let tree = TempTree::new();
        tree.file("root/usr/share/keyrings/k.gpg", "key");
        tree.file("k.gpg", "bait");
        let fs = RootFs::new(tree.path("root")).unwrap();
        assert_eq!(
            fs.read_configured("/../../usr/share/keyrings/k.gpg")
                .unwrap()
                .as_deref(),
            Some(&b"key"[..])
        );
        assert_eq!(fs.read_configured("/../../../k.gpg").unwrap(), None);
        assert_eq!(
            fs.read_configured("usr/share/keyrings/k.gpg").unwrap(),
            None
        );
    }

    #[test]
    fn stat_follows_links_and_is_link_does_not() {
        use std::os::unix::fs::PermissionsExt;
        let tree = TempTree::new();
        tree.file("root/usr/bin/tool", "#!/bin/sh\n");
        std::fs::set_permissions(
            tree.path("root/usr/bin/tool"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        tree.file("root/etc/plain", "");
        tree.link("root/bin", "usr/bin");
        tree.link("root/etc/gone", "/nowhere");
        let fs = RootFs::new(tree.path("root")).unwrap();
        let tool = fs.stat("/bin/tool").unwrap().unwrap();
        assert!(tool.is_executable_file());
        assert_eq!(tool.mode, 0o755);
        assert!(tool.modified.is_some());
        assert!(!fs.stat("/etc/plain").unwrap().unwrap().is_executable_file());
        assert_eq!(fs.stat("/etc/gone").unwrap(), None);
        assert!(fs.is_link("/bin").unwrap());
        assert!(fs.is_link("/etc/gone").unwrap());
        assert!(!fs.is_link("/bin/tool").unwrap());
        assert!(!fs.is_link("/missing/x").unwrap());
    }

    #[test]
    fn owner_uid_reads_files_and_directories_through_rooted_links() {
        let tree = TempTree::new();
        tree.file("root/desktop/settings", "");
        tree.link("root/current", "/desktop/settings");
        let fs = RootFs::new(tree.path("root")).unwrap();
        for path in ["/desktop", "/desktop/settings"] {
            let metadata = std::fs::metadata(tree.path(&format!("root{path}"))).unwrap();
            assert_eq!(fs.owner_uid(path).unwrap(), Some(metadata.uid()));
        }
        assert_eq!(
            fs.owner_uid("/current").unwrap(),
            fs.owner_uid("/desktop/settings").unwrap()
        );
        assert_eq!(fs.owner_uid("/desktop/missing").unwrap(), None);
    }

    #[test]
    fn stat_with_owner_returns_the_link_targets_identity() {
        let tree = TempTree::new();
        tree.dir("/srv/media/clips")
            .link("/srv/user/Clips", "/srv/media/clips");
        let fs = RootFs::new(tree.root()).unwrap();
        let target = tree.path("/srv/media/clips").metadata().unwrap();
        let (stat, uid, gid) = fs.stat_with_owner("/srv/user/Clips").unwrap().unwrap();
        assert_eq!((uid, gid), (target.uid(), target.gid()));
        assert_eq!(stat.kind, FileKind::Dir);
        assert_eq!(stat.mode, target.mode() & 0o7777);
    }

    #[test]
    fn directory_listing_is_sorted() {
        let tree = TempTree::new();
        for name in ["b", "a", "C", "a.list"] {
            tree.file(&format!("root/d/{name}"), "");
        }
        let fs = RootFs::new(tree.path("root")).unwrap();
        assert_eq!(fs.read_dir("/d").unwrap(), ["C", "a", "a.list", "b"]);
        assert!(fs.read_dir("/missing").unwrap().is_empty());
        assert!(fs.read_dir("/d/a").unwrap().is_empty());
    }

    #[test]
    fn directory_names_keep_names_that_are_not_utf8() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let tree = TempTree::new();
        tree.file("root/d/ok", "");
        std::fs::write(tree.path("root/d").join(OsStr::from_bytes(b"bad\xff")), b"").unwrap();
        let fs = RootFs::new(tree.path("root")).unwrap();
        assert_eq!(
            fs.read_dir_names("/d").unwrap(),
            [
                OsStr::from_bytes(b"bad\xff").to_os_string(),
                OsStr::new("ok").to_os_string(),
            ]
        );
        assert_eq!(fs.read_dir("/d").unwrap(), ["ok"]);
    }

    #[test]
    fn entries_are_not_followed() {
        let tree = TempTree::new();
        tree.file("root/real/b.conf", "12345");
        tree.dir("root/real/sub");
        tree.link("root/real/a-link", "../elsewhere");
        tree.link("root/via", "/real");
        let fs = RootFs::new(tree.path("root")).unwrap();
        let entries = fs.entries("/via").unwrap().unwrap();
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["a-link", "b.conf", "sub"]);
        assert_eq!(entries[0].target.as_deref(), Some("../elsewhere"));
        assert_eq!(entries[0].mode & 0o170_000, 0o120_000);
        assert_eq!(entries[1].size, 5);
        assert_eq!(entries[1].target, None);
        assert!(entries[2].is_dir() && !entries[0].is_dir());
        assert_eq!(fs.entries("/missing").unwrap(), None);
        assert_eq!(fs.entries("/real/b.conf").unwrap(), None);
    }

    #[test]
    fn the_last_component_of_a_path_that_leads_nowhere() {
        let tree = TempTree::new();
        tree.file("root/etc/plain", "");
        tree.link("root/etc/link", "plain");
        let fs = RootFs::new(tree.path("root")).unwrap();
        // The root itself exists and is no link.
        assert!(fs.entry_exists("/").unwrap());
        assert!(!fs.is_link("/").unwrap());
        assert_eq!(fs.link_target("/").unwrap(), None);
        // A missing directory or a file on the way.
        for path in ["/missing/x", "/etc/plain/x"] {
            assert!(!fs.entry_exists(path).unwrap(), "{path}");
            assert!(!fs.is_link(path).unwrap(), "{path}");
            assert_eq!(fs.link_target(path).unwrap(), None, "{path}");
        }
        assert_eq!(
            fs.link_target("/etc/link").unwrap(),
            Some(PathBuf::from("plain"))
        );
        assert_eq!(fs.link_target("/etc/plain").unwrap(), None);
        assert_eq!(fs.link_target("/etc/none").unwrap(), None);
    }

    #[test]
    fn a_directory_the_user_may_not_search_or_read_is_an_error() {
        let tree = TempTree::new();
        tree.file("root/locked/f", "x").link("root/locked/l", "f");
        let fs = RootFs::new(tree.path("root")).unwrap();
        let locked = tree.path("root/locked");
        let set = |mode| std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(mode));
        // Readable but not searchable: the names are there, what they are
        // is not.
        set(0o600).unwrap();
        let denied = |r: Result<bool, FsError>| matches!(r, Err(FsError::Io { source, .. }) if source.kind() == io::ErrorKind::PermissionDenied);
        // The tests run as an unprivileged user, as CI does.
        assert!(denied(fs.entry_exists("/locked/f")));
        assert!(denied(fs.is_link("/locked/l")));
        assert!(matches!(
            fs.link_target("/locked/l"),
            Err(FsError::Io { .. })
        ));
        // Searchable but not readable: the listing fails.
        set(0o300).unwrap();
        assert!(matches!(fs.read_dir("/locked"), Err(FsError::Io { .. })));
        assert!(matches!(fs.entries("/locked"), Err(FsError::Io { .. })));
        set(0o755).unwrap();
    }

    #[test]
    fn names_that_are_not_utf8_are_left_out_and_text_is_repaired() {
        use std::os::unix::ffi::OsStrExt;
        let tree = TempTree::new();
        tree.file("root/d/ok", b"caf\xc3\xa9 \xff\n");
        std::fs::write(
            tree.path("root/d")
                .join(std::ffi::OsStr::from_bytes(b"bad\xff")),
            "",
        )
        .unwrap();
        let fs = RootFs::new(tree.path("root")).unwrap();
        assert_eq!(fs.read_dir("/d").unwrap(), ["ok"]);
        let names: Vec<String> = fs
            .entries("/d")
            .unwrap()
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect();
        assert_eq!(names, ["ok"]);
        assert_eq!(
            fs.read_to_string("/d/ok").unwrap().as_deref(),
            Some("caf\u{e9} \u{fffd}\n")
        );
    }

    #[test]
    fn a_file_that_fails_to_read_or_is_too_large_is_an_error() {
        // The kernel's own memory file is a regular file whose first read
        // fails: nothing is mapped at address 0.
        let fs = RootFs::new("/").unwrap();
        assert!(matches!(
            fs.read("/proc/self/mem"),
            Err(FsError::Io { path, .. }) if path == Path::new("/proc/self/mem")
        ));
        let tree = TempTree::new();
        tree.file("root/big", "");
        let big = std::fs::OpenOptions::new()
            .write(true)
            .open(tree.path("root/big"))
            .unwrap();
        big.set_len(MAX_FILE_SIZE + 1).unwrap();
        let fs = RootFs::new(tree.path("root")).unwrap();
        assert!(matches!(
            fs.read("/big"),
            Err(FsError::TooLarge(path)) if path == Path::new("/big")
        ));
    }
}
