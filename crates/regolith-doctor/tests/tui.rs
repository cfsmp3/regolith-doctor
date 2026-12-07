//! End-to-end tests of `regolith-doctor tui`: the refusals, and on a
//! pseudo-terminal the first screen, the ways out and what the terminal is
//! left in. The pseudo-terminal tests skip when the system offers none.

use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rustix::fs::OFlags;
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{self, Termios, Winsize};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/env-001")
        .join(name)
}

fn doctor(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
        .args(args)
        .env("TERM", "xterm-256color")
        .output()
        .expect("binary runs")
}

#[test]
fn without_a_terminal_it_refuses_and_writes_nothing_to_stdout() {
    let root = fixture("ubuntu-noble");
    let out = doctor(&["--root", root.to_str().unwrap(), "tui"]);
    assert_eq!(out.status.code(), Some(3));
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    assert!(stderr.contains("regolith-doctor check"), "{stderr}");
}

#[test]
fn json_user_and_bad_snapshots_are_answered_before_the_terminal() {
    let root = fixture("ubuntu-noble");
    let root = root.to_str().unwrap();
    let out = doctor(&["--root", root, "--json", "tui"]);
    assert_eq!(out.status.code(), Some(3));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--json"));

    let out = doctor(&["--root", root, "--user", "someone", "tui"]);
    assert_eq!(out.status.code(), Some(4));
    assert!(out.stdout.is_empty());

    let missing = fixture("no-such-snapshot");
    let out = doctor(&[
        "--root",
        root,
        "--snapshot",
        missing.to_str().unwrap(),
        "tui",
    ]);
    assert_eq!(out.status.code(), Some(3));
    assert!(out.stdout.is_empty());
}

/// The console on a pseudo-terminal of 100x30, with everything it writes
/// collected.
struct Console {
    master: Option<File>,
    reading: Option<(JoinHandle<()>, Arc<AtomicBool>)>,
    slave: File,
    child: Child,
    output: Arc<Mutex<Vec<u8>>>,
    before: Termios,
}

impl Console {
    /// Starts the console on the fixture `root`, or returns `None` when
    /// the system has no pseudo-terminals.
    fn start(root: &str, term: &str) -> Option<Console> {
        let master = match openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC) {
            Ok(master) => master,
            Err(e) => {
                eprintln!("skipped: no pseudo-terminal ({e})");
                return None;
            }
        };
        grantpt(&master).expect("grantpt");
        unlockpt(&master).expect("unlockpt");
        let name = ptsname(&master, Vec::new()).expect("ptsname");
        let slave = rustix::fs::open(
            name.as_c_str(),
            OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )
        .expect("open the slave side");
        let slave = File::from(slave);
        let size = Winsize {
            ws_row: 30,
            ws_col: 100,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        termios::tcsetwinsize(&slave, size).expect("set the size");
        let before = termios::tcgetattr(&slave).expect("line settings");
        let child = Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
            .args(["--root", root, "tui"])
            .env_clear()
            // Under a coverage run, the profile file of the instrumented binary.
            .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
            .env("TERM", term)
            .env("LANG", "C.UTF-8")
            .stdin(slave.try_clone().expect("slave"))
            .stdout(slave.try_clone().expect("slave"))
            .stderr(Stdio::piped())
            .spawn()
            .expect("binary runs");
        let master = File::from(master);
        let mut reader = master.try_clone().expect("master");
        rustix::io::ioctl_fionbio(&reader, true).expect("non-blocking master");
        let output = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (sink, stopped) = (Arc::clone(&output), Arc::clone(&stop));
        let reading = std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while !stopped.load(Ordering::SeqCst) {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => sink.lock().unwrap().extend_from_slice(&buf[..n]),
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        Some(Console {
            master: Some(master),
            reading: Some((reading, stop)),
            slave,
            child,
            output,
            before,
        })
    }

    /// Closes every descriptor of the master side: the terminal hangs up,
    /// as when an ssh connection drops.
    fn hang_up(&mut self) {
        if let Some((reading, stop)) = self.reading.take() {
            stop.store(true, Ordering::SeqCst);
            reading.join().expect("reader thread");
        }
        self.master = None;
    }

    fn output(&self) -> Vec<u8> {
        self.output.lock().unwrap().clone()
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.output()).into_owned()
    }

    /// Waits until the output holds `needle`.
    fn wait_for(&self, needle: &str) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !self.text().contains(needle) {
            assert!(
                Instant::now() < deadline,
                "no {needle:?} in {:?}",
                self.text()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn send(&mut self, bytes: &[u8]) {
        let master = self.master.as_mut().expect("master open");
        master.write_all(bytes).expect("write to the terminal");
    }

    /// Waits for the program to end, killing it after `limit`.
    fn exit(&mut self, limit: Duration) -> ExitStatus {
        let deadline = Instant::now() + limit;
        loop {
            if let Some(status) = self.child.try_wait().expect("wait") {
                return status;
            }
            if Instant::now() > deadline {
                let _ = self.child.kill();
                panic!("still running after {limit:?}; output {:?}", self.text());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Asserts that the terminal is back as it was: the same line
    /// settings, the alternate screen left, the cursor shown again.
    fn assert_restored(&self) {
        let after = termios::tcgetattr(&self.slave).expect("line settings");
        assert_eq!(after.input_modes, self.before.input_modes);
        assert_eq!(after.output_modes, self.before.output_modes);
        assert_eq!(after.control_modes, self.before.control_modes);
        assert_eq!(after.local_modes, self.before.local_modes);
        let text = self.text();
        let entered = text.find("\x1b[?1049h").expect("alternate screen used");
        let left = text.rfind("\x1b[?1049l").expect("alternate screen left");
        assert!(entered < left);
        let hidden = text.rfind("\x1b[?25l").expect("cursor hidden");
        let shown = text.rfind("\x1b[?25h").expect("cursor shown");
        assert!(hidden < shown);
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        // A failed test leaves no program behind.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The text the header shows once the first scan is done; it holds no
/// blank, so it reaches the terminal in one piece.
const SCANNED: &str = "warnings,";

#[test]
fn q_quits_with_zero_and_puts_the_terminal_back() {
    let root = fixture("ubuntu-noble");
    let Some(mut console) = Console::start(root.to_str().unwrap(), "xterm-256color") else {
        return;
    };
    console.wait_for(SCANNED);
    assert!(console.text().contains("Findings"));
    console.send(b"q");
    assert_eq!(console.exit(Duration::from_secs(10)).code(), Some(0));
    console.assert_restored();
}

#[test]
fn ctrl_c_typed_as_a_key_exits_with_130() {
    let root = fixture("ubuntu-noble");
    let Some(mut console) = Console::start(root.to_str().unwrap(), "linux") else {
        return;
    };
    console.wait_for(SCANNED);
    console.send(b"\x03");
    assert_eq!(console.exit(Duration::from_secs(10)).code(), Some(130));
    console.assert_restored();
}

#[test]
fn a_terminal_that_hangs_up_ends_it_with_129() {
    let root = fixture("ubuntu-noble");
    let Some(mut console) = Console::start(root.to_str().unwrap(), "xterm") else {
        return;
    };
    console.wait_for(SCANNED);
    console.hang_up();
    assert_eq!(console.exit(Duration::from_secs(10)).code(), Some(129));
}

#[test]
fn a_dumb_terminal_is_refused_with_nothing_drawn() {
    let root = fixture("ubuntu-noble");
    let Some(mut console) = Console::start(root.to_str().unwrap(), "dumb") else {
        return;
    };
    assert_eq!(console.exit(Duration::from_secs(10)).code(), Some(3));
    let mut stderr = String::new();
    let _ = console
        .child
        .stderr
        .take()
        .expect("stderr")
        .read_to_string(&mut stderr);
    assert!(stderr.contains("regolith-doctor check"), "{stderr}");
    std::thread::sleep(Duration::from_millis(200));
    assert!(console.output().is_empty(), "{:?}", console.text());
}
