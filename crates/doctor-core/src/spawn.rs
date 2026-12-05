//! The programs the doctor may start besides the journal reader, and how
//! it starts them.
//!
//! Exactly five programs, each in one shape:
//!
//! | Program | Arguments | Environment |
//! |---|---|---|
//! | `/usr/bin/i3` | `-C -V -c <root configuration or its copy>` | `HOME`, `XDG_RUNTIME_DIR=<private dir>` |
//! | `/usr/bin/sway` | `-C -d -c <root configuration or its copy>` | `HOME`, `XDG_RUNTIME_DIR=<private dir>`, `WLR_BACKENDS=headless`, `WLR_RENDERER=pixman` |
//! | `/usr/bin/bash` | `-n <file>` | none |
//! | `/usr/bin/dash` | `-n <file>` | none |
//! | `/usr/bin/fc-match` | `[-f <format>] <pattern>` | `HOME`, `XDG_CACHE_HOME=<private dir>` |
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

use std::collections::hash_map::RandomState;
use std::fs::DirBuilder;
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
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
        program: &'static str,
        /// What went wrong.
        error: io::Error,
    },
}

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
            if let Some(parent) = path.parent() {
                DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(parent)?;
            }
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
        |command, private| {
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
        |command, private| {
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

/// `bash -n <file>` or `dash -n <file>`, with an empty environment.
pub fn parse_shell(shell: Program, file: &str) -> Result<Output, RunError> {
    debug_assert!(matches!(shell, Program::Bash | Program::Dash));
    run(shell, &["-n", file], |_, _| {})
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
    run(Program::FcMatch, &args, |command, private| {
        if let Some(home) = home {
            command.env("HOME", home);
        }
        command.env("XDG_CACHE_HOME", private);
    })
}

/// A private directory, removed with its contents when dropped.
#[derive(Debug)]
struct PrivateDir(PathBuf);

impl PrivateDir {
    /// Makes a fresh `/tmp/regolith-doctor-XXXXXX` with mode 0700.
    fn new() -> Result<PrivateDir, RunError> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let mut last = None;
        for _ in 0..64 {
            let path = Path::new(PRIVATE_PARENT).join(format!(
                "{PRIVATE_PREFIX}{}",
                suffix(COUNTER.fetch_add(1, Ordering::Relaxed))
            ));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {
                    // The umask may have taken bits away; the directory is
                    // the user's alone either way.
                    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
                        .map_err(RunError::NoTmp)?;
                    return Ok(PrivateDir(path));
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last = Some(e),
                Err(e) => return Err(RunError::NoTmp(e)),
            }
        }
        Err(RunError::NoTmp(last.unwrap_or_else(|| {
            io::Error::new(io::ErrorKind::AlreadyExists, "no free name")
        })))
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
    if let Ok(now) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        hasher.write_u128(now.as_nanos());
    }
    let mut bits = hasher.finish();
    (0..6)
        .map(|_| {
            let c = CHARS[(bits % CHARS.len() as u64) as usize];
            bits /= CHARS.len() as u64;
            char::from(c)
        })
        .collect()
}

/// Runs `program` with `args` in a fresh private directory; `env` adds
/// the program's environment, given the private directory.
fn run(
    program: Program,
    args: &[&str],
    env: impl FnOnce(&mut Command, &Path),
) -> Result<Output, RunError> {
    checker_or_run(program, args, None, env)
}

/// Runs a window manager's checker: `args`, then the configuration path
/// `config` gives once staged.
fn checker(
    program: Program,
    args: &[&str],
    config: Input<'_>,
    env: impl FnOnce(&mut Command, &Path),
) -> Result<Output, RunError> {
    checker_or_run(program, args, Some(config), env)
}

fn checker_or_run(
    program: Program,
    args: &[&str],
    config: Option<Input<'_>>,
    env: impl FnOnce(&mut Command, &Path),
) -> Result<Output, RunError> {
    let private = PrivateDir::new()?;
    let mut command = Command::new(program.path());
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
        program: program.path(),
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
        if let Some(mut stream) = stream {
            let _ = stream.read_to_end(&mut out);
        }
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
mod tests {
    use super::*;

    #[test]
    fn suffixes_are_six_safe_characters_and_differ() {
        let a = suffix(1);
        let b = suffix(2);
        assert_eq!(a.len(), 6);
        assert!(a.bytes().all(|c| c.is_ascii_alphanumeric()));
        assert_ne!(a, b);
    }

    #[test]
    fn the_five_programs_have_fixed_paths() {
        assert_eq!(Program::I3.path(), "/usr/bin/i3");
        assert_eq!(Program::Sway.path(), "/usr/bin/sway");
        assert_eq!(Program::Bash.path(), "/usr/bin/bash");
        assert_eq!(Program::Dash.path(), "/usr/bin/dash");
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
    }
}
