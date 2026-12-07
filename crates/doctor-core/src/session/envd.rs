//! systemd's `environment.d` generator, as
//! `30-systemd-environment-d-generator` applies it.
//!
//! - Files come from `~/.config/environment.d`, `/etc/environment.d`,
//!   `/run/environment.d`, `/usr/local/lib/environment.d` and
//!   `/usr/lib/environment.d`, in that priority order. A name counts when
//!   it ends in `.conf` and does not start with a dot, and the entry is
//!   not a directory: a link of any kind takes the name, even one that
//!   leads nowhere or to `/dev/null`. The highest-priority directory's
//!   entry of a name hides the others; every remaining file applies in one
//!   sort by name, bytewise.
//! - A file is read as [`envfile`] describes. An assignment with no value
//!   is dropped (the earlier value survives), and so is one whose name is
//!   not valid. The value is expanded against the assignments so far,
//!   then the starting set; it is assigned even when it expands to
//!   nothing.
//! - A value that is not valid UTF-8 after expansion makes the generator
//!   fail (systemd 259 aborts on it), and then no variable from
//!   `environment.d` reaches the user manager.
//! - A file that cannot be read, or that holds a NUL byte, is passed over.

use std::collections::BTreeMap;

use super::envfile::{self, is_valid_name};
use crate::rootfs::{FileKind, FsError, RootFs};

/// The system directories, after the user's own, in priority order.
pub const SYSTEM_DIRS: [&str; 4] = [
    "/etc/environment.d",
    "/run/environment.d",
    "/usr/local/lib/environment.d",
    "/usr/lib/environment.d",
];

/// One file the generator reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    /// The entry in its directory.
    pub path: String,
    /// Where it leads, links followed; `None` when it leads nowhere.
    pub target: Option<String>,
}

impl File {
    /// The path origins name: the file a link leads to, or the entry.
    pub fn source(&self) -> &str {
        self.target.as_deref().unwrap_or(&self.path)
    }
}

/// One assignment the generator met.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// The variable.
    pub name: String,
    /// The value after expansion; `None` when the assignment was dropped
    /// (no value, or an invalid name).
    pub value: Option<String>,
    /// The file, as [`File::source`] names it.
    pub path: String,
    /// The entry the generator found it through.
    pub entry: String,
    /// The line the assignment starts on.
    pub line: u32,
    /// Whether the value refers to the variable's own earlier value.
    pub extends: bool,
    /// The assignment as the lexer read it.
    pub raw: envfile::Assignment,
}

/// What the generator computes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outcome {
    /// The files read, in the order they applied.
    pub files: Vec<File>,
    /// Every assignment met, in order.
    pub steps: Vec<Step>,
    /// The variables it hands to the user manager: each with the indices
    /// into `steps` of the assignments that built its value, oldest first.
    pub vars: BTreeMap<String, (String, Vec<usize>)>,
    /// The file and line of a value that made the generator fail; `vars`
    /// is empty then.
    pub failed: Option<(String, u32)>,
}

/// Runs the generator over the tree. `home` is the user's home (its
/// directory is skipped without one); `start` is the user manager's own
/// environment, which expansions fall back to.
pub fn generate(
    fs: &RootFs,
    home: Option<&str>,
    start: &BTreeMap<String, String>,
) -> Result<Outcome, FsError> {
    let mut dirs: Vec<String> = Vec::new();
    if let Some(home) = home {
        dirs.push(super::join(home, ".config/environment.d"));
    }
    dirs.extend(SYSTEM_DIRS.iter().map(|d| (*d).to_owned()));

    let mut by_name: BTreeMap<String, String> = BTreeMap::new();
    for dir in &dirs {
        for name in fs.read_dir(dir)? {
            if !name.ends_with(".conf") || name.starts_with('.') || by_name.contains_key(&name) {
                continue;
            }
            let path = super::join(dir, &name);
            let takes_name = fs.is_link(&path)? || fs.kind(&path)? != FileKind::Dir;
            if takes_name {
                by_name.insert(name, path);
            }
        }
    }

    let mut out = Outcome::default();
    let mut current: Vec<(String, Vec<u8>, Vec<usize>)> = Vec::new();
    for path in by_name.into_values() {
        let target = fs
            .canonical(&path)?
            .and_then(|p| p.to_str().map(str::to_owned))
            .filter(|t| t != &path);
        let file = File { path, target };
        let bytes = match fs.read(file.source()) {
            // systemd refuses to read a file holding a NUL byte.
            Ok(Some(bytes)) if bytes.contains(&0) => {
                out.files.push(file);
                continue;
            }
            Ok(Some(bytes)) => bytes,
            Ok(None) | Err(FsError::Io { .. }) => {
                out.files.push(file);
                continue;
            }
            Err(e) => return Err(e),
        };
        for raw in envfile::parse(&bytes) {
            let name = raw.name_str();
            let mut step = Step {
                name: name.clone(),
                value: None,
                path: file.source().to_owned(),
                entry: file.path.clone(),
                line: raw.line,
                extends: false,
                raw: raw.clone(),
            };
            let (Some(value), true) = (raw.value.as_ref(), is_valid_name(&raw.name)) else {
                out.steps.push(step);
                continue;
            };
            let lookup = |key: &[u8]| -> Option<Vec<u8>> {
                current
                    .iter()
                    .find(|(n, _, _)| n.as_bytes() == key)
                    .map(|(_, v, _)| v.clone())
                    .or_else(|| {
                        std::str::from_utf8(key)
                            .ok()
                            .and_then(|k| start.get(k))
                            .map(|v| v.as_bytes().to_vec())
                    })
            };
            let expanded = envfile::expand(value, &lookup);
            let Ok(text) = String::from_utf8(expanded.value.clone()) else {
                out.failed = Some((file.source().to_owned(), raw.line));
                out.vars.clear();
                return Ok(out);
            };
            step.extends = expanded.refs.iter().any(|r| r == name.as_bytes());
            step.value = Some(text);
            let index = out.steps.len();
            out.steps.push(step);
            match current.iter().position(|(n, _, _)| *n == name) {
                Some(at) => {
                    let mut chain = if out.steps[index].extends {
                        current[at].2.clone()
                    } else {
                        Vec::new()
                    };
                    chain.push(index);
                    current[at] = (name, expanded.value, chain);
                }
                None => current.push((name, expanded.value, vec![index])),
            }
        }
        out.files.push(file);
    }
    out.vars = current
        .into_iter()
        .map(|(name, value, chain)| {
            let value = String::from_utf8(value).unwrap_or_default();
            (name, (value, chain))
        })
        .collect();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempTree;

    fn start() -> BTreeMap<String, String> {
        [("HOME", "/home/user"), ("USER", "u")]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect()
    }

    fn value(out: &Outcome, name: &str) -> Option<String> {
        out.vars.get(name).map(|(v, _)| v.clone())
    }

    #[test]
    fn order_masking_and_links_as_measured() {
        let tree = TempTree::new();
        tree.file("/etc/environment.d/10-a.conf", "P=etc\nE=etc\n")
            .file("/home/user/.config/environment.d/10-a.conf", "P=user\n")
            .file("/etc/environment.d/20-empty.conf", "")
            .file("/usr/lib/environment.d/20-empty.conf", "M=usr\n")
            .link("/etc/environment.d/30-null.conf", "/dev/null")
            .file("/usr/lib/environment.d/30-null.conf", "N=usr\n")
            .file("/var/tmp/other.conf", "L=other\n")
            .link(
                "/home/user/.config/environment.d/40-link.conf",
                "/var/tmp/other.conf",
            )
            .file("/run/environment.d/20b.conf", "ORD=${ORD}r20\n")
            .file("/usr/local/lib/environment.d/05.conf", "ORD=l05\n")
            .file("/usr/lib/environment.d/10b.conf", "ORD=${ORD}u10\n")
            .file("/usr/local/lib/environment.d/15.conf", "ORD=${ORD}ul15\n")
            .file(
                "/home/user/.config/environment.d/30b.conf",
                "ORD=${ORD}u30\n",
            )
            .dir("/home/user/.config/environment.d/50-dir.conf")
            .file("/home/user/.config/environment.d/.60.conf", "H=1\n")
            .file("/home/user/.config/environment.d/zz60.conf~", "T=1\n")
            .file("/home/user/.config/environment.d/ZZ70.CONF", "C=1\n");
        let fs = RootFs::new(tree.root()).unwrap();
        let out = generate(&fs, Some("/home/user"), &start()).unwrap();
        assert_eq!(value(&out, "ORD").as_deref(), Some("l05u10ul15r20u30"));
        assert_eq!(value(&out, "P").as_deref(), Some("user"));
        assert_eq!(value(&out, "E"), None);
        assert_eq!(value(&out, "M"), None);
        assert_eq!(value(&out, "N"), None);
        assert_eq!(value(&out, "L").as_deref(), Some("other"));
        assert_eq!(value(&out, "H"), None);
        assert_eq!(value(&out, "T"), None);
        assert_eq!(value(&out, "C"), None);
        let ord = &out.vars["ORD"].1;
        assert_eq!(ord.len(), 5);
        let l = &out.steps[out.vars["L"].1[0]];
        assert_eq!(l.path, "/var/tmp/other.conf");
        assert_eq!(l.entry, "/home/user/.config/environment.d/40-link.conf");
    }

    #[test]
    fn empty_values_and_invalid_names_are_dropped() {
        let tree = TempTree::new();
        tree.file(
            "/home/user/.config/environment.d/10.conf",
            "P=1\nE=\nF=${E:-unset}\nP=\nG=$P\nI=$UNSET\nJ=${I:-d}\nexport X=1\nH=$HOME/x\n",
        );
        let fs = RootFs::new(tree.root()).unwrap();
        let out = generate(&fs, Some("/home/user"), &start()).unwrap();
        assert_eq!(value(&out, "P").as_deref(), Some("1"));
        assert_eq!(value(&out, "E"), None);
        assert_eq!(value(&out, "F").as_deref(), Some("unset"));
        assert_eq!(value(&out, "G").as_deref(), Some("1"));
        assert_eq!(value(&out, "I").as_deref(), Some(""));
        assert_eq!(value(&out, "J").as_deref(), Some(""));
        assert_eq!(value(&out, "H").as_deref(), Some("/home/user/x"));
        assert!(out.failed.is_none());
    }

    #[test]
    fn an_invalid_utf8_value_fails_everything_but_a_comment_does_not() {
        let tree = TempTree::new();
        tree.file("/etc/environment.d/05.conf", "OK=1\n# \u{0}\n")
            .file(
                "/etc/environment.d/06.conf",
                b"# \xff\xfe\nB\xffAD=1\nA=2\n".as_slice(),
            );
        let fs = RootFs::new(tree.root()).unwrap();
        let out = generate(&fs, None, &start()).unwrap();
        assert_eq!(value(&out, "A").as_deref(), Some("2"));
        tree.file("/etc/environment.d/07.conf", b"X=$BAD\n".as_slice())
            .file("/etc/environment.d/04.conf", b"BAD=\xff\n".as_slice());
        let out = generate(&fs, None, &start()).unwrap();
        assert!(out.vars.is_empty());
        assert_eq!(
            out.failed,
            Some(("/etc/environment.d/04.conf".to_owned(), 1))
        );
    }

    #[test]
    fn a_path_before_the_environment_link_is_reset_by_it() {
        let tree = TempTree::new();
        tree.file("/etc/environment", "PATH=\"/usr/bin:/bin\"\n")
            .link(
                "/usr/lib/environment.d/99-environment.conf",
                "/etc/environment",
            )
            .file(
                "/home/user/.config/environment.d/50-path.conf",
                "PATH=$HOME/.local/bin:$PATH\n",
            );
        let fs = RootFs::new(tree.root()).unwrap();
        let out = generate(&fs, Some("/home/user"), &start()).unwrap();
        assert_eq!(value(&out, "PATH").as_deref(), Some("/usr/bin:/bin"));
        let step = &out.steps[out.vars["PATH"].1[0]];
        assert_eq!(step.path, "/etc/environment");
        tree.file(
            "/home/user/.config/environment.d/99-zpath.conf",
            "PATH=$HOME/bin:$PATH\n",
        );
        let out = generate(&fs, Some("/home/user"), &start()).unwrap();
        assert_eq!(
            value(&out, "PATH").as_deref(),
            Some("/home/user/bin:/usr/bin:/bin")
        );
        assert_eq!(out.vars["PATH"].1.len(), 2);
    }

    #[test]
    fn a_file_too_large_to_read_is_an_error() {
        let tree = TempTree::new();
        tree.file("/etc/environment.d/50-big.conf", "");
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(tree.path("/etc/environment.d/50-big.conf"))
            .unwrap();
        // Sparse: no space is used.
        file.set_len(crate::rootfs::MAX_FILE_SIZE + 1).unwrap();
        let fs = RootFs::new(tree.root()).unwrap();
        assert!(matches!(
            generate(&fs, None, &start()),
            Err(FsError::TooLarge(_))
        ));
    }
}
