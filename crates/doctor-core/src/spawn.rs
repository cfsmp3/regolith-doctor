//! The programs the doctor may start besides the journal reader, and how
//! it starts them.
//!
//! Exactly seven programs, each in a fixed shape:
//!
//! | Program | Arguments | Environment |
//! |---|---|---|
//! | `/usr/bin/i3` | `-C -V -c <root configuration or its copy>` | `HOME`, `XDG_RUNTIME_DIR=<private dir>` |
//! | `/usr/bin/sway` | `-C -d -c <root configuration or its copy>` | `HOME`, `XDG_RUNTIME_DIR=<private dir>`, `WLR_BACKENDS=headless`, `WLR_RENDERER=pixman` |
//! | `/usr/bin/bash` | `-n <file>` | none |
//! | `/usr/bin/dash` | `-n <file>` | none |
//! | `/usr/bin/zsh` | `-n <file>` | none |
//! | `/usr/bin/fc-match` | `[-f <format>] <pattern>` | `HOME`, `XDG_CACHE_HOME=<private dir>` |
//! | the sway bar's i3status-rs | `--version`, or `--doctor --doctor-skip-live --noicons --font=<font> <configuration>` | `HOME`, `PATH=/usr/bin:/bin`, `XDG_CACHE_HOME=<private dir>` |
//!
//! No shell carries a command line. A checker reads either the root
//! configuration where it is or files the caller has written into the
//! private directory first ([`Input::Staged`]). Every run reads standard input from
//! `/dev/null`, works in a fresh private directory
//! `/tmp/regolith-doctor-XXXXXX` (mode 0700) that is removed with
//! everything in it once the run is over, has no locale variable (so both
//! window managers sort glob matches by bytes), and is killed after
//! [`TIMEOUT`]. Programs run only for the root `/` and never for a
//! snapshot; callers decide that ([`crate::Context::programs_allowed`]).
//! [`Runs`] keeps what one command's runs answered, so that a run is made
//! once and checks can reconcile with each other's runs.

use std::collections::BTreeMap;
use std::collections::hash_map::RandomState;
use std::fs::DirBuilder;
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// How long one run may take before it is killed.
pub const TIMEOUT: Duration = Duration::from_secs(10);

/// Where the private directories are made.
pub const PRIVATE_PARENT: &str = "/tmp";

/// The name every private directory starts with.
const PRIVATE_PREFIX: &str = "regolith-doctor-";

/// A program the doctor may start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Program {
    /// i3's configuration checker.
    I3,
    /// sway's configuration checker, headless.
    Sway,
    /// bash, only to parse a file.
    Bash,
    /// dash, only to parse a file.
    Dash,
    /// zsh, only to parse a file.
    Zsh,
    /// fontconfig's matcher.
    FcMatch,
}

impl Program {
    /// The program's path.
    pub fn path(self) -> &'static str {
        match self {
            Program::I3 => "/usr/bin/i3",
            Program::Sway => "/usr/bin/sway",
            Program::Bash => "/usr/bin/bash",
            Program::Dash => "/usr/bin/dash",
            Program::Zsh => "/usr/bin/zsh",
            Program::FcMatch => "/usr/bin/fc-match",
        }
    }
}

/// Why a program could not be run.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    /// No private directory could be made: `/tmp` is missing or not
    /// writable.
    #[error(
        "cannot make a private directory under {PRIVATE_PARENT} ({0}); the programs the doctor starts need a writable {PRIVATE_PARENT}"
    )]
    NoTmp(io::Error),
    /// The program could not be started (it is missing or not executable).
    #[error("cannot start {program}: {error}")]
    Spawn {
        /// The program.
        program: String,
        /// What went wrong.
        error: io::Error,
    },
}

/// The search path the sway bar's i3status-rs runs with: it starts
/// fontconfig's `fc-match` and `fc-list` from `PATH`, and without them its
/// font check silently does nothing.
pub const I3STATUS_RS_PATH: &str = "/usr/bin:/bin";

/// What a run gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// The exit status; `None` when a signal ended the program, or when it
    /// timed out.
    pub status: Option<i32>,
    /// Whether it ran longer than [`TIMEOUT`] and was killed.
    pub timed_out: bool,
    /// Standard output.
    pub stdout: Vec<u8>,
    /// Standard error.
    pub stderr: Vec<u8>,
    /// The private directory the run had, already removed.
    pub private: PathBuf,
}

/// Files written into the private directory before a checker starts, made
/// from the directory's path: each one's path relative to the directory
/// and its bytes. The checker reads the first one as its configuration.
pub type Stage<'a> = &'a dyn Fn(&Path) -> Vec<(String, Vec<u8>)>;

/// The configuration a window manager's checker is given.
#[derive(Clone, Copy)]
pub enum Input<'a> {
    /// The root configuration where it is.
    Root(&'a str),
    /// Files the doctor writes into the private directory first.
    Staged(Stage<'a>),
}

impl Input<'_> {
    /// Writes the staged files (directories 0700, files 0600) and gives
    /// the configuration path for `-c`.
    fn prepare(&self, private: &Path) -> io::Result<String> {
        let files = match self {
            Input::Root(root) => return Ok((*root).to_owned()),
            Input::Staged(stage) => stage(private),
        };
        let mut first = None;
        for (relative, bytes) in files {
            let path = private.join(&relative);
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(path.parent().unwrap_or(private))?;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)?;
            file.write_all(&bytes)?;
            first.get_or_insert(path);
        }
        first
            .map(|p| p.to_string_lossy().into_owned())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "nothing staged"))
    }
}

/// `i3 -C -V -c <config>`, as the user with home `home`.
pub fn i3_check(config: Input<'_>, home: Option<&str>) -> Result<Output, RunError> {
    checker(
        Program::I3,
        &["-C", "-V", "-c"],
        config,
        &|command, private| {
            if let Some(home) = home {
                command.env("HOME", home);
            }
            command.env("XDG_RUNTIME_DIR", private);
        },
    )
}

/// `sway -C -d -c <config>`, headless, as the user with home `home`.
pub fn sway_check(config: Input<'_>, home: Option<&str>) -> Result<Output, RunError> {
    checker(
        Program::Sway,
        &["-C", "-d", "-c"],
        config,
        &|command, private| {
            if let Some(home) = home {
                command.env("HOME", home);
            }
            command
                .env("XDG_RUNTIME_DIR", private)
                .env("WLR_BACKENDS", "headless")
                .env("WLR_RENDERER", "pixman");
        },
    )
}

/// `bash -n <file>`, `dash -n <file>` or `zsh -n <file>`, with an empty
/// environment.
pub fn parse_shell(shell: Program, file: &str) -> Result<Output, RunError> {
    debug_assert!(matches!(
        shell,
        Program::Bash | Program::Dash | Program::Zsh
    ));
    run(shell, &["-n", file], &|_, _| {})
}

/// `fc-match [-f <format>] <pattern>`, with the user's home.
pub fn fc_match(
    pattern: &str,
    format: Option<&str>,
    home: Option<&str>,
) -> Result<Output, RunError> {
    let mut args: Vec<&str> = Vec::new();
    if let Some(format) = format {
        args.extend(["-f", format]);
    }
    args.push(pattern);
    run(Program::FcMatch, &args, &|command, private| {
        if let Some(home) = home {
            command.env("HOME", home);
        }
        command.env("XDG_CACHE_HOME", private);
    })
}

/// Runs the sway bar's i3status-rs at `binary` with `args`, as the user
/// with home `home`: [`I3STATUS_RS_PATH`] lets it find fontconfig's tools,
/// and fontconfig's cache goes to the private directory. Callers pass
/// [`i3status_rs::doctor::version_args`](crate::i3status_rs::doctor::version_args)
/// or [`i3status_rs::doctor::doctor_args`](crate::i3status_rs::doctor::doctor_args).
///
/// Unlike the other programs, this one is wherever the bar finds it,
/// possibly a user's own build. With root's rights the doctor starts it
/// only when no one but root could have replaced it ([`root_may_start`]),
/// by its real path; otherwise the run fails as a program that cannot be
/// started does.
pub fn i3status_rs(binary: &str, args: &[String], home: Option<&str>) -> Result<Output, RunError> {
    i3status_rs_as(binary, args, home, running_as_root()?)
}

/// [`i3status_rs`], with root's rights when `as_root` is set.
fn i3status_rs_as(
    binary: &str,
    args: &[String],
    home: Option<&str>,
    as_root: bool,
) -> Result<Output, RunError> {
    let mut binary = binary.to_owned();
    if as_root {
        match root_may_start(Path::new(&binary)) {
            Some(real) => binary = real.to_string_lossy().into_owned(),
            None => {
                return Err(RunError::Spawn {
                    program: binary,
                    error: io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "not started with root's rights: a user other than root could have replaced it",
                    ),
                });
            }
        }
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    launch(&binary, &args, None, &|command, private| {
        if let Some(home) = home {
            command.env("HOME", home);
        }
        command
            .env("PATH", I3STATUS_RS_PATH)
            .env("XDG_CACHE_HOME", private);
    })
}

/// Whether the doctor runs with root's rights: a private directory it makes
/// belongs to its effective user (this needs no `/proc`). When the owner
/// cannot be read, it counts as root, the stricter case.
fn running_as_root() -> Result<bool, RunError> {
    let probe = PrivateDir::new()?;
    Ok(!std::fs::metadata(probe.path()).is_ok_and(|m| m.uid() != 0))
}

/// The real path of `binary` when root may start it: that file and every
/// directory above it belong to root, and none of them may be written by
/// its group or by others. `None` otherwise, as for a user's own build in
/// `~/.cargo/bin`, which a doctor run with root's rights must not start.
pub fn root_may_start(binary: &Path) -> Option<PathBuf> {
    let real = std::fs::canonicalize(binary).ok()?;
    real.ancestors()
        .all(|path| std::fs::metadata(path).is_ok_and(|m| m.uid() == 0 && m.mode() & 0o022 == 0))
        .then_some(real)
}

/// What one command's program runs answered, shared by its checks; and
/// whether the command may start programs at all (`report` starts none
/// but the journal reader).
///
/// A run is keyed by its program and arguments: the environment is the
/// same for every run of one command. A program that could not be started
/// is kept as such, so it is not tried again.
#[derive(Debug)]
pub struct Runs {
    allowed: bool,
    done: Mutex<BTreeMap<Vec<String>, Result<Output, String>>>,
}

impl Default for Runs {
    fn default() -> Self {
        Runs {
            allowed: true,
            done: Mutex::new(BTreeMap::new()),
        }
    }
}

impl Runs {
    /// The runs of a command that starts no program.
    pub fn forbidden() -> Runs {
        Runs {
            allowed: false,
            ..Runs::default()
        }
    }

    /// Whether the command may start programs.
    pub fn allowed(&self) -> bool {
        self.allowed
    }

    /// What `run` answers for `key` (the program and its arguments, the
    /// program first), running it only when no earlier run of the command
    /// has the same key.
    pub fn once(
        &self,
        key: Vec<String>,
        run: impl FnOnce() -> Result<Output, RunError>,
    ) -> Result<Output, RunError> {
        let kept = self.lock().get(&key).cloned();
        let done = match kept {
            Some(done) => done,
            None => self.keep(&key, run())?,
        };
        done.map_err(|error| RunError::Spawn {
            program: key.first().cloned().unwrap_or_default(),
            error: io::Error::other(error),
        })
    }

    /// Keeps what a run gave under `key`: its output, or the error of a
    /// program that could not be started. Any other failure is not kept and
    /// goes back to the caller.
    fn keep(
        &self,
        key: &[String],
        result: Result<Output, RunError>,
    ) -> Result<Result<Output, String>, RunError> {
        let done = match result {
            Ok(output) => Ok(output),
            Err(RunError::Spawn { error, .. }) => Err(error.to_string()),
            Err(e) => return Err(e),
        };
        self.lock().insert(key.to_vec(), done.clone());
        Ok(done)
    }

    /// Every run of the command that started, with what it answered, by
    /// key.
    pub fn outputs(&self) -> Vec<(Vec<String>, Output)> {
        self.lock()
            .iter()
            .filter_map(|(key, done)| Some((key.clone(), done.clone().ok()?)))
            .collect()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<Vec<String>, Result<Output, String>>> {
        self.done
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// A private directory, removed with its contents when dropped.
#[derive(Debug)]
struct PrivateDir(PathBuf);

impl PrivateDir {
    /// Makes a fresh `/tmp/regolith-doctor-XXXXXX` with mode 0700.
    fn new() -> Result<PrivateDir, RunError> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        // A name already taken is tried again with another, up to 64 times;
        // any other failure ends the search.
        let mut made = Err(io::Error::new(io::ErrorKind::AlreadyExists, "no free name"));
        let mut tries = 0;
        while tries < 64 && matches!(&made, Err(e) if e.kind() == io::ErrorKind::AlreadyExists) {
            tries += 1;
            let path = Path::new(PRIVATE_PARENT).join(format!(
                "{PRIVATE_PREFIX}{}",
                suffix(COUNTER.fetch_add(1, Ordering::Relaxed))
            ));
            made = DirBuilder::new().mode(0o700).create(&path).map(|()| path);
        }
        let path = made.map_err(RunError::NoTmp)?;
        // The umask may have taken bits away; the directory is the user's
        // alone either way.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
            .map_err(RunError::NoTmp)?;
        Ok(PrivateDir(path))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for PrivateDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Six characters of `[A-Za-z0-9]`, different for every call.
fn suffix(counter: u64) -> String {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(counter);
    hasher.write_u32(std::process::id());
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    hasher.write_u128(now.unwrap_or_default().as_nanos());
    let mut bits = hasher.finish();
    (0..6)
        .map(|_| {
            let c = CHARS[(bits % CHARS.len() as u64) as usize];
            bits /= CHARS.len() as u64;
            char::from(c)
        })
        .collect()
}

/// Where `program` is started from: its fixed path, or in this module's
/// tests a stand-in script.
fn located(program: Program) -> String {
    #[cfg(test)]
    if let Some(path) = tests::stand_in_for(program) {
        return path;
    }
    program.path().to_owned()
}

/// Runs `program` with `args` in a fresh private directory; `env` adds
/// the program's environment, given the private directory.
fn run(
    program: Program,
    args: &[&str],
    env: &dyn Fn(&mut Command, &Path),
) -> Result<Output, RunError> {
    launch(&located(program), args, None, env)
}

/// Runs a window manager's checker: `args`, then the configuration path
/// `config` gives once staged.
fn checker(
    program: Program,
    args: &[&str],
    config: Input<'_>,
    env: &dyn Fn(&mut Command, &Path),
) -> Result<Output, RunError> {
    launch(&located(program), args, Some(config), env)
}

/// Runs the program at `path` as [`run`] and [`checker`] do: `args`, then
/// the configuration path `config` gives once staged, if any.
fn launch(
    path: &str,
    args: &[&str],
    config: Option<Input<'_>>,
    env: &dyn Fn(&mut Command, &Path),
) -> Result<Output, RunError> {
    let private = PrivateDir::new()?;
    let mut command = Command::new(path);
    command.args(args);
    if let Some(config) = config {
        // A staged file that cannot be written is a /tmp without room.
        command.arg(config.prepare(private.path()).map_err(RunError::NoTmp)?);
    }
    command
        .env_clear()
        .current_dir(private.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    env(&mut command, private.path());
    let child = command.spawn().map_err(|error| RunError::Spawn {
        program: path.to_owned(),
        error,
    })?;
    let mut output = supervise(child, TIMEOUT);
    output.private = private.path().to_owned();
    drop(private);
    Ok(output)
}

/// Collects a stream on a thread of its own.
fn collect<R: Read + Send + 'static>(
    stream: Option<R>,
) -> (mpsc::Receiver<()>, JoinHandle<Vec<u8>>) {
    let (tx, rx) = mpsc::channel();
    let handle = thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stream.map(|mut stream| stream.read_to_end(&mut out));
        let _ = tx.send(());
        out
    });
    (rx, handle)
}

/// Waits for `child` and its output for at most `timeout`; past that the
/// child is killed and reaped. Output still held open by something the
/// child left behind is not waited for beyond the deadline.
fn supervise(mut child: Child, timeout: Duration) -> Output {
    let deadline = Instant::now() + timeout;
    let stdout: Option<ChildStdout> = child.stdout.take();
    let stderr: Option<ChildStderr> = child.stderr.take();
    let (out_done, out) = collect(stdout);
    let (err_done, err) = collect(stderr);
    let mut status = None;
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(exit)) => {
                status = Some(exit.code());
                break;
            }
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
            Ok(None) | Err(_) => {
                timed_out = true;
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }
    let mut take = |done: mpsc::Receiver<()>, handle: JoinHandle<Vec<u8>>| {
        let left = if timed_out {
            Duration::from_millis(100)
        } else {
            deadline.saturating_duration_since(Instant::now())
        };
        match done.recv_timeout(left) {
            Ok(()) => handle.join().unwrap_or_default(),
            Err(_) => {
                timed_out = timed_out || status.is_none();
                Vec::new()
            }
        }
    };
    let stdout = take(out_done, out);
    let stderr = take(err_done, err);
    Output {
        status: if timed_out { None } else { status.flatten() },
        timed_out,
        stdout,
        stderr,
        private: PathBuf::new(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::RefCell;

    thread_local! {
        static STAND_INS: RefCell<Vec<(Program, String)>> = const { RefCell::new(Vec::new()) };
    }

    /// The stand-in this thread's test set last for `program`.
    pub(super) fn stand_in_for(program: Program) -> Option<String> {
        STAND_INS.with(|s| {
            s.borrow()
                .iter()
                .rev()
                .find(|(p, _)| *p == program)
                .map(|(_, path)| path.clone())
        })
    }

    /// An executable shell script in `tree`, named `name`.
    fn script(tree: &crate::testutil::TempTree, name: &str, body: &str) -> String {
        tree.script(name, body).to_string_lossy().into_owned()
    }

    /// Starts `program` from a script that prints its arguments, the
    /// variables the doctor may set, its working directory and the
    /// configuration file after `-c`, if any.
    fn stand_in(tree: &crate::testutil::TempTree, program: Program) -> String {
        stand_in_script(
            tree,
            program,
            r#"echo "args=$*"
echo "HOME=${HOME-unset}"
echo "XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR-unset}"
echo "WLR_BACKENDS=${WLR_BACKENDS-unset}"
echo "WLR_RENDERER=${WLR_RENDERER-unset}"
echo "XDG_CACHE_HOME=${XDG_CACHE_HOME-unset}"
echo "LANG=${LANG-unset}"
echo "cwd=$(pwd)"
while [ $# -gt 1 ]; do shift; done
[ -f "$1" ] && cat "$1"
echo "stderr of $0" >&2"#,
        )
    }

    /// Starts `program`, on this thread, from a script in `tree` running
    /// `body`, until another stand-in for it is set.
    pub(crate) fn stand_in_script(
        tree: &crate::testutil::TempTree,
        program: Program,
        body: &str,
    ) -> String {
        let path = script(tree, &format!("{program:?}"), body);
        STAND_INS.with(|s| s.borrow_mut().push((program, path.clone())));
        path
    }

    /// The private directory a run had, from what the stand-in printed.
    fn private(output: &Output) -> String {
        output.private.to_string_lossy().into_owned()
    }

    #[test]
    fn suffixes_are_six_safe_characters_and_differ() {
        let a = suffix(1);
        let b = suffix(2);
        assert_eq!(a.len(), 6);
        assert!(a.bytes().all(|c| c.is_ascii_alphanumeric()));
        assert_ne!(a, b);
    }

    #[test]
    fn root_starts_no_binary_another_user_could_replace() {
        let tree = crate::testutil::TempTree::new();
        let dir = tree.root().join("bin");
        std::fs::create_dir(&dir).unwrap();
        let binary = dir.join("i3status-rs");
        std::fs::write(&binary, "").unwrap();
        // A directory anyone may write to, as /tmp is, whoever owns it.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert_eq!(root_may_start(&binary), None);
        assert_eq!(root_may_start(&dir.join("missing")), None);
    }

    #[test]
    fn a_command_makes_each_run_once() {
        let runs = Runs::default();
        assert!(runs.allowed() && !Runs::forbidden().allowed());
        let mut calls = 0;
        let version = vec!["/usr/bin/i3status-rs".to_owned(), "--version".to_owned()];
        for _ in 0..2 {
            let output = runs.once(version.clone(), || {
                calls += 1;
                Ok(Output {
                    status: Some(0),
                    timed_out: false,
                    stdout: b"i3status-rs 0.40.0\n".to_vec(),
                    stderr: Vec::new(),
                    private: PathBuf::new(),
                })
            });
            assert_eq!(output.unwrap().status, Some(0));
        }
        // A program that cannot start is not tried again either.
        let missing = vec![
            "/nonexistent/i3status-rs".to_owned(),
            "--version".to_owned(),
        ];
        for _ in 0..2 {
            let output = runs.once(missing.clone(), || {
                calls += 1;
                Err(RunError::Spawn {
                    program: "/nonexistent/i3status-rs".to_owned(),
                    error: io::Error::other("not found"),
                })
            });
            assert!(matches!(output, Err(RunError::Spawn { .. })));
        }
        assert_eq!(calls, 2);
        // A private directory that could not be made is not kept: the next
        // run tries again.
        let fc = vec!["/usr/bin/fc-match".to_owned(), "monospace".to_owned()];
        for _ in 0..2 {
            let output = runs.once(fc.clone(), || {
                calls += 1;
                Err(RunError::NoTmp(io::Error::other("read-only")))
            });
            assert!(matches!(output, Err(RunError::NoTmp(_))));
        }
        assert_eq!(calls, 4);
        let outputs = runs.outputs();
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0].0, version);
    }

    #[test]
    fn desktop_and_shell_programs_have_fixed_paths() {
        assert_eq!(Program::I3.path(), "/usr/bin/i3");
        assert_eq!(Program::Sway.path(), "/usr/bin/sway");
        assert_eq!(Program::Bash.path(), "/usr/bin/bash");
        assert_eq!(Program::Dash.path(), "/usr/bin/dash");
        assert_eq!(Program::Zsh.path(), "/usr/bin/zsh");
        assert_eq!(Program::FcMatch.path(), "/usr/bin/fc-match");
    }

    #[test]
    fn staged_files_are_written_owner_only_and_the_first_is_read() {
        let tree = crate::testutil::TempTree::new();
        let private = tree.root();
        assert_eq!(
            Input::Root("/etc/regolith/i3/config")
                .prepare(private)
                .unwrap(),
            "/etc/regolith/i3/config"
        );
        let stage = |dir: &Path| {
            vec![
                (
                    "config".to_owned(),
                    format!("include {}/a/b\n", dir.display()).into_bytes(),
                ),
                ("a/b".to_owned(), b"set $x y\n".to_vec()),
            ]
        };
        let config = Input::Staged(&stage).prepare(private).unwrap();
        assert_eq!(config, private.join("config").to_string_lossy());
        assert_eq!(
            std::fs::read_to_string(&config).unwrap(),
            format!("include {}/a/b\n", private.display())
        );
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&private.join("config")), 0o600);
        assert_eq!(mode(&private.join("a")), 0o700);
        assert_eq!(mode(&private.join("a/b")), 0o600);
        // Nothing already there is overwritten.
        assert!(Input::Staged(&stage).prepare(private).is_err());
        // A file where a directory has to go fails.
        let tree = crate::testutil::TempTree::new();
        let clash = |_: &Path| vec![("a".to_owned(), Vec::new()), ("a/b".to_owned(), Vec::new())];
        let error = Input::Staged(&clash).prepare(tree.root()).unwrap_err();
        assert_ne!(error.kind(), io::ErrorKind::InvalidInput);
    }

    fn text(bytes: &[u8]) -> String {
        String::from_utf8_lossy(bytes).into_owned()
    }

    #[test]
    fn the_window_manager_checkers_run_on_a_staged_or_a_root_configuration() {
        let tree = crate::testutil::TempTree::new();
        let i3 = stand_in(&tree, Program::I3);
        let stage = |dir: &Path| {
            vec![(
                "config".to_owned(),
                format!("# staged in {}\n", dir.display()).into_bytes(),
            )]
        };
        let output = i3_check(Input::Staged(&stage), Some("/home/user")).unwrap();
        let dir = private(&output);
        assert!(dir.starts_with("/tmp/regolith-doctor-"), "{dir}");
        assert_eq!(
            text(&output.stdout),
            format!(
                "args=-C -V -c {dir}/config\nHOME=/home/user\nXDG_RUNTIME_DIR={dir}\nWLR_BACKENDS=unset\nWLR_RENDERER=unset\nXDG_CACHE_HOME=unset\nLANG=unset\ncwd={dir}\n# staged in {dir}\n"
            )
        );
        assert_eq!(text(&output.stderr), format!("stderr of {i3}\n"));
        assert_eq!((output.status, output.timed_out), (Some(0), false));
        // The private directory is gone once the run is over.
        assert!(!Path::new(&dir).exists());

        stand_in(&tree, Program::Sway);
        tree.file("/etc/sway/config", "# the root configuration\n");
        let root = tree.path("/etc/sway/config");
        let output = sway_check(Input::Root(root.to_str().unwrap()), None).unwrap();
        let dir = private(&output);
        assert_eq!(
            text(&output.stdout),
            format!(
                "args=-C -d -c {}\nHOME=unset\nXDG_RUNTIME_DIR={dir}\nWLR_BACKENDS=headless\nWLR_RENDERER=pixman\nXDG_CACHE_HOME=unset\nLANG=unset\ncwd={dir}\n# the root configuration\n",
                root.display()
            )
        );
        let output = i3_check(Input::Root("/nonexistent"), None).unwrap();
        assert!(text(&output.stdout).starts_with("args=-C -V -c /nonexistent\nHOME=unset\n"));
        let output = sway_check(Input::Root("/nonexistent"), Some("/home/user")).unwrap();
        assert!(text(&output.stdout).contains("\nHOME=/home/user\n"));
    }

    #[test]
    fn nothing_staged_is_a_tmp_without_room_and_a_missing_program_cannot_start() {
        let tree = crate::testutil::TempTree::new();
        stand_in(&tree, Program::I3);
        let nothing = |_: &Path| Vec::new();
        let error = i3_check(Input::Staged(&nothing), None).unwrap_err();
        assert!(matches!(&error, RunError::NoTmp(e) if e.kind() == io::ErrorKind::InvalidInput));
        assert_eq!(
            error.to_string(),
            "cannot make a private directory under /tmp (nothing staged); the programs the doctor starts need a writable /tmp"
        );
        let missing = tree.path("missing").to_string_lossy().into_owned();
        STAND_INS.with(|s| s.borrow_mut().push((Program::Sway, missing.clone())));
        let error = sway_check(Input::Root("/etc/sway/config"), None).unwrap_err();
        assert!(matches!(&error, RunError::Spawn { program, .. } if *program == missing));
        assert!(
            error
                .to_string()
                .starts_with(&format!("cannot start {missing}: "))
        );
    }

    #[test]
    fn shells_parse_with_an_empty_environment_and_fc_match_gets_its_cache() {
        let tree = crate::testutil::TempTree::new();
        for shell in [Program::Bash, Program::Dash, Program::Zsh] {
            stand_in(&tree, shell);
            let output = parse_shell(shell, "/etc/profile").unwrap();
            let stdout = text(&output.stdout);
            assert!(
                stdout.starts_with("args=-n /etc/profile\nHOME=unset\nXDG_RUNTIME_DIR=unset\n"),
                "{stdout}"
            );
        }
        stand_in(&tree, Program::FcMatch);
        let output = fc_match("monospace", Some("%{family}"), Some("/home/user")).unwrap();
        let dir = private(&output);
        let stdout = text(&output.stdout);
        assert!(
            stdout.starts_with("args=-f %{family} monospace\nHOME=/home/user\n"),
            "{stdout}"
        );
        assert!(
            stdout.contains(&format!("\nXDG_CACHE_HOME={dir}\n")),
            "{stdout}"
        );
        let output = fc_match("Source Code Pro", None, None).unwrap();
        assert!(text(&output.stdout).starts_with("args=Source Code Pro\nHOME=unset\n"));
    }

    #[test]
    fn the_installed_bash_parses_a_file() {
        let tree = crate::testutil::TempTree::new();
        tree.file("good", "if true; then echo yes; fi\n")
            .file("bad", "if true; then\n");
        let good = parse_shell(Program::Bash, tree.path("good").to_str().unwrap()).unwrap();
        assert_eq!(good.status, Some(0));
        let bad = parse_shell(Program::Bash, tree.path("bad").to_str().unwrap()).unwrap();
        assert_eq!(bad.status, Some(2));
        assert!(
            text(&bad.stderr).contains("syntax error"),
            "{}",
            text(&bad.stderr)
        );
    }

    #[test]
    fn the_bars_i3status_rs_runs_with_its_path_and_cache() {
        let tree = crate::testutil::TempTree::new();
        let binary = script(
            &tree,
            "i3status-rs",
            r#"echo "args=$* HOME=${HOME-unset} PATH=$PATH XDG_CACHE_HOME=$XDG_CACHE_HOME""#,
        );
        let args = vec!["--version".to_owned()];
        // The tests do not run as root: the binary starts where it is.
        let output = i3status_rs(&binary, &args, Some("/home/user")).unwrap();
        assert_eq!(
            text(&output.stdout),
            format!(
                "args=--version HOME=/home/user PATH=/usr/bin:/bin XDG_CACHE_HOME={}\n",
                private(&output)
            )
        );
        let output = i3status_rs(&binary, &args, None).unwrap();
        assert!(text(&output.stdout).starts_with("args=--version HOME=unset "));
    }

    #[test]
    fn with_roots_rights_i3status_rs_starts_only_from_a_path_only_root_controls() {
        let tree = crate::testutil::TempTree::new();
        let own = script(&tree, "i3status-rs", "echo started");
        let args = vec!["--version".to_owned()];
        let error = i3status_rs_as(&own, &args, None, true).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "cannot start {own}: not started with root's rights: a user other than root could have replaced it"
            )
        );
        // A link in a directory the user owns to a program root controls
        // starts that program by its real path.
        let link = tree.path("true");
        std::os::unix::fs::symlink("/usr/bin/true", &link).unwrap();
        let output = i3status_rs_as(link.to_str().unwrap(), &args, None, true).unwrap();
        assert!(output.status.is_some() && !output.timed_out, "{output:?}");
    }

    #[test]
    fn a_run_past_its_timeout_is_killed() {
        let child = Command::new("/bin/sh")
            .args(["-c", "echo before; exec sleep 10"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let started = Instant::now();
        let output = supervise(child, Duration::from_millis(300));
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!((output.status, output.timed_out), (None, true));
        assert_eq!(text(&output.stdout), "before\n");
    }

    #[test]
    fn output_a_leftover_holds_open_is_not_waited_for() {
        // The program exits at once; a process it left behind keeps its
        // output open past the deadline.
        let child = Command::new("/bin/sh")
            .args(["-c", "sleep 3 & echo lost"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let started = Instant::now();
        let output = supervise(child, Duration::from_millis(500));
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(output.status, Some(0));
        assert!(!output.timed_out);
        assert!(output.stdout.is_empty() && output.stderr.is_empty());
    }
}
