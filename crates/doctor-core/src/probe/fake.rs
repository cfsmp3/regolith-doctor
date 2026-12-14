//! Stand-ins for a running session in the probes' tests: a window manager
//! answering i3 IPC, a session bus answering D-Bus calls and an X server
//! answering the connection setup and `GetProperty`, or the requests that
//! describe its screen and monitors, each on a socket of
//! its own and for as many connections as the code under test opens.

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;

use super::dbus::tests::{read_call, reply, try_read_call};
use super::dbus::{Address, Message};
use super::ipc::tests::{frame, try_read_request};
use crate::testutil::TempTree;

const METHOD_RETURN: u8 = 2;
const ERROR: u8 = 3;
const SIGNAL: u8 = 4;
const FIELD_PATH: u8 = 1;
const FIELD_INTERFACE: u8 = 2;
const FIELD_MEMBER: u8 = 3;
const FIELD_ERROR_NAME: u8 = 4;

/// A window manager on `ipc.sock` in a directory of its own. `answer`
/// gets each request's type and payload and returns the reply's payload,
/// or `None` to close the connection without one.
pub(crate) fn wm(
    answer: impl Fn(u32, &[u8]) -> Option<Vec<u8>> + Send + Sync + 'static,
) -> (TempTree, PathBuf) {
    let dir = TempTree::new();
    let path = dir.path("ipc.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let answer = Arc::new(answer);
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let answer = Arc::clone(&answer);
            thread::spawn(move || {
                // A client that hung up ends the connection.
                while let Some((kind, payload)) = try_read_request(&mut stream) {
                    match answer(kind, &payload) {
                        Some(reply) => stream.write_all(&frame(kind, &reply)).unwrap(),
                        None => return,
                    }
                }
            });
        }
    });
    (dir, path)
}

/// A D-Bus body under construction: its signature and its bytes, marshalled
/// little-endian. The body starts 8-aligned in the message, so alignment
/// within it is alignment in the message.
#[derive(Debug, Clone, Default)]
pub(crate) struct Body {
    signature: String,
    bytes: Vec<u8>,
}

impl Body {
    pub(crate) fn new() -> Body {
        Body::default()
    }

    fn pad(&mut self, to: usize) {
        while self.bytes.len() % to != 0 {
            self.bytes.push(0);
        }
    }

    fn put_u32(&mut self, n: u32) {
        self.pad(4);
        self.bytes.extend_from_slice(&n.to_le_bytes());
    }

    fn put_str(&mut self, s: &str) {
        self.put_u32(s.len() as u32);
        self.bytes.extend_from_slice(s.as_bytes());
        self.bytes.push(0);
    }

    fn put_signature(&mut self, s: &str) {
        self.bytes.push(s.len() as u8);
        self.bytes.extend_from_slice(s.as_bytes());
        self.bytes.push(0);
    }

    fn put_strings(&mut self, list: &[&str]) {
        self.put_u32(0);
        let at = self.bytes.len() - 4;
        let start = self.bytes.len();
        for s in list {
            self.put_str(s);
        }
        let length = (self.bytes.len() - start) as u32;
        self.bytes[at..at + 4].copy_from_slice(&length.to_le_bytes());
    }

    /// An `s`.
    pub(crate) fn s(mut self, s: &str) -> Body {
        self.signature.push('s');
        self.put_str(s);
        self
    }

    /// An `o`.
    pub(crate) fn o(mut self, s: &str) -> Body {
        self.signature.push('o');
        self.put_str(s);
        self
    }

    /// A `u`.
    pub(crate) fn u(mut self, n: u32) -> Body {
        self.signature.push('u');
        self.put_u32(n);
        self
    }

    /// An `as`.
    pub(crate) fn strings(mut self, list: &[&str]) -> Body {
        self.signature.push_str("as");
        self.put_strings(list);
        self
    }

    /// A `v` holding a `u`, inside `depth` more variants.
    pub(crate) fn variant_u(mut self, n: u32, depth: usize) -> Body {
        self.signature.push('v');
        for _ in 0..depth {
            self.put_signature("v");
        }
        self.put_signature("u");
        self.put_u32(n);
        self
    }

    /// A `v` holding an `s`.
    pub(crate) fn variant_s(mut self, s: &str) -> Body {
        self.signature.push('v');
        self.put_signature("s");
        self.put_str(s);
        self
    }

    /// A `v` holding an `as`.
    pub(crate) fn variant_strings(mut self, list: &[&str]) -> Body {
        self.signature.push('v');
        self.put_signature("as");
        self.put_strings(list);
        self
    }
}

/// What the stand-in bus does about one call.
#[derive(Debug, Clone)]
pub(crate) enum Out {
    /// A method return with this body.
    Return(Body),
    /// An error reply: its name and message.
    Error(&'static str, &'static str),
    /// A signal: object path, interface, member and body.
    Signal(&'static str, &'static str, &'static str, Body),
    /// Hang up.
    HangUp,
}

/// Reads the client's `EXTERNAL` authentication line and answers it with
/// `answer` (`OK <guid>` accepts it); after an `OK`, reads `BEGIN`.
pub(crate) fn authenticate(stream: &mut UnixStream, answer: &str) {
    let mut nul = [0u8; 1];
    stream.read_exact(&mut nul).unwrap();
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        let mut b = [0u8; 1];
        stream.read_exact(&mut b).unwrap();
        line.push(b[0]);
    }
    let text = String::from_utf8(line).unwrap();
    assert!(text.starts_with("AUTH EXTERNAL "), "{text}");
    stream.write_all(answer.as_bytes()).unwrap();
    if answer.starts_with("OK ") {
        let mut begin = [0u8; 7];
        stream.read_exact(&mut begin).unwrap();
        assert_eq!(&begin, b"BEGIN\r\n");
    }
}

/// Sends what `out` says in answer to `call`; false after a hang-up.
fn send(stream: &mut UnixStream, call: &Message, out: Out) -> bool {
    let bytes = match out {
        Out::Return(body) => reply(
            false,
            METHOD_RETURN,
            call.serial,
            &[],
            &body.signature,
            &body.bytes,
        ),
        Out::Error(name, message) => {
            let body = Body::new().s(message);
            reply(
                false,
                ERROR,
                call.serial,
                &[(FIELD_ERROR_NAME, "s", name)],
                &body.signature,
                &body.bytes,
            )
        }
        Out::Signal(path, interface, member, body) => reply(
            false,
            SIGNAL,
            0,
            &[
                (FIELD_PATH, "o", path),
                (FIELD_INTERFACE, "s", interface),
                (FIELD_MEMBER, "s", member),
            ],
            &body.signature,
            &body.bytes,
        ),
        Out::HangUp => {
            let _ = stream.shutdown(std::net::Shutdown::Both);
            return false;
        }
    };
    stream.write_all(&bytes).is_ok()
}

/// A session bus on `bus` in a directory of its own, accepting any number
/// of connections. Each one is authenticated, gets `:1.42` for its
/// `Hello`, and then `answer` decides what each call gets, in order: no
/// element means no reply at all.
pub(crate) fn bus(
    answer: impl Fn(&Message) -> Vec<Out> + Send + Sync + 'static,
) -> (TempTree, Address) {
    let dir = TempTree::new();
    let path = dir.path("bus");
    let listener = UnixListener::bind(&path).unwrap();
    let answer = Arc::new(answer);
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let answer = Arc::clone(&answer);
            thread::spawn(move || {
                authenticate(&mut stream, "OK 0123456789abcdef\r\n");
                let hello = read_call(&mut stream);
                assert_eq!(hello.member.as_deref(), Some("Hello"));
                send(&mut stream, &hello, Out::Return(Body::new().s(":1.42")));
                while let Some(call) = try_read_call(&mut stream) {
                    for out in answer(&call) {
                        if !send(&mut stream, &call, out) {
                            return;
                        }
                    }
                }
            });
        }
    });
    (dir, Address::Path(path))
}

/// A bus that rejects every client's authentication.
pub(crate) fn refusing_bus() -> (TempTree, Address) {
    let dir = TempTree::new();
    let path = dir.path("bus");
    let listener = UnixListener::bind(&path).unwrap();
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            authenticate(&mut stream, "REJECTED EXTERNAL\r\n");
        }
    });
    (dir, Address::Path(path))
}

/// A bus that accepts connections and never says a word.
pub(crate) fn silent_bus() -> (TempTree, Address) {
    let dir = TempTree::new();
    let path = dir.path("bus");
    let listener = UnixListener::bind(&path).unwrap();
    thread::spawn(move || {
        let _held: Vec<UnixStream> = listener.incoming().flatten().collect();
    });
    (dir, Address::Path(path))
}

/// `DBUS_SESSION_BUS_ADDRESS` for the stand-in bus in `dir`.
pub(crate) fn address_variable(dir: &TempTree) -> std::ffi::OsString {
    format!("unix:path={}", dir.path("bus").display()).into()
}

/// The member a call names, for matching.
pub(crate) fn member(call: &Message) -> &str {
    call.member.as_deref().unwrap_or_default()
}

/// The string argument `n` of a call, empty when there is none.
pub(crate) fn arg(call: &Message, n: usize) -> &str {
    call.body
        .get(n)
        .and_then(super::dbus::Value::as_str)
        .unwrap_or_default()
}

/// What the stand-in X server does with each connection.
#[derive(Debug, Clone, Copy)]
pub(crate) enum X {
    /// Accepts it; the root window's `RESOURCE_MANAGER` is this value
    /// (`None`: not set).
    Property(Option<&'static [u8]>),
    /// Accepts it and describes this screen.
    Screen(super::x11::tests::FakeScreen),
    /// Closes it straight away.
    Close,
    /// Holds it open and says nothing.
    Silent,
}

/// An X server on the abstract socket of a display number of its own,
/// treating every connection as `mode` says. Returns the display number.
pub(crate) fn x_server(mode: X) -> u32 {
    use std::os::linux::net::SocketAddrExt;
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let number = 40000 + (std::process::id() % 1000) * 20 + NEXT.fetch_add(1, Ordering::Relaxed);
    let name = format!("/tmp/.X11-unix/X{number}");
    let address = std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes()).unwrap();
    let listener = UnixListener::bind_addr(&address).unwrap();
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            thread::spawn(move || serve_x(&mut stream, mode));
        }
    });
    number
}

/// What the stand-in X server does with one connection.
fn serve_x(stream: &mut UnixStream, mode: X) {
    match mode {
        X::Property(value) => super::x11::tests::serve_on(stream, value, 64),
        X::Screen(screen) => super::x11::tests::serve_screen(stream, screen),
        X::Close => {
            // After the setup request, so that the client reads the
            // close rather than failing to write.
            let mut setup = [0u8; 12];
            stream.read_exact(&mut setup).unwrap();
            let name = u16::from_le_bytes([setup[6], setup[7]]) as usize;
            let data = u16::from_le_bytes([setup[8], setup[9]]) as usize;
            let mut auth = vec![0u8; name.div_ceil(4) * 4 + data.div_ceil(4) * 4];
            stream.read_exact(&mut auth).unwrap();
        }
        X::Silent => {
            let mut rest = Vec::new();
            let _ = stream.read_to_end(&mut rest);
        }
    }
}
