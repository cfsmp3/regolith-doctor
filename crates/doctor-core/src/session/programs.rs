//! Programs: finding one on a `PATH` inside the root, and the programs the
//! window manager partials start.

use std::collections::BTreeMap;
use std::io::ErrorKind;

use crate::rootfs::{FsError, RootFs};

/// Where a program name leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    /// The file found, as a path inside the root.
    Found(String),
    /// Nothing matches.
    Missing,
    /// The `PATH` to search is not known, or nothing matched where the
    /// doctor could look but a place it could not look at (a directory
    /// under another user's home, say) might hold the program.
    Unknown,
}

impl Resolution {
    /// Whether the program is there, or might be.
    pub fn may_exist(&self) -> bool {
        !matches!(self, Resolution::Missing)
    }
}

/// Whether `path` (inside the root) is a regular file somebody may
/// execute. `None` when the doctor may not look: a directory on the way
/// denies it access, as another user's home with mode 0750 does.
pub fn executable(fs: &RootFs, path: &str) -> Result<Option<bool>, FsError> {
    match fs.stat(path) {
        Ok(stat) => Ok(Some(stat.is_some_and(|s| s.is_executable_file()))),
        Err(FsError::Io { source, .. }) if source.kind() == ErrorKind::PermissionDenied => Ok(None),
        Err(e) => Err(e),
    }
}

/// Resolves a program name. A name with a `/` is a path inside the root
/// (a relative one is taken from the root); otherwise each absolute entry
/// of `path` is tried in order, and the first regular file somebody may
/// execute wins. Links resolve inside the root. `path` is `None` when it
/// is not known. An entry the doctor may not look into is skipped; when
/// nothing is found elsewhere, the answer is [`Resolution::Unknown`], not
/// [`Resolution::Missing`], since the program may be there.
pub fn resolve(fs: &RootFs, name: &str, path: Option<&[String]>) -> Result<Resolution, FsError> {
    if name.is_empty() {
        return Ok(Resolution::Missing);
    }
    if name.contains('/') {
        let full = super::tidy(&format!("/{name}"));
        if full.split('/').any(|c| c == "..") {
            return Ok(Resolution::Missing);
        }
        return Ok(match executable(fs, &full)? {
            Some(true) => Resolution::Found(full),
            Some(false) => Resolution::Missing,
            None => Resolution::Unknown,
        });
    }
    let Some(path) = path else {
        return Ok(Resolution::Unknown);
    };
    let mut unreadable = false;
    for dir in path {
        if !dir.starts_with('/') || dir.split('/').any(|c| c == "..") {
            continue;
        }
        let full = super::join(dir, name);
        match executable(fs, &full)? {
            Some(true) => return Ok(Resolution::Found(super::tidy(&full))),
            Some(false) => {}
            None => unreadable = true,
        }
    }
    Ok(if unreadable {
        Resolution::Unknown
    } else {
        Resolution::Missing
    })
}

/// The directories partials are read from, in order.
pub const PARTIAL_DIRS: [&str; 3] = [
    "/usr/share/regolith/common/config.d",
    "/usr/share/regolith/i3/config.d",
    "/usr/share/regolith/sway/config.d",
];

/// A program a partial starts with `exec` or `exec_always`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartialExec {
    /// The partial.
    pub path: String,
    /// The line.
    pub line: u32,
    /// The program, variables replaced (a `set_from_resource` variable by
    /// its default).
    pub program: String,
    /// The expanded command with its arguments.
    pub command: String,
}

/// Whether an installed partial's name identifies a polkit agent.
pub fn polkit_partial(path: &str) -> bool {
    path.rsplit('/')
        .next()
        .is_some_and(|name| name.contains("polkit"))
}

/// The programs the installed partials of a window manager start: the
/// common partials and the window manager's own. `wm` is `i3` or `sway`.
pub fn partial_execs(fs: &RootFs, wm: &str) -> Result<Vec<PartialExec>, FsError> {
    let mut out = Vec::new();
    let mut vars: BTreeMap<String, String> = BTreeMap::new();
    let mut files: Vec<(String, String)> = Vec::new();
    for dir in [
        PARTIAL_DIRS[0],
        &format!("/usr/share/regolith/{wm}/config.d"),
    ] {
        for name in fs.read_dir(dir)? {
            files.push((name.clone(), super::join(dir, &name)));
        }
    }
    // Partials are included in the order of their names.
    files.sort();
    for (_, path) in files {
        let Some(text) = fs.read_to_string(&path)? else {
            continue;
        };
        for (index, raw) in text.lines().enumerate() {
            let line = raw.trim();
            let words: Vec<&str> = line.split_whitespace().collect();
            match words.as_slice() {
                ["set_from_resource", var, _key, rest @ ..] if !rest.is_empty() => {
                    vars.insert((*var).to_owned(), rest.join(" "));
                }
                ["set", var, rest @ ..] if !rest.is_empty() => {
                    vars.insert((*var).to_owned(), rest.join(" "));
                }
                [cmd, rest @ ..] if *cmd == "exec" || *cmd == "exec_always" => {
                    let command = rest
                        .iter()
                        .skip_while(|w| w.starts_with("--"))
                        .copied()
                        .collect::<Vec<_>>()
                        .join(" ");
                    let command = substitute(&command, &vars);
                    for part in command.split(';') {
                        if let Some(program) = part.split_whitespace().next() {
                            out.push(PartialExec {
                                path: path.clone(),
                                line: index as u32 + 1,
                                program: program.to_owned(),
                                command: part.trim().to_owned(),
                            });
                        }
                    }
                }
                _ => {}
            }
        }
    }
    Ok(out)
}

/// Replaces `$name` variables, longest names first.
fn substitute(text: &str, vars: &BTreeMap<String, String>) -> String {
    let mut names: Vec<&String> = vars.keys().collect();
    names.sort_by_key(|n| std::cmp::Reverse(n.len()));
    let mut out = text.to_owned();
    for name in names {
        out = out.replace(name.as_str(), &vars[name]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempTree;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn resolution() {
        let tree = TempTree::new();
        tree.file("/usr/bin/tool", "")
            .file("/usr/local/bin/plain", "")
            .dir("/opt/dir/tool")
            .link("/bin", "usr/bin");
        std::fs::set_permissions(
            tree.path("/usr/bin/tool"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        let fs = RootFs::new(tree.root()).unwrap();
        let path: Vec<String> = ["", "rel", "/opt/dir", "/usr/local/bin", "/bin"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            resolve(&fs, "tool", Some(&path)).unwrap(),
            Resolution::Found("/bin/tool".into())
        );
        assert_eq!(
            resolve(&fs, "plain", Some(&path)).unwrap(),
            Resolution::Missing
        );
        assert_eq!(
            resolve(&fs, "/usr/bin/tool", None).unwrap(),
            Resolution::Found("/usr/bin/tool".into())
        );
        assert_eq!(
            resolve(&fs, "/usr/bin/none", None).unwrap(),
            Resolution::Missing
        );
        assert_eq!(resolve(&fs, "tool", None).unwrap(), Resolution::Unknown);
    }

    #[test]
    fn a_directory_the_doctor_may_not_look_into_is_skipped() {
        let tree = TempTree::new();
        tree.file("/usr/bin/tool", "")
            .file("/home/other/bin/theirs", "");
        std::fs::set_permissions(
            tree.path("/usr/bin/tool"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let closed = tree.path("/home/other");
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Root may look anyway; then there is nothing to test.
        let denied = std::fs::metadata(closed.join("bin")).is_err();
        let fs = RootFs::new(tree.root()).unwrap();
        let path: Vec<String> = ["/home/other/bin", "/usr/bin"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let found = resolve(&fs, "tool", Some(&path));
        let theirs = resolve(&fs, "theirs", Some(&path));
        let direct = resolve(&fs, "/home/other/bin/theirs", None);
        let probe = executable(&fs, "/home/other/bin/theirs");
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o755)).unwrap();
        // Root may look anyway; then there is nothing to check.
        denied.then(|| {
            // Found after the closed entry; not found anywhere else: unknown.
            assert_eq!(found.unwrap(), Resolution::Found("/usr/bin/tool".into()));
            assert_eq!(theirs.unwrap(), Resolution::Unknown);
            assert_eq!(direct.unwrap(), Resolution::Unknown);
            assert_eq!(probe.unwrap(), None);
            assert_eq!(executable(&fs, "/usr/bin/tool").unwrap(), Some(true));
            assert_eq!(executable(&fs, "/usr/bin/none").unwrap(), Some(false));
        });
    }

    #[test]
    fn partial_programs() {
        let tree = TempTree::new();
        tree.file(
            "/usr/share/regolith/common/config.d/82_rofication-ilia",
            "bindsym $mod+n exec --no-startup-id ilia\nset_from_resource $wm.program.notifications wm.program.notifications /usr/bin/rofication-daemon\nexec --no-startup-id $wm.program.notifications\n",
        )
        .file(
            "/usr/share/regolith/i3/config.d/80_compositor",
            "set_from_resource $wm.program.compositor wm.program.compositor /usr/share/regolith-compositor/init\nexec_always --no-startup-id regolith-compositor-stop-replaced; $wm.program.compositor\n",
        )
        .file("/usr/share/regolith/sway/config.d/85_polkit", "exec mate-polkit\n");
        let fs = RootFs::new(tree.root()).unwrap();
        let i3: Vec<String> = partial_execs(&fs, "i3")
            .unwrap()
            .into_iter()
            .map(|e| e.program)
            .collect();
        assert_eq!(
            i3,
            [
                "regolith-compositor-stop-replaced",
                "/usr/share/regolith-compositor/init",
                "/usr/bin/rofication-daemon"
            ]
        );
        let sway: Vec<String> = partial_execs(&fs, "sway")
            .unwrap()
            .into_iter()
            .map(|e| e.program)
            .collect();
        assert_eq!(sway, ["/usr/bin/rofication-daemon", "mate-polkit"]);
    }

    #[test]
    fn names_that_resolve_to_nothing_and_paths_that_cannot_be_read() {
        let tree = crate::testutil::TempTree::new();
        tree.link("/a", "b").link("/b", "a");
        let fs = RootFs::new(tree.root()).unwrap();
        assert_eq!(resolve(&fs, "", None).unwrap(), Resolution::Missing);
        assert_eq!(
            resolve(&fs, "../usr/bin/x", None).unwrap(),
            Resolution::Missing
        );
        assert!(!Resolution::Missing.may_exist());
        assert!(Resolution::Unknown.may_exist());
        assert!(Resolution::Found("/usr/bin/x".into()).may_exist());
        // A link loop is no permission problem: it is an error.
        assert!(matches!(
            executable(&fs, "/a/x"),
            Err(FsError::TooManyLinks(_))
        ));
    }

    #[test]
    fn partials_set_variables_and_split_commands() {
        let tree = crate::testutil::TempTree::new();
        tree.file(
            "/usr/share/regolith/common/config.d/10_a",
            "set $term alacritty -e\nset $empty\nexec $term top; ;picom\n",
        )
        .dir("/usr/share/regolith/common/config.d/20_dir");
        let fs = RootFs::new(tree.root()).unwrap();
        let execs = partial_execs(&fs, "i3").unwrap();
        let programs: Vec<&str> = execs.iter().map(|e| e.program.as_str()).collect();
        assert_eq!(programs, ["alacritty", "picom"]);
        assert_eq!(execs[0].line, 3);
    }
}
