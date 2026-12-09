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
        Console::start_with(root, term, &[])
    }

    /// [`Console::start`] with more arguments before `tui`.
    fn start_with(root: &str, term: &str, args: &[&str]) -> Option<Console> {
        Console::start_env(root, term, args, &[])
    }

    /// [`Console::start_with`] with more variables in the environment.
    fn start_env(root: &str, term: &str, args: &[&str], env: &[(&str, &str)]) -> Option<Console> {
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
            .args(["--root", root])
            .args(args)
            .arg("tui")
            .env_clear()
            // Under a coverage run, the profile file of the instrumented binary.
            .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
            .env("TERM", term)
            .env("LANG", "C.UTF-8")
            .envs(env.iter().copied())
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

    /// The screen the output draws, line by line: the terminal's own
    /// work, for what the front end sends (cursor moves, clearing,
    /// attributes and text).
    fn screen(&self) -> Vec<String> {
        let mut grid = vec![vec![' '; 200]; 60];
        let (mut row, mut col) = (0usize, 0usize);
        let text = self.text();
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            match c {
                '\x1b' => {
                    if chars.next() == Some('[') {
                        let mut params = String::new();
                        let mut last = ' ';
                        for c in chars.by_ref() {
                            if c.is_ascii_alphabetic() || c == '~' {
                                last = c;
                                break;
                            }
                            params.push(c);
                        }
                        let numbers: Vec<usize> = params
                            .trim_start_matches('?')
                            .split(';')
                            .map(|n| n.parse().unwrap_or(1))
                            .collect();
                        match last {
                            'H' => {
                                row = numbers[0].saturating_sub(1);
                                col = numbers.get(1).copied().unwrap_or(1).saturating_sub(1);
                            }
                            'J' if params == "2" => grid = vec![vec![' '; 200]; 60],
                            'h' if params == "?1049" => grid = vec![vec![' '; 200]; 60],
                            _ => {}
                        }
                    }
                }
                '\r' => col = 0,
                '\n' => row += 1,
                c if !c.is_control() => {
                    if row < 60 && col < 200 {
                        grid[row][col] = c;
                    }
                    col += 1;
                }
                _ => {}
            }
        }
        grid.into_iter()
            .map(|line| line.into_iter().collect::<String>().trim_end().to_owned())
            .collect()
    }

    /// Waits until a line of the screen holds `needle`.
    fn wait_screen(&self, needle: &str) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !self.screen().iter().any(|line| line.contains(needle)) {
            assert!(
                Instant::now() < deadline,
                "no {needle:?} on {:#?}",
                self.screen()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Waits until no line of the screen holds `needle`.
    fn wait_screen_without(&self, needle: &str) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while self.screen().iter().any(|line| line.contains(needle)) {
            assert!(
                Instant::now() < deadline,
                "{needle:?} still on {:#?}",
                self.screen()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Sends the program a signal, by name.
    fn signal(&self, name: &str) {
        let status = Command::new("kill")
            .arg(format!("-{name}"))
            .arg(self.child.id().to_string())
            .status()
            .expect("kill runs");
        assert!(status.success());
    }

    /// Makes the terminal `cols` x `rows` and tells the program, as a
    /// terminal emulator does.
    fn resize(&self, cols: u16, rows: u16) {
        let size = Winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        termios::tcsetwinsize(&self.slave, size).expect("set the size");
        self.signal("WINCH");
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
        // The program has ended, but what it wrote last can still be on
        // its way through the terminal to the reader.
        let restored = |text: &str| {
            text.rfind("\x1b[?1049l") > text.find("\x1b[?1049h")
                && text.rfind("\x1b[?25h") > text.rfind("\x1b[?25l")
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while !restored(&self.text()) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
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

/// A system tree, removed on drop: Ubuntu 26.04 with Regolith, a source
/// whose suite is old (a guided fix), one with `trusted=yes` (a guided
/// fix) and a user's resource file with an old prefix (a fix applied
/// without asking).
struct Tree(PathBuf);

const LIST: &str = "etc/apt/sources.list.d/regolith.list";
const TRUSTED: &str = "etc/apt/sources.list.d/extra.list";
const USER_FILE: &str = "home/user/.config/regolith3/Xresources";

impl Tree {
    fn new(name: &str) -> Tree {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("tui-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let tree = Tree(dir);
        let archive = "https://archive.regolith-desktop.com/ubuntu/stable";
        tree.file(
            "etc/os-release",
            "ID=ubuntu\nVERSION_ID=\"26.04\"\nVERSION_CODENAME=resolute\n",
        );
        tree.file("etc/regolith/version", "REGOLITH_VERSION=3.5\n");
        tree.file(
            "var/lib/dpkg/status",
            "Package: dpkg\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.23.7\n\nPackage: regolith-session-common\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.3.1-1-1regolith-resolute\n",
        );
        tree.file(LIST, &format!("deb [arch=amd64] {archive} plucky v3.5\n"));
        tree.file(
            TRUSTED,
            &format!("deb [trusted=yes] {archive} resolute v3.5\n"),
        );
        tree.file(
            "etc/regolith/i3/config",
            "set_from_resource $gaps wm.gaps.inner.size 5\n",
        );
        tree.file(
            "usr/share/regolith-look/default/root",
            "regolith.look: default\n",
        );
        tree.file(USER_FILE, "i3-wm.gaps.inner.size: 8\n");
        tree
    }

    fn file(&self, path: &str, text: &str) {
        let host = self.0.join(path);
        std::fs::create_dir_all(host.parent().unwrap()).unwrap();
        std::fs::write(host, text).unwrap();
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.0.join(path)).unwrap()
    }

    fn root(&self) -> &str {
        self.0.to_str().unwrap()
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_fix_is_chosen_applied_and_undone_from_the_keyboard() {
    let tree = Tree::new("apply");
    let Some(mut console) =
        Console::start_with(tree.root(), "xterm-256color", &["--home", "/home/user"])
    else {
        return;
    };
    console.wait_screen(SCANNED);
    // The Fixes screen: the second row is APT-010's guided fix.
    console.send(b"2");
    console.wait_screen("┌Plan");
    console.send(b"j ");
    console.wait_screen("APT-010 chosen");
    console.send(b"a");
    console.wait_screen("Apply the chosen fixes? [y/N]");
    console.send(b"y");
    console.wait_screen("Applied the chosen fixes in 2 transactions");
    // Keys are dropped while the scan after the apply runs.
    console.wait_screen(SCANNED);
    console.wait_screen("┌Result");
    assert!(!tree.read(TRUSTED).contains("trusted=yes"));
    assert!(tree.read(LIST).contains(" plucky "));
    assert_eq!(tree.read(USER_FILE), "wm.gaps.inner.size: 8\n");
    // The History screen: undo the selected transaction.
    console.send(b"3");
    console.wait_screen("┌Transactions");
    console.send(b"u");
    console.wait_screen("? [y/N]");
    console.send(b"y");
    console.wait_screen(" undone");
    console.wait_screen(SCANNED);
    let undone = tree.read(TRUSTED).contains("trusted=yes") as u8
        + u8::from(tree.read(USER_FILE) == "i3-wm.gaps.inner.size: 8\n");
    assert_eq!(undone, 1, "one of the two transactions is undone");
    console.send(b"q");
    assert_eq!(console.exit(Duration::from_secs(10)).code(), Some(0));
    console.assert_restored();
}

#[test]
fn keys_rescans_a_root_gone_escape_and_the_key_table() {
    let tree = Tree::new("rescan");
    let Some(mut console) = Console::start(tree.root(), "xterm-256color") else {
        return;
    };
    console.wait_screen(SCANNED);
    // A lone Escape is a key of its own once nothing follows it.
    console.send(b"\x1b");
    std::thread::sleep(Duration::from_millis(200));
    console.send(b"?");
    console.wait_screen("┌Keys");
    console.send(b"x");
    // A rescan after the file APT-010 judges is fixed by hand: its finding
    // goes away. (The scan may be over before a frame shows it running.)
    console.wait_screen("APT-010 ");
    let archive = "https://archive.regolith-desktop.com/ubuntu/stable";
    tree.file(TRUSTED, &format!("deb {archive} resolute v3.5\n"));
    console.send(b"r");
    console.wait_screen_without("APT-010 ");
    console.wait_screen(SCANNED);
    // The root goes away: the next scan says the checks could not run.
    std::fs::rename(&tree.0, tree.0.with_extension("away")).unwrap();
    console.send(b"r");
    console.wait_screen("The checks could not run: ");
    std::fs::rename(tree.0.with_extension("away"), &tree.0).unwrap();
    console.send(b"q");
    assert_eq!(console.exit(Duration::from_secs(10)).code(), Some(0));
}

#[test]
fn a_smaller_window_is_redrawn_and_signals_end_it_with_their_status() {
    let root = fixture("ubuntu-noble");
    let root = root.to_str().unwrap();
    for (signal, status) in [("TERM", 143), ("INT", 130), ("HUP", 129)] {
        // NO_COLOR set to anything but nothing turns colour off.
        let Some(mut console) = Console::start_env(root, "xterm", &[], &[("NO_COLOR", "1")]) else {
            return;
        };
        console.wait_screen(SCANNED);
        assert!(!console.text().contains("\x1b[38;5;"), "no colour");
        if signal == "TERM" {
            console.resize(70, 20);
            console.wait_screen("Too small: 70x20; 80x24 required");
        }
        console.signal(signal);
        assert_eq!(
            console.exit(Duration::from_secs(10)).code(),
            Some(status),
            "{signal}"
        );
        console.assert_restored();
    }
}

#[test]
fn a_root_that_cannot_be_opened_is_refused_before_the_terminal() {
    let root = fixture("no-such-root");
    let out = doctor(&["--root", root.to_str().unwrap(), "tui"]);
    assert_eq!(out.status.code(), Some(3));
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("no-such-root"), "{stderr}");
}
