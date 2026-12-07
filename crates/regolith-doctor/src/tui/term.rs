//! The terminal: checking that there is one, raw input on the alternate
//! screen, putting everything back on every way out, and waiting for keys,
//! signals and the end of a scan.
//!
//! Keys are read from standard input and frames written to standard
//! output, which must be the same terminal; no device is opened. Input is
//! read here rather than through crossterm's event reader, so that a
//! terminal that hangs up ends the program instead of leaving it reading
//! an endless stream of errors.

use std::io::{self, Read, Stdout, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ratatui::backend::{Backend, ClearType, CrosstermBackend, WindowSize};
use ratatui::buffer::Cell;
use ratatui::crossterm::cursor::{Hide, Show};
use ratatui::crossterm::execute;
use ratatui::crossterm::style::{Attribute, SetAttribute};
use ratatui::crossterm::terminal::{EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::layout::{Position, Size};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;
use rustix::termios::{self, OptionalActions, Termios};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM, SIGWINCH};

use super::keys::{Decoder, Key};

/// Why the program cannot run on what it was given, if it cannot: both
/// standard input and standard output must be a terminal, and `TERM` must
/// name a terminal that can draw.
pub fn unusable(term: Option<&str>) -> Option<&'static str> {
    if !termios::isatty(io::stdin()) || !termios::isatty(io::stdout()) {
        return Some(
            "tui needs a terminal on standard input and standard output; use `regolith-doctor check` instead",
        );
    }
    match term.map(str::trim) {
        None | Some("") | Some("dumb") => Some(
            "tui needs a terminal that can draw, and TERM is unset, empty or dumb; use `regolith-doctor check` instead",
        ),
        Some(_) => None,
    }
}

/// The line settings the program found, kept where a panic can reach
/// them.
static ORIGINAL: Mutex<Option<Termios>> = Mutex::new(None);

/// Whether the terminal is still in the front end's hands.
fn is_active() -> bool {
    original().is_some()
}

/// The saved line settings. Nothing panics while holding the lock, and if
/// something did, the settings would still be the ones saved.
fn original() -> std::sync::MutexGuard<'static, Option<Termios>> {
    ORIGINAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Puts the terminal back: the screen and cursor first, then the line
/// settings exactly as they were. Errors are ignored, since the terminal
/// may be gone. Does nothing once done.
fn restore() {
    let original = original().take();
    let Some(original) = original else {
        return;
    };
    let mut out = io::stdout();
    let _ = execute!(
        out,
        SetAttribute(Attribute::Reset),
        Show,
        LeaveAlternateScreen
    );
    let _ = out.flush();
    let _ = termios::tcsetattr(io::stdin(), OptionalActions::Now, &original);
}

/// The terminal while the front end runs: raw input, the alternate
/// screen, the cursor hidden. Dropping it puts everything back.
pub struct Session {
    _private: (),
}

impl Session {
    /// Saves the line settings, then switches to raw input and the
    /// alternate screen. A panic from here on puts the terminal back
    /// before its message is printed.
    pub fn start() -> io::Result<Session> {
        let original = termios::tcgetattr(io::stdin())?;
        let mut raw = original.clone();
        raw.make_raw();
        *self::original() = Some(original);
        let session = Session { _private: () };
        let main = std::thread::current().id();
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if std::thread::current().id() == main {
                restore();
                previous(info);
            } else if !is_active() {
                previous(info);
            }
            // A panic elsewhere while the screen is up is caught by its
            // thread and reported on the screen; its message would garble
            // the frame.
        }));
        termios::tcsetattr(io::stdin(), OptionalActions::Now, &raw)?;
        execute!(io::stdout(), EnterAlternateScreen, Hide)?;
        Ok(session)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        restore();
    }
}

/// The size of the terminal on standard output.
fn window() -> io::Result<termios::Winsize> {
    Ok(termios::tcgetwinsize(io::stdout())?)
}

/// The window size ratatui asks for: columns and rows, and pixels.
fn window_size(size: termios::Winsize) -> WindowSize {
    WindowSize {
        columns_rows: Size::new(size.ws_col, size.ws_row),
        pixels: Size::new(size.ws_xpixel, size.ws_ypixel),
    }
}

/// ratatui's crossterm backend, with the size read from standard output
/// itself (crossterm would open the controlling terminal for it).
pub struct Screen<W: Write = Stdout> {
    inner: CrosstermBackend<W>,
}

impl Screen {
    pub fn new() -> Screen {
        Screen::to(io::stdout())
    }
}

impl<W: Write> Screen<W> {
    /// Frames written to `out` (standard output, or a buffer in tests).
    fn to(out: W) -> Screen<W> {
        Screen {
            inner: CrosstermBackend::new(out),
        }
    }
}

impl<W: Write> Backend for Screen<W> {
    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        self.inner.draw(content)
    }

    fn hide_cursor(&mut self) -> io::Result<()> {
        self.inner.hide_cursor()
    }

    fn show_cursor(&mut self) -> io::Result<()> {
        self.inner.show_cursor()
    }

    fn get_cursor_position(&mut self) -> io::Result<Position> {
        // Asking the terminal would mean reading its answer from the
        // input; a full-screen front end never needs to.
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the cursor position is not queried",
        ))
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
        self.inner.set_cursor_position(position)
    }

    fn clear(&mut self) -> io::Result<()> {
        self.inner.clear()
    }

    fn clear_region(&mut self, clear_type: ClearType) -> io::Result<()> {
        self.inner.clear_region(clear_type)
    }

    fn size(&self) -> io::Result<Size> {
        let size = window()?;
        Ok(Size::new(size.ws_col, size.ws_row))
    }

    fn window_size(&mut self) -> io::Result<WindowSize> {
        window().map(window_size)
    }

    fn flush(&mut self) -> io::Result<()> {
        Backend::flush(&mut self.inner)
    }
}

/// A signal that ends the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    Interrupt,
    Terminate,
    Hangup,
}

impl Stop {
    /// The exit status: 128 plus the signal's number.
    pub fn status(self) -> u8 {
        match self {
            Stop::Interrupt => 130,
            Stop::Terminate => 143,
            Stop::Hangup => 129,
        }
    }
}

/// What happened while the program waited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Key(Key),
    /// The window size changed.
    Resize,
    /// Another thread has news (a scan finished).
    Wake,
    /// A signal or the terminal going away ends the program.
    Stop(Stop),
}

/// How long to wait for the rest of a sequence after an `ESC`.
const ESCAPE_WAIT: Duration = Duration::from_millis(40);

/// Waits for input, signals and wake-ups.
pub struct Input {
    decoder: Decoder,
    waker: UnixStream,
    wake_reader: UnixStream,
    interrupted: Arc<AtomicBool>,
    terminated: Arc<AtomicBool>,
    hung_up: Arc<AtomicBool>,
    resized: Arc<AtomicBool>,
}

impl Input {
    /// Catches SIGINT, SIGTERM, SIGHUP and SIGWINCH from now on: each sets
    /// its flag and wakes [`Input::wait`].
    pub fn new() -> io::Result<Input> {
        let (wake_reader, waker) = UnixStream::pair()?;
        wake_reader.set_nonblocking(true)?;
        waker.set_nonblocking(true)?;
        let input = Input {
            decoder: Decoder::default(),
            waker,
            wake_reader,
            interrupted: Arc::new(AtomicBool::new(false)),
            terminated: Arc::new(AtomicBool::new(false)),
            hung_up: Arc::new(AtomicBool::new(false)),
            resized: Arc::new(AtomicBool::new(false)),
        };
        for (signal, flag) in [
            (SIGINT, &input.interrupted),
            (SIGTERM, &input.terminated),
            (SIGHUP, &input.hung_up),
            (SIGWINCH, &input.resized),
        ] {
            signal_hook::flag::register(signal, Arc::clone(flag))?;
            signal_hook::low_level::pipe::register(signal, input.waker.try_clone()?)?;
        }
        Ok(input)
    }

    /// A handle another thread uses to wake [`Input::wait`].
    pub fn waker(&self) -> io::Result<Waker> {
        Ok(Waker(self.waker.try_clone()?))
    }

    /// Waits until something happens and returns it all. A terminal that
    /// hangs up, or whose input fails, is reported as [`Stop::Hangup`].
    pub fn wait(&mut self) -> Vec<Event> {
        loop {
            let timeout = if self.decoder.is_pending() {
                i32::try_from(ESCAPE_WAIT.as_millis()).unwrap_or(i32::MAX)
            } else {
                -1
            };
            let stdin = io::stdin();
            let (input_ready, input_gone, woken) = {
                let mut fds = [
                    PollFd::new(&stdin, PollFlags::IN),
                    PollFd::new(&self.wake_reader, PollFlags::IN),
                ];
                match poll(&mut fds, timeout) {
                    Ok(_) => {}
                    Err(Errno::INTR) => continue,
                    Err(_) => return vec![Event::Stop(Stop::Hangup)],
                }
                let input = fds[0].revents();
                (
                    input.contains(PollFlags::IN),
                    input.intersects(PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL),
                    fds[1].revents().contains(PollFlags::IN),
                )
            };
            let mut events = Vec::new();
            if woken {
                self.drain_wakes();
            }
            if let Some(stop) = self.stop() {
                return vec![Event::Stop(stop)];
            }
            if self.resized.swap(false, Ordering::SeqCst) {
                events.push(Event::Resize);
            }
            if woken {
                events.push(Event::Wake);
            }
            if input_ready {
                let mut buf = [0u8; 1024];
                match rustix::io::read(stdin.as_fd(), &mut buf) {
                    Ok(0) => return vec![Event::Stop(Stop::Hangup)],
                    Ok(n) => {
                        events.extend(self.decoder.feed(&buf[..n]).into_iter().map(Event::Key))
                    }
                    Err(Errno::INTR | Errno::AGAIN) => {}
                    Err(_) => return vec![Event::Stop(Stop::Hangup)],
                }
            } else if input_gone {
                return vec![Event::Stop(Stop::Hangup)];
            } else if !woken && self.decoder.is_pending() {
                events.extend(self.decoder.flush().into_iter().map(Event::Key));
            }
            if !events.is_empty() {
                return events;
            }
        }
    }

    /// A signal that ends the program, if one came.
    fn stop(&self) -> Option<Stop> {
        if self.terminated.load(Ordering::SeqCst) {
            Some(Stop::Terminate)
        } else if self.interrupted.load(Ordering::SeqCst) {
            Some(Stop::Interrupt)
        } else if self.hung_up.load(Ordering::SeqCst) {
            Some(Stop::Hangup)
        } else {
            None
        }
    }

    fn drain_wakes(&mut self) {
        let mut buf = [0u8; 64];
        while matches!(self.wake_reader.read(&mut buf), Ok(n) if n > 0) {}
    }
}

/// Wakes the waiting [`Input`] from another thread.
pub struct Waker(UnixStream);

impl Waker {
    pub fn wake(&mut self) {
        // A full pipe already holds a wake-up.
        let _ = self.0.write(&[1]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cursor_position_is_never_asked_and_sizes_come_whole() {
        let mut screen = Screen::new();
        let error = screen.get_cursor_position().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        assert_eq!(
            window_size(termios::Winsize {
                ws_row: 30,
                ws_col: 100,
                ws_xpixel: 800,
                ws_ypixel: 600,
            }),
            WindowSize {
                columns_rows: Size::new(100, 30),
                pixels: Size::new(800, 600),
            }
        );
        // The tests' standard output is no terminal: its size cannot be read.
        assert!(screen.window_size().is_err() || termios::isatty(io::stdout()));
    }

    /// A writer whose bytes the test keeps.
    #[derive(Clone, Default)]
    struct Shared(std::rc::Rc<std::cell::RefCell<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn cursor_and_clearing_go_out_as_escape_sequences() {
        let out = Shared::default();
        let mut screen = Screen::to(out.clone());
        screen.show_cursor().unwrap();
        screen.set_cursor_position(Position::new(3, 4)).unwrap();
        screen.clear().unwrap();
        Backend::flush(&mut screen).unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.0.borrow()),
            "\x1b[?25h\x1b[5;4H\x1b[2J"
        );
    }

    #[test]
    fn each_signal_ends_with_its_own_status() {
        let statuses: Vec<u8> = [Stop::Interrupt, Stop::Terminate, Stop::Hangup]
            .into_iter()
            .map(Stop::status)
            .collect();
        assert_eq!(statuses, [130, 143, 129]);
    }
}
