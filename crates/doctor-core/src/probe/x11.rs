//! Just enough of the X11 core protocol to read the root window's
//! `RESOURCE_MANAGER` property: the resources `xrdb` loaded.
//!
//! `DISPLAY` may be `:N`, `:N.S` or `unix:N`. The abstract socket
//! `@/tmp/.X11-unix/X<N>` is tried first, then the file
//! `/tmp/.X11-unix/X<N>`. The cookie is the first `MIT-MAGIC-COOKIE-1`
//! entry of the authority file for the display's number whose family is
//! local, or Internet with the loopback address.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

/// The predefined atom `RESOURCE_MANAGER`.
pub const RESOURCE_MANAGER: u32 = 23;
/// The predefined atom `STRING`.
pub const STRING: u32 = 31;

/// `FamilyLocal` in an authority file.
const FAMILY_LOCAL: u16 = 256;
/// `FamilyInternet` in an authority file.
const FAMILY_INTERNET: u16 = 0;

/// The cookie protocol the doctor sends.
const MIT_MAGIC_COOKIE: &[u8] = b"MIT-MAGIC-COOKIE-1";

/// Why the property could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum X11Error {
    /// `DISPLAY` has another form, or no socket answers.
    Unavailable(String),
    /// The server did not answer in time.
    Timeout,
    /// The server refused the connection or sent something malformed.
    Failed(String),
}

impl std::fmt::Display for X11Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            X11Error::Unavailable(why) => f.write_str(why),
            X11Error::Timeout => f.write_str("the X server did not answer in time"),
            X11Error::Failed(why) => f.write_str(why),
        }
    }
}

/// The display number of an accepted `DISPLAY` value.
pub fn display_number(display: &str) -> Option<u32> {
    let rest = display
        .strip_prefix("unix:")
        .or_else(|| display.strip_prefix(':'))?;
    let number = if display.starts_with(':') {
        rest.split_once('.').map_or(rest, |(n, screen)| {
            if screen.is_empty() || !screen.bytes().all(|b| b.is_ascii_digit()) {
                ""
            } else {
                n
            }
        })
    } else {
        rest
    };
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    number.parse().ok()
}

/// The cookie for display `number` in an authority file's bytes.
pub fn find_cookie(authority: &[u8], number: u32) -> Option<Vec<u8>> {
    let mut at = 0;
    let wanted = number.to_string();
    loop {
        let family = u16::from_be_bytes([*authority.get(at)?, *authority.get(at + 1)?]);
        at += 2;
        let address = counted(authority, &mut at)?;
        let display = counted(authority, &mut at)?;
        let name = counted(authority, &mut at)?;
        let data = counted(authority, &mut at)?;
        let local =
            family == FAMILY_LOCAL || (family == FAMILY_INTERNET && address == [127, 0, 0, 1]);
        if local && display == wanted.as_bytes() && name == MIT_MAGIC_COOKIE {
            return Some(data.to_vec());
        }
    }
}

/// One length-prefixed field of an authority entry.
fn counted<'a>(bytes: &'a [u8], at: &mut usize) -> Option<&'a [u8]> {
    let length = u16::from_be_bytes([*bytes.get(*at)?, *bytes.get(*at + 1)?]) as usize;
    let start = *at + 2;
    let value = bytes.get(start..start + length)?;
    *at = start + length;
    Some(value)
}

/// Connects to the display, abstract socket first.
fn connect(number: u32) -> Result<UnixStream, X11Error> {
    use std::os::linux::net::SocketAddrExt;
    let path = format!("/tmp/.X11-unix/X{number}");
    let abstract_socket = std::os::unix::net::SocketAddr::from_abstract_name(path.as_bytes())
        .and_then(|addr| UnixStream::connect_addr(&addr));
    abstract_socket
        .or_else(|_| UnixStream::connect(&path))
        .map_err(|e| X11Error::Unavailable(format!("cannot connect to display {number}: {e}")))
}

/// Reads `RESOURCE_MANAGER` of the first screen's root window: `None`
/// when the property is not set. `authority` is the authority file's
/// contents, when it could be read; each request waits up to `timeout`.
pub fn resource_manager(
    display: &str,
    authority: Option<&[u8]>,
    timeout: Duration,
) -> Result<Option<Vec<u8>>, X11Error> {
    let number = display_number(display).ok_or_else(|| {
        X11Error::Unavailable(format!("DISPLAY {display:?} is not :N, :N.S or unix:N"))
    })?;
    let cookie = authority.and_then(|a| find_cookie(a, number));
    let mut stream = connect(number)?;
    let root = setup(&mut stream, cookie.as_deref(), Instant::now() + timeout)?;
    get_property(&mut stream, root, RESOURCE_MANAGER, STRING, timeout)
}

/// The connection setup (protocol 11.0); returns the first screen's root
/// window.
fn setup(
    stream: &mut UnixStream,
    cookie: Option<&[u8]>,
    deadline: Instant,
) -> Result<u32, X11Error> {
    let (name, data): (&[u8], &[u8]) = match cookie {
        Some(cookie) => (MIT_MAGIC_COOKIE, cookie),
        None => (b"", b""),
    };
    let mut request = vec![b'l', 0];
    request.extend_from_slice(&11u16.to_le_bytes());
    request.extend_from_slice(&0u16.to_le_bytes());
    request.extend_from_slice(&(name.len() as u16).to_le_bytes());
    request.extend_from_slice(&(data.len() as u16).to_le_bytes());
    request.extend_from_slice(&[0, 0]);
    request.extend_from_slice(name);
    pad4(&mut request);
    request.extend_from_slice(data);
    pad4(&mut request);
    write_all(stream, &request, deadline)?;
    let mut head = [0u8; 8];
    read_exact(stream, &mut head, deadline)?;
    let extra = u16::from_le_bytes([head[6], head[7]]) as usize * 4;
    let mut body = vec![0u8; extra];
    read_exact(stream, &mut body, deadline)?;
    match head[0] {
        1 => {}
        0 => {
            let length = head[1] as usize;
            let reason = String::from_utf8_lossy(body.get(..length).unwrap_or_default());
            return Err(X11Error::Failed(format!(
                "the X server refused the connection: {reason}"
            )));
        }
        _ => {
            return Err(X11Error::Failed(
                "the X server asks for further authentication".to_owned(),
            ));
        }
    }
    // The fixed part of a successful reply after its first 8 bytes.
    let u16_at = |at: usize| {
        body.get(at..at + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
    };
    let vendor = u16_at(16).ok_or_else(malformed)? as usize;
    let formats = *body.get(21).ok_or_else(malformed)? as usize;
    let screens = *body.get(20).ok_or_else(malformed)?;
    if screens == 0 {
        return Err(X11Error::Failed("the X server has no screen".to_owned()));
    }
    let screen = 32 + vendor.div_ceil(4) * 4 + formats * 8;
    let root = body.get(screen..screen + 4).ok_or_else(malformed)?;
    Ok(u32::from_le_bytes([root[0], root[1], root[2], root[3]]))
}

fn malformed() -> X11Error {
    X11Error::Failed("malformed setup reply".to_owned())
}

/// `GetProperty`, read in full; `None` when the property is not set.
fn get_property(
    stream: &mut UnixStream,
    window: u32,
    property: u32,
    kind: u32,
    timeout: Duration,
) -> Result<Option<Vec<u8>>, X11Error> {
    let mut value = Vec::new();
    let mut offset: u32 = 0;
    loop {
        let deadline = Instant::now() + timeout;
        let mut request = vec![20u8, 0];
        request.extend_from_slice(&6u16.to_le_bytes());
        request.extend_from_slice(&window.to_le_bytes());
        request.extend_from_slice(&property.to_le_bytes());
        request.extend_from_slice(&kind.to_le_bytes());
        request.extend_from_slice(&offset.to_le_bytes());
        request.extend_from_slice(&(1u32 << 20).to_le_bytes());
        write_all(stream, &request, deadline)?;
        let reply = read_reply(stream, deadline)?;
        let word = |at: usize| {
            u32::from_le_bytes([reply[at], reply[at + 1], reply[at + 2], reply[at + 3]])
        };
        let format = reply[1];
        let actual = word(8);
        let after = word(12);
        let items = word(16) as usize;
        if actual == 0 {
            return Ok(None);
        }
        if actual != kind {
            return Err(X11Error::Failed(format!(
                "the property has type {actual}, not STRING"
            )));
        }
        let length = items * usize::from(format / 8);
        let bytes = reply.get(32..32 + length).ok_or_else(|| {
            X11Error::Failed("the property reply is shorter than it says".to_owned())
        })?;
        value.extend_from_slice(bytes);
        if after == 0 {
            return Ok(Some(value));
        }
        offset = offset
            .checked_add(u32::try_from(length / 4).unwrap_or(u32::MAX))
            .ok_or_else(|| X11Error::Failed("the property is too large".to_owned()))?;
        if length == 0 {
            return Err(X11Error::Failed(
                "the property reply made no progress".to_owned(),
            ));
        }
    }
}

/// The next reply, skipping events; an error packet fails.
fn read_reply(stream: &mut UnixStream, deadline: Instant) -> Result<Vec<u8>, X11Error> {
    loop {
        let mut head = vec![0u8; 32];
        read_exact(stream, &mut head, deadline)?;
        match head[0] {
            0 => {
                return Err(X11Error::Failed(format!(
                    "the X server answered error {}",
                    head[1]
                )));
            }
            1 => {
                let extra = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize * 4;
                if extra > 256 << 20 {
                    return Err(X11Error::Failed("the reply is too large".to_owned()));
                }
                head.resize(32 + extra, 0);
                read_exact(stream, &mut head[32..], deadline)?;
                return Ok(head);
            }
            _ => {}
        }
    }
}

fn pad4(bytes: &mut Vec<u8>) {
    while bytes.len() % 4 != 0 {
        bytes.push(0);
    }
}

fn left(deadline: Instant) -> Result<Duration, X11Error> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        Err(X11Error::Timeout)
    } else {
        Ok(left)
    }
}

fn io_error(e: &io::Error) -> X11Error {
    match e.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => X11Error::Timeout,
        _ => X11Error::Failed(e.to_string()),
    }
}

fn write_all(stream: &mut UnixStream, bytes: &[u8], deadline: Instant) -> Result<(), X11Error> {
    stream
        .set_write_timeout(Some(left(deadline)?))
        .and_then(|()| stream.write_all(bytes))
        .map_err(|e| io_error(&e))
}

fn read_exact(stream: &mut UnixStream, buf: &mut [u8], deadline: Instant) -> Result<(), X11Error> {
    let mut filled = 0;
    while filled < buf.len() {
        let read = stream
            .set_read_timeout(Some(left(deadline)?))
            .and_then(|()| stream.read(&mut buf[filled..]));
        match read {
            Ok(0) => {
                return Err(X11Error::Failed(
                    "the X server closed the connection".to_owned(),
                ));
            }
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(io_error(&e)),
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn display_forms() {
        assert_eq!(display_number(":0"), Some(0));
        assert_eq!(display_number(":12.0"), Some(12));
        assert_eq!(display_number("unix:3"), Some(3));
        for other in [
            "",
            ":",
            ":x",
            "localhost:0",
            "unix:3.0",
            ":1.",
            ":1.a",
            "host/unix:0",
            "0",
        ] {
            assert_eq!(display_number(other), None, "{other}");
        }
    }

    fn entry(family: u16, address: &[u8], number: &str, name: &[u8], data: &[u8]) -> Vec<u8> {
        let mut out = family.to_be_bytes().to_vec();
        for field in [address, number.as_bytes(), name, data] {
            out.extend_from_slice(&(field.len() as u16).to_be_bytes());
            out.extend_from_slice(field);
        }
        out
    }

    #[test]
    fn cookies_match_family_number_and_protocol() {
        let mut file = Vec::new();
        file.extend(entry(FAMILY_LOCAL, b"host", "1", MIT_MAGIC_COOKIE, b"one"));
        file.extend(entry(
            FAMILY_INTERNET,
            &[10, 0, 0, 1],
            "7",
            MIT_MAGIC_COOKIE,
            b"far",
        ));
        file.extend(entry(
            FAMILY_LOCAL,
            b"host",
            "7",
            b"XDM-AUTHORIZATION-1",
            b"xdm",
        ));
        file.extend(entry(
            FAMILY_INTERNET,
            &[127, 0, 0, 1],
            "7",
            MIT_MAGIC_COOKIE,
            b"lo",
        ));
        file.extend(entry(
            FAMILY_LOCAL,
            b"host",
            "7",
            MIT_MAGIC_COOKIE,
            b"later",
        ));
        assert_eq!(find_cookie(&file, 1).as_deref(), Some(&b"one"[..]));
        assert_eq!(find_cookie(&file, 7).as_deref(), Some(&b"lo"[..]));
        assert_eq!(find_cookie(&file, 2), None);
        assert_eq!(find_cookie(&file[..5], 1), None);
    }

    /// A server that accepts the setup and answers one `GetProperty`.
    fn serve(value: Option<&'static [u8]>, chunk: usize) -> UnixStream {
        let (client, mut server) = UnixStream::pair().unwrap();
        thread::spawn(move || serve_on(&mut server, value, chunk));
        client
    }

    /// Accepts the setup on `server` and answers `GetProperty` requests for
    /// `RESOURCE_MANAGER`, `chunk` bytes at a time, until the client hangs
    /// up.
    pub(crate) fn serve_on(server: &mut UnixStream, value: Option<&'static [u8]>, chunk: usize) {
        let mut setup = [0u8; 12];
        server.read_exact(&mut setup).unwrap();
        assert_eq!(setup[0], b'l');
        let (name, data) = (
            u16::from_le_bytes([setup[6], setup[7]]) as usize,
            u16::from_le_bytes([setup[8], setup[9]]) as usize,
        );
        let mut auth = vec![0u8; name.div_ceil(4) * 4 + data.div_ceil(4) * 4];
        server.read_exact(&mut auth).unwrap();
        assert_eq!(&auth[..name], MIT_MAGIC_COOKIE);
        // Success: 32 fixed bytes, a 4-byte vendor, one format, one
        // screen whose root is 0x1e6.
        let mut body = vec![0u8; 32];
        body[16..18].copy_from_slice(&4u16.to_le_bytes());
        body[20] = 1;
        body[21] = 1;
        body.extend_from_slice(b"Test");
        body.extend_from_slice(&[0u8; 8]);
        body.extend_from_slice(&0x1e6u32.to_le_bytes());
        body.extend_from_slice(&[0u8; 36]);
        let mut head = vec![1u8, 0, 11, 0, 0, 0];
        head.extend_from_slice(&((body.len() / 4) as u16).to_le_bytes());
        server.write_all(&head).unwrap();
        server.write_all(&body).unwrap();
        let all = value.unwrap_or_default();
        let mut offset = 0usize;
        loop {
            let mut request = [0u8; 24];
            if server.read_exact(&mut request).is_err() {
                return;
            }
            assert_eq!(request[0], 20);
            assert_eq!(u32::from_le_bytes(request[4..8].try_into().unwrap()), 0x1e6);
            assert_eq!(
                u32::from_le_bytes(request[8..12].try_into().unwrap()),
                RESOURCE_MANAGER
            );
            assert_eq!(
                u32::from_le_bytes(request[16..20].try_into().unwrap()) as usize,
                offset / 4
            );
            // An event first, which the client skips.
            server.write_all(&[12u8; 32]).unwrap();
            let part = &all[offset..all.len().min(offset + chunk)];
            let after = (all.len() - offset - part.len()) as u32;
            let mut reply = vec![1u8, 8, 1, 0];
            reply.extend_from_slice(&(part.len().div_ceil(4) as u32).to_le_bytes());
            reply.extend_from_slice(&(if value.is_some() { STRING } else { 0 }).to_le_bytes());
            reply.extend_from_slice(&after.to_le_bytes());
            reply.extend_from_slice(&(part.len() as u32).to_le_bytes());
            reply.extend_from_slice(&[0u8; 12]);
            reply.extend_from_slice(part);
            pad4(&mut reply);
            server.write_all(&reply).unwrap();
            offset += part.len();
        }
    }

    #[test]
    fn reads_the_property_in_full_and_unset_as_none() {
        let timeout = Duration::from_secs(5);
        let mut stream = serve(Some(b"Xft.dpi:\t96\nwm.gaps:\t4\n"), 8);
        let root = setup(&mut stream, Some(b"cookie"), Instant::now() + timeout).unwrap();
        assert_eq!(root, 0x1e6);
        let value = get_property(&mut stream, root, RESOURCE_MANAGER, STRING, timeout).unwrap();
        assert_eq!(value.as_deref(), Some(&b"Xft.dpi:\t96\nwm.gaps:\t4\n"[..]));
        let mut stream = serve(None, 8);
        let root = setup(&mut stream, Some(b"cookie"), Instant::now() + timeout).unwrap();
        assert_eq!(
            get_property(&mut stream, root, RESOURCE_MANAGER, STRING, timeout).unwrap(),
            None
        );
    }

    #[test]
    fn a_silent_server_times_out_and_other_displays_are_unavailable() {
        let (mut client, _server) = UnixStream::pair().unwrap();
        assert_eq!(
            setup(
                &mut client,
                None,
                Instant::now() + Duration::from_millis(200)
            ),
            Err(X11Error::Timeout)
        );
        assert!(matches!(
            resource_manager("tcp/host:0", None, Duration::from_secs(1)),
            Err(X11Error::Unavailable(_))
        ));
    }

    #[test]
    fn errors_read_as_sentences() {
        assert_eq!(
            X11Error::Unavailable("no display".into()).to_string(),
            "no display"
        );
        assert_eq!(
            X11Error::Timeout.to_string(),
            "the X server did not answer in time"
        );
        assert_eq!(X11Error::Failed("bad".into()).to_string(), "bad");
    }

    /// A server that writes `bytes` and then reads until the client hangs
    /// up.
    fn replying(bytes: Vec<u8>) -> UnixStream {
        let (client, mut server) = UnixStream::pair().unwrap();
        thread::spawn(move || {
            server.write_all(&bytes).unwrap();
            let mut rest = Vec::new();
            let _ = server.read_to_end(&mut rest);
        });
        client
    }

    /// A setup reply: its status, the second byte, and its body.
    fn setup_reply(status: u8, second: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![status, second, 11, 0, 0, 0];
        out.extend_from_slice(&((body.len() / 4) as u16).to_le_bytes());
        out.extend_from_slice(body);
        out
    }

    fn setup_with(reply: Vec<u8>) -> Result<u32, X11Error> {
        let mut stream = replying(reply);
        setup(&mut stream, None, Instant::now() + Duration::from_secs(5))
    }

    #[test]
    fn a_setup_that_is_refused_wants_more_or_is_malformed_fails() {
        assert_eq!(
            setup_with(setup_reply(0, 17, b"No protocol given\0\0\0")),
            Err(X11Error::Failed(
                "the X server refused the connection: No protocol given".to_owned()
            ))
        );
        assert_eq!(
            setup_with(setup_reply(2, 0, b"MIT-MAGIC-COOKIE-1\0\0")),
            Err(X11Error::Failed(
                "the X server asks for further authentication".to_owned()
            ))
        );
        // Accepted, but too short to hold the vendor length.
        assert_eq!(
            setup_with(setup_reply(1, 0, &[0u8; 8])),
            Err(X11Error::Failed("malformed setup reply".to_owned()))
        );
        // Accepted, with no screen.
        let mut body = vec![0u8; 32];
        body[16..18].copy_from_slice(&4u16.to_le_bytes());
        body.extend_from_slice(b"Test");
        assert_eq!(
            setup_with(setup_reply(1, 0, &body)),
            Err(X11Error::Failed("the X server has no screen".to_owned()))
        );
    }

    /// A `GetProperty` reply: format, type, bytes after, items, data.
    fn property_reply(format: u8, kind: u32, after: u32, items: u32, data: &[u8]) -> Vec<u8> {
        let mut out = vec![1u8, format, 1, 0];
        out.extend_from_slice(&(data.len().div_ceil(4) as u32).to_le_bytes());
        out.extend_from_slice(&kind.to_le_bytes());
        out.extend_from_slice(&after.to_le_bytes());
        out.extend_from_slice(&items.to_le_bytes());
        out.extend_from_slice(&[0u8; 12]);
        out.extend_from_slice(data);
        pad4(&mut out);
        out
    }

    fn property_with(reply: Vec<u8>) -> Result<Option<Vec<u8>>, X11Error> {
        let mut stream = replying(reply);
        get_property(
            &mut stream,
            0x1e6,
            RESOURCE_MANAGER,
            STRING,
            Duration::from_secs(5),
        )
    }

    #[test]
    fn property_replies_that_cannot_be_read() {
        // ATOM, not STRING.
        assert_eq!(
            property_with(property_reply(32, 4, 0, 1, &[1, 0, 0, 0])),
            Err(X11Error::Failed(
                "the property has type 4, not STRING".to_owned()
            ))
        );
        // Ten items said, none sent.
        assert_eq!(
            property_with(property_reply(8, STRING, 0, 10, b"")),
            Err(X11Error::Failed(
                "the property reply is shorter than it says".to_owned()
            ))
        );
        // More to come, but nothing in this part.
        assert_eq!(
            property_with(property_reply(8, STRING, 4, 0, b"")),
            Err(X11Error::Failed(
                "the property reply made no progress".to_owned()
            ))
        );
        // An error packet: BadWindow.
        let mut error = vec![0u8, 3];
        error.extend_from_slice(&[0u8; 30]);
        assert_eq!(
            property_with(error),
            Err(X11Error::Failed("the X server answered error 3".to_owned()))
        );
        // A reply longer than any property.
        let mut huge = vec![1u8, 8, 1, 0];
        huge.extend_from_slice(&(64u32 << 20 | 1).to_le_bytes());
        huge.extend_from_slice(&[0u8; 24]);
        assert_eq!(
            property_with(huge),
            Err(X11Error::Failed("the reply is too large".to_owned()))
        );
    }

    #[test]
    fn a_closed_server_fails_and_a_spent_deadline_times_out() {
        let (mut client, server) = UnixStream::pair().unwrap();
        drop(server);
        let error = get_property(
            &mut client,
            0x1e6,
            RESOURCE_MANAGER,
            STRING,
            Duration::from_secs(5),
        )
        .unwrap_err();
        assert_eq!(
            error,
            X11Error::Failed("Broken pipe (os error 32)".to_owned())
        );
        let (mut client, _server) = UnixStream::pair().unwrap();
        assert_eq!(
            get_property(&mut client, 0x1e6, RESOURCE_MANAGER, STRING, Duration::ZERO),
            Err(X11Error::Timeout)
        );
    }
}
