//! i3 and sway IPC over the window manager's socket.
//!
//! A message is the 14-byte header (the magic `i3-ipc`, a 32-bit payload
//! length and a 32-bit message type, each in native byte order) followed
//! by the JSON payload. A reply carries its request's type; an event has
//! the high bit of the type set. One request is in flight per connection,
//! and subscriptions use a connection of their own.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::Value;

/// The magic every message starts with.
pub const MAGIC: &[u8; 6] = b"i3-ipc";

/// `RUN_COMMAND`.
pub const RUN_COMMAND: u32 = 0;
/// `GET_WORKSPACES`.
pub const GET_WORKSPACES: u32 = 1;
/// `SUBSCRIBE`.
pub const SUBSCRIBE: u32 = 2;
/// `GET_OUTPUTS`.
pub const GET_OUTPUTS: u32 = 3;
/// `GET_BAR_CONFIG`.
pub const GET_BAR_CONFIG: u32 = 6;
/// `GET_VERSION`.
pub const GET_VERSION: u32 = 7;
/// `GET_CONFIG`.
pub const GET_CONFIG: u32 = 9;
/// `GET_BINDING_STATE`.
pub const GET_BINDING_STATE: u32 = 12;

/// The bit that marks an event.
pub const EVENT_BIT: u32 = 0x8000_0000;
/// The workspace event's number.
pub const EVENT_WORKSPACE: u32 = 0;
/// The output event's number.
pub const EVENT_OUTPUT: u32 = 1;

/// The largest payload accepted from a window manager.
const MAX_PAYLOAD: usize = 64 << 20;

/// Why an IPC exchange gave no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcError {
    /// No connection could be made: no socket at the path, or the
    /// connection was refused.
    Unavailable(String),
    /// The answer did not come in time.
    Timeout,
    /// The exchange failed in flight: a closed connection or a malformed
    /// message.
    Failed(String),
}

impl std::fmt::Display for IpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IpcError::Unavailable(why) => write!(f, "cannot connect: {why}"),
            IpcError::Timeout => f.write_str("no answer in time"),
            IpcError::Failed(why) => f.write_str(why),
        }
    }
}

/// One connection to a window manager's IPC socket.
#[derive(Debug)]
pub struct Connection {
    stream: UnixStream,
}

impl Connection {
    /// Connects to the socket at `path`.
    pub fn connect(path: &Path) -> Result<Connection, IpcError> {
        UnixStream::connect(path)
            .map(|stream| Connection { stream })
            .map_err(|e| IpcError::Unavailable(format!("{}: {e}", path.display())))
    }

    /// Sends one message.
    fn send(&mut self, kind: u32, payload: &[u8], deadline: Instant) -> Result<(), IpcError> {
        let length = u32::try_from(payload.len())
            .map_err(|_| IpcError::Failed("payload too large".to_owned()))?;
        let mut message = Vec::with_capacity(14 + payload.len());
        message.extend_from_slice(MAGIC);
        message.extend_from_slice(&length.to_ne_bytes());
        message.extend_from_slice(&kind.to_ne_bytes());
        message.extend_from_slice(payload);
        let remaining = remaining(deadline)?;
        self.stream
            .set_write_timeout(Some(remaining))
            .and_then(|()| self.stream.write_all(&message))
            .map_err(|e| io_error(&e))
    }

    /// Reads exactly `buf.len()` bytes before the deadline.
    fn read_exact(&mut self, buf: &mut [u8], deadline: Instant) -> Result<(), IpcError> {
        let mut filled = 0;
        while filled < buf.len() {
            let remaining = remaining(deadline)?;
            let read = self
                .stream
                .set_read_timeout(Some(remaining))
                .and_then(|()| self.stream.read(&mut buf[filled..]));
            match read {
                Ok(0) => {
                    return Err(IpcError::Failed(
                        "the window manager closed the connection".to_owned(),
                    ));
                }
                Ok(n) => filled += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(io_error(&e)),
            }
        }
        Ok(())
    }

    /// Reads the next message: its type and its parsed payload.
    pub fn next_message(&mut self, deadline: Instant) -> Result<(u32, Value), IpcError> {
        let mut header = [0u8; 14];
        self.read_exact(&mut header, deadline)?;
        if &header[..6] != MAGIC {
            return Err(IpcError::Failed("the reply has no i3-ipc magic".to_owned()));
        }
        let length = u32::from_ne_bytes([header[6], header[7], header[8], header[9]]) as usize;
        let kind = u32::from_ne_bytes([header[10], header[11], header[12], header[13]]);
        if length > MAX_PAYLOAD {
            return Err(IpcError::Failed(format!(
                "a reply of {length} bytes is too large"
            )));
        }
        let mut payload = vec![0u8; length];
        self.read_exact(&mut payload, deadline)?;
        let value = serde_json::from_slice(&payload)
            .map_err(|e| IpcError::Failed(format!("malformed reply: {e}")))?;
        Ok((kind, value))
    }

    /// Sends a request and waits up to `timeout` for its reply. Events
    /// that arrive meanwhile are skipped.
    pub fn request(
        &mut self,
        kind: u32,
        payload: &[u8],
        timeout: Duration,
    ) -> Result<Value, IpcError> {
        let deadline = Instant::now() + timeout;
        self.send(kind, payload, deadline)?;
        loop {
            let (reply, value) = self.next_message(deadline)?;
            if reply & EVENT_BIT != 0 {
                continue;
            }
            if reply != kind {
                return Err(IpcError::Failed(format!(
                    "a reply of type {reply} to a request of type {kind}"
                )));
            }
            return Ok(value);
        }
    }

    /// Subscribes this connection to events by name (`"workspace"`,
    /// `"output"`); the subscribe reply must say `success`.
    pub fn subscribe(&mut self, events: &[&str], timeout: Duration) -> Result<(), IpcError> {
        let payload = Value::from(events.to_vec()).to_string();
        let reply = self.request(SUBSCRIBE, payload.as_bytes(), timeout)?;
        if reply.get("success").and_then(Value::as_bool) == Some(true) {
            Ok(())
        } else {
            Err(IpcError::Failed(format!(
                "the subscription was refused: {reply}"
            )))
        }
    }

    /// Waits for an event of number `event` whose payload `accept`
    /// accepts, until the deadline. Other messages are skipped.
    pub fn wait_event(
        &mut self,
        event: u32,
        deadline: Instant,
        accept: impl Fn(&Value) -> bool,
    ) -> Result<Value, IpcError> {
        loop {
            let (kind, value) = self.next_message(deadline)?;
            if kind == EVENT_BIT | event && accept(&value) {
                return Ok(value);
            }
        }
    }
}

/// The time left before a deadline; [`IpcError::Timeout`] when none is.
fn remaining(deadline: Instant) -> Result<Duration, IpcError> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        Err(IpcError::Timeout)
    } else {
        Ok(left)
    }
}

fn io_error(e: &io::Error) -> IpcError {
    match e.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => IpcError::Timeout,
        _ => IpcError::Failed(e.to_string()),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::thread;

    /// One framed message.
    pub(crate) fn frame(kind: u32, payload: &[u8]) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        out.extend_from_slice(&(payload.len() as u32).to_ne_bytes());
        out.extend_from_slice(&kind.to_ne_bytes());
        out.extend_from_slice(payload);
        out
    }

    /// Reads one framed request: its type and payload.
    pub(crate) fn read_request(stream: &mut UnixStream) -> (u32, Vec<u8>) {
        try_read_request(stream).unwrap()
    }

    /// The next request, or `None` when the client hung up.
    pub(crate) fn try_read_request(stream: &mut UnixStream) -> Option<(u32, Vec<u8>)> {
        let mut header = [0u8; 14];
        stream.read_exact(&mut header).ok()?;
        assert_eq!(&header[..6], MAGIC);
        let length = u32::from_ne_bytes(header[6..10].try_into().unwrap()) as usize;
        let kind = u32::from_ne_bytes(header[10..14].try_into().unwrap());
        let mut payload = vec![0u8; length];
        stream.read_exact(&mut payload).unwrap();
        Some((kind, payload))
    }

    #[test]
    fn requests_skip_events_and_check_the_reply_type() {
        let (client, mut server) = UnixStream::pair().unwrap();
        let peer = thread::spawn(move || {
            let (kind, payload) = read_request(&mut server);
            assert_eq!((kind, payload.as_slice()), (GET_BAR_CONFIG, &b"bar-0"[..]));
            server
                .write_all(&frame(
                    EVENT_BIT | EVENT_WORKSPACE,
                    br#"{"change":"focus"}"#,
                ))
                .unwrap();
            server
                .write_all(&frame(GET_BAR_CONFIG, br#"{"id":"bar-0"}"#))
                .unwrap();
            let (kind, _) = read_request(&mut server);
            assert_eq!(kind, GET_VERSION);
            server.write_all(&frame(GET_OUTPUTS, b"[]")).unwrap();
        });
        let mut connection = Connection {
            stream: client.try_clone().unwrap(),
        };
        let reply = connection
            .request(GET_BAR_CONFIG, b"bar-0", Duration::from_secs(5))
            .unwrap();
        assert_eq!(reply["id"], "bar-0");
        assert!(matches!(
            connection.request(GET_VERSION, b"", Duration::from_secs(5)),
            Err(IpcError::Failed(_))
        ));
        peer.join().unwrap();
        client.shutdown(std::net::Shutdown::Both).unwrap();
    }

    #[test]
    fn a_missing_reply_times_out() {
        let (client, _server) = UnixStream::pair().unwrap();
        let mut connection = Connection { stream: client };
        let started = Instant::now();
        assert_eq!(
            connection.request(100, b"", Duration::from_millis(200)),
            Err(IpcError::Timeout)
        );
        assert!(started.elapsed() >= Duration::from_millis(200));
    }

    #[test]
    fn malformed_and_closed_replies_fail() {
        let (client, mut server) = UnixStream::pair().unwrap();
        server.write_all(b"not-i3-ipc-at-all").unwrap();
        let mut connection = Connection { stream: client };
        assert!(matches!(
            connection.next_message(Instant::now() + Duration::from_secs(1)),
            Err(IpcError::Failed(_))
        ));
        let (client, server) = UnixStream::pair().unwrap();
        drop(server);
        let mut connection = Connection { stream: client };
        assert!(matches!(
            connection.request(GET_VERSION, b"", Duration::from_secs(1)),
            Err(IpcError::Failed(_))
        ));
    }

    #[test]
    fn subscriptions_wait_for_the_matching_event() {
        let dir = crate::testutil::TempTree::new();
        let path = dir.path("ipc.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let peer = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let (kind, payload) = read_request(&mut stream);
            assert_eq!(kind, SUBSCRIBE);
            assert_eq!(payload, br#"["workspace"]"#);
            stream
                .write_all(&frame(SUBSCRIBE, br#"{"success":true}"#))
                .unwrap();
            stream
                .write_all(&frame(EVENT_BIT | EVENT_WORKSPACE, br#"{"change":"init"}"#))
                .unwrap();
            stream
                .write_all(&frame(
                    EVENT_BIT | EVENT_WORKSPACE,
                    br#"{"change":"reload"}"#,
                ))
                .unwrap();
        });
        let mut connection = Connection::connect(&path).unwrap();
        connection
            .subscribe(&["workspace"], Duration::from_secs(5))
            .unwrap();
        let event = connection
            .wait_event(
                EVENT_WORKSPACE,
                Instant::now() + Duration::from_secs(5),
                |v| v["change"] == "reload",
            )
            .unwrap();
        assert_eq!(event["change"], "reload");
        peer.join().unwrap();
        assert!(matches!(
            Connection::connect(&dir.path("missing.sock")),
            Err(IpcError::Unavailable(_))
        ));
    }

    #[test]
    fn errors_read_as_sentences() {
        assert_eq!(
            IpcError::Unavailable("/run/i3.sock: refused".into()).to_string(),
            "cannot connect: /run/i3.sock: refused"
        );
        assert_eq!(IpcError::Timeout.to_string(), "no answer in time");
        assert_eq!(IpcError::Failed("bad".into()).to_string(), "bad");
    }

    #[test]
    fn oversized_and_malformed_payloads_fail() {
        let deadline = || Instant::now() + Duration::from_secs(5);
        let (client, mut server) = UnixStream::pair().unwrap();
        let mut header = MAGIC.to_vec();
        header.extend_from_slice(&((MAX_PAYLOAD + 1) as u32).to_ne_bytes());
        header.extend_from_slice(&GET_VERSION.to_ne_bytes());
        server.write_all(&header).unwrap();
        let mut connection = Connection { stream: client };
        assert_eq!(
            connection.next_message(deadline()),
            Err(IpcError::Failed(format!(
                "a reply of {} bytes is too large",
                MAX_PAYLOAD + 1
            )))
        );
        let (client, mut server) = UnixStream::pair().unwrap();
        server.write_all(&frame(GET_VERSION, b"{not json")).unwrap();
        let mut connection = Connection { stream: client };
        let reply = connection.next_message(deadline());
        assert!(
            matches!(&reply, Err(IpcError::Failed(why)) if why.starts_with("malformed reply: ")),
            "{reply:?}"
        );
    }

    #[test]
    fn a_refused_subscription_fails_and_a_past_deadline_times_out() {
        let (client, mut server) = UnixStream::pair().unwrap();
        let peer = thread::spawn(move || {
            assert_eq!(read_request(&mut server).0, SUBSCRIBE);
            server
                .write_all(&frame(SUBSCRIBE, br#"{"success":false}"#))
                .unwrap();
            server
        });
        let mut connection = Connection { stream: client };
        assert_eq!(
            connection.subscribe(&["output"], Duration::from_secs(5)),
            Err(IpcError::Failed(
                r#"the subscription was refused: {"success":false}"#.to_owned()
            ))
        );
        let _server = peer.join().unwrap();
        assert_eq!(
            connection.wait_event(EVENT_OUTPUT, Instant::now(), |_| true),
            Err(IpcError::Timeout)
        );
    }
}
