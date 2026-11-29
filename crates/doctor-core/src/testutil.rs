//! Throw-away directory trees for tests, here and (with the `testing`
//! feature) in the crates that depend on this one.

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// A temporary directory removed on drop.
#[derive(Debug)]
pub struct TempTree {
    dir: PathBuf,
}

impl TempTree {
    /// A new, empty directory.
    ///
    /// # Panics
    ///
    /// When the directory cannot be created.
    pub fn new() -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "regolith-doctor-test-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        // A leftover from an earlier process with the same id.
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        TempTree { dir }
    }

    /// The directory on the host.
    pub fn root(&self) -> &Path {
        &self.dir
    }

    /// Host path of a path in the tree. A leading `/` is allowed, so paths
    /// can be written as they appear on the inspected system.
    pub fn path(&self, rel: &str) -> PathBuf {
        self.dir.join(rel.trim_start_matches('/'))
    }

    fn parent(&self, rel: &str) -> PathBuf {
        let path = self.path(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        path
    }

    /// Writes a file, creating parent directories.
    pub fn file(&self, rel: &str, contents: impl AsRef<[u8]>) -> &Self {
        std::fs::write(self.parent(rel), contents).unwrap();
        self
    }

    /// Creates a directory and its parents.
    pub fn dir(&self, rel: &str) -> &Self {
        std::fs::create_dir_all(self.path(rel)).unwrap();
        self
    }

    /// Creates a symbolic link to `target`.
    pub fn link(&self, rel: &str, target: impl AsRef<Path>) -> &Self {
        symlink(target, self.parent(rel)).unwrap();
        self
    }

    /// Creates a Unix socket, a file that is neither regular nor a directory.
    pub fn socket(&self, rel: &str) -> &Self {
        std::os::unix::net::UnixListener::bind(self.parent(rel)).unwrap();
        self
    }
}

impl Default for TempTree {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for TempTree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
