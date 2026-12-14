//! Just enough of the X11 protocol to read the root window's
//! `RESOURCE_MANAGER` property (the resources `xrdb` loaded) and the shape
//! of the screen: its size from the connection setup and, through the
//! RANDR extension, its monitors.
//!
//! `DISPLAY` may be `:N`, `:N.S` or `unix:N`. The abstract socket
//! `@/tmp/.X11-unix/X<N>` is tried first, then the file
//! `/tmp/.X11-unix/X<N>`. The cookie is the first `MIT-MAGIC-COOKIE-1`
//! entry of the authority file for the display's number whose family is
//! local, or Internet with the loopback address.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// The predefined atom `RESOURCE_MANAGER`.
pub const RESOURCE_MANAGER: u32 = 23;
/// The predefined atom `STRING`.
pub const STRING: u32 = 31;

/// The core request `GetAtomName`.
const GET_ATOM_NAME: u8 = 17;
/// The core request `GetProperty`.
const GET_PROPERTY: u8 = 20;
/// The core request `QueryExtension`.
const QUERY_EXTENSION: u8 = 98;
/// The RANDR minor request `RRQueryVersion`.
const RR_QUERY_VERSION: u8 = 0;
/// The RANDR minor request `RRGetMonitors` (RANDR 1.5).
const RR_GET_MONITORS: u8 = 42;
/// The RANDR version the doctor asks for.
const RANDR_VERSION: (u32, u32) = (1, 6);
/// The first RANDR version with monitors.
const RANDR_MONITORS: (u32, u32) = (1, 5);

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

/// Connects to the display and makes the connection setup. `authority` is
/// the authority file's contents, when it could be read.
fn open(
    display: &str,
    authority: Option<&[u8]>,
    timeout: Duration,
) -> Result<(UnixStream, RootScreen), X11Error> {
    let number = display_number(display).ok_or_else(|| {
        X11Error::Unavailable(format!("DISPLAY {display:?} is not :N, :N.S or unix:N"))
    })?;
    let cookie = authority.and_then(|a| find_cookie(a, number));
    let mut stream = connect(number)?;
    let screen = setup(&mut stream, cookie.as_deref(), Instant::now() + timeout)?;
    Ok((stream, screen))
}

/// Reads `RESOURCE_MANAGER` of the first screen's root window: `None`
/// when the property is not set. `authority` is the authority file's
/// contents, when it could be read; each request waits up to `timeout`.
pub fn resource_manager(
    display: &str,
    authority: Option<&[u8]>,
    timeout: Duration,
) -> Result<Option<Vec<u8>>, X11Error> {
    let (mut stream, screen) = open(display, authority, timeout)?;
    get_property(&mut stream, screen.root, RESOURCE_MANAGER, STRING, timeout)
}

/// One RANDR monitor, as `RRGetMonitors` describes it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Monitor {
    /// Its name: the string of the monitor's name atom.
    pub name: String,
    /// Whether it is the primary monitor.
    #[serde(default)]
    pub primary: bool,
    /// Whether the server made it from an output (rather than a client
    /// with `RRSetMonitor`).
    #[serde(default)]
    pub automatic: bool,
    /// Left edge, in pixels.
    #[serde(default)]
    pub x: i64,
    /// Top edge, in pixels.
    #[serde(default)]
    pub y: i64,
    /// Width in pixels.
    #[serde(default)]
    pub width: i64,
    /// Height in pixels.
    #[serde(default)]
    pub height: i64,
    /// Width in millimetres.
    #[serde(default)]
    pub width_mm: i64,
    /// Height in millimetres.
    #[serde(default)]
    pub height_mm: i64,
}

/// The first screen of a display: its size from the connection setup,
/// the RANDR version and the active monitors.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Screen {
    /// Width in pixels.
    #[serde(default)]
    pub width: i64,
    /// Height in pixels.
    #[serde(default)]
    pub height: i64,
    /// Width in millimetres.
    #[serde(default)]
    pub width_mm: i64,
    /// Height in millimetres.
    #[serde(default)]
    pub height_mm: i64,
    /// The negotiated RANDR version, `"<major>.<minor>"`; `None` without
    /// the extension.
    #[serde(default)]
    pub randr: Option<String>,
    /// The active monitors in the server's order; `None` without RANDR
    /// 1.5.
    #[serde(default)]
    pub monitors: Option<Vec<Monitor>>,
}

/// Describes the first screen: the size the connection setup gives, then,
/// when the server speaks RANDR, the version it agrees to for 1.6 and,
/// from 1.5 on, its active monitors with their names. Each request waits
/// up to `timeout`.
pub fn screen(
    display: &str,
    authority: Option<&[u8]>,
    timeout: Duration,
) -> Result<Screen, X11Error> {
    let (mut stream, root) = open(display, authority, timeout)?;
    describe(&mut stream, root, timeout)
}

/// [`screen`] on a connection past its setup.
fn describe(
    stream: &mut UnixStream,
    root: RootScreen,
    timeout: Duration,
) -> Result<Screen, X11Error> {
    let mut screen = Screen {
        width: root.width.into(),
        height: root.height.into(),
        width_mm: root.width_mm.into(),
        height_mm: root.height_mm.into(),
        randr: None,
        monitors: None,
    };
    let Some(opcode) = query_extension(stream, b"RANDR", timeout)? else {
        return Ok(screen);
    };
    let version = randr_version(stream, opcode, timeout)?;
    screen.randr = Some(format!("{}.{}", version.0, version.1));
    if version >= RANDR_MONITORS {
        let mut monitors = Vec::new();
        for (atom, mut monitor) in get_monitors(stream, opcode, root.root, timeout)? {
            monitor.name = atom_name(stream, atom, timeout)?;
            monitors.push(monitor);
        }
        screen.monitors = Some(monitors);
    }
    Ok(screen)
}

/// What the connection setup says about the first screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RootScreen {
    root: u32,
    width: u16,
    height: u16,
    width_mm: u16,
    height_mm: u16,
}

/// The connection setup (protocol 11.0); returns the first screen.
fn setup(
    stream: &mut UnixStream,
    cookie: Option<&[u8]>,
    deadline: Instant,
) -> Result<RootScreen, X11Error> {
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
    // The screen: root, default colormap, white and black pixels and the
    // input masks (4 bytes each), then the size in pixels and millimetres.
    let screen = 32 + vendor.div_ceil(4) * 4 + formats * 8;
    let root = body.get(screen..screen + 4).ok_or_else(malformed)?;
    Ok(RootScreen {
        root: u32::from_le_bytes([root[0], root[1], root[2], root[3]]),
        width: u16_at(screen + 20).ok_or_else(malformed)?,
        height: u16_at(screen + 22).ok_or_else(malformed)?,
        width_mm: u16_at(screen + 24).ok_or_else(malformed)?,
        height_mm: u16_at(screen + 26).ok_or_else(malformed)?,
    })
}

fn malformed() -> X11Error {
    X11Error::Failed("malformed setup reply".to_owned())
}

/// A little-endian `u16` of a reply.
fn reply_u16(reply: &[u8], at: usize) -> Result<u16, X11Error> {
    reply
        .get(at..at + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .ok_or_else(short)
}

/// A little-endian `u32` of a reply.
fn reply_u32(reply: &[u8], at: usize) -> Result<u32, X11Error> {
    reply
        .get(at..at + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(short)
}

fn short() -> X11Error {
    X11Error::Failed("the reply is shorter than it says".to_owned())
}

/// Sends one request and reads its reply, within `timeout`.
fn request(
    stream: &mut UnixStream,
    request: &[u8],
    timeout: Duration,
) -> Result<Vec<u8>, X11Error> {
    let deadline = Instant::now() + timeout;
    write_all(stream, request, deadline)?;
    read_reply(stream, deadline)
}

/// A request's bytes: the major opcode, the data byte, the length in
/// 4-byte units, then the body padded to 4 bytes.
fn encode(opcode: u8, data: u8, body: &[u8]) -> Vec<u8> {
    let mut bytes = vec![opcode, data, 0, 0];
    bytes.extend_from_slice(body);
    pad4(&mut bytes);
    let length = u16::try_from(bytes.len() / 4).unwrap_or(u16::MAX);
    bytes[2..4].copy_from_slice(&length.to_le_bytes());
    bytes
}

/// `QueryExtension`: the extension's major opcode, `None` when the server
/// does not have it.
fn query_extension(
    stream: &mut UnixStream,
    name: &[u8],
    timeout: Duration,
) -> Result<Option<u8>, X11Error> {
    let length = u16::try_from(name.len()).unwrap_or(u16::MAX);
    let mut body = length.to_le_bytes().to_vec();
    body.extend_from_slice(&[0, 0]);
    body.extend_from_slice(name);
    let reply = request(stream, &encode(QUERY_EXTENSION, 0, &body), timeout)?;
    let present = *reply.get(8).ok_or_else(short)?;
    let opcode = *reply.get(9).ok_or_else(short)?;
    Ok((present != 0).then_some(opcode))
}

/// `RRQueryVersion` for [`RANDR_VERSION`]: the version the server agrees
/// to.
fn randr_version(
    stream: &mut UnixStream,
    opcode: u8,
    timeout: Duration,
) -> Result<(u32, u32), X11Error> {
    let mut body = RANDR_VERSION.0.to_le_bytes().to_vec();
    body.extend_from_slice(&RANDR_VERSION.1.to_le_bytes());
    let reply = request(stream, &encode(opcode, RR_QUERY_VERSION, &body), timeout)?;
    Ok((reply_u32(&reply, 8)?, reply_u32(&reply, 12)?))
}

/// `RRGetMonitors` of `root` with the active flag set: each monitor's name
/// atom and description (its name still empty), in the reply's order.
fn get_monitors(
    stream: &mut UnixStream,
    opcode: u8,
    root: u32,
    timeout: Duration,
) -> Result<Vec<(u32, Monitor)>, X11Error> {
    let mut body = root.to_le_bytes().to_vec();
    body.extend_from_slice(&[1, 0, 0, 0]);
    let reply = request(stream, &encode(opcode, RR_GET_MONITORS, &body), timeout)?;
    let count = reply_u32(&reply, 12)?;
    let mut monitors = Vec::new();
    // Each monitor: name atom, primary, automatic, the number of outputs,
    // x and y (signed), width and height, width and height in millimetres,
    // then its outputs.
    let mut at = 32;
    for _ in 0..count {
        let atom = reply_u32(&reply, at)?;
        let flag = |offset: usize| reply.get(at + offset).map(|b| *b != 0).ok_or_else(short);
        let outputs = usize::from(reply_u16(&reply, at + 6)?);
        let signed = |offset: usize| reply_u16(&reply, at + offset).map(|v| i64::from(v as i16));
        monitors.push((
            atom,
            Monitor {
                name: String::new(),
                primary: flag(4)?,
                automatic: flag(5)?,
                x: signed(8)?,
                y: signed(10)?,
                width: reply_u16(&reply, at + 12)?.into(),
                height: reply_u16(&reply, at + 14)?.into(),
                width_mm: reply_u32(&reply, at + 16)?.into(),
                height_mm: reply_u32(&reply, at + 20)?.into(),
            },
        ));
        at += 24 + 4 * outputs;
    }
    Ok(monitors)
}

/// `GetAtomName`.
fn atom_name(stream: &mut UnixStream, atom: u32, timeout: Duration) -> Result<String, X11Error> {
    let reply = request(
        stream,
        &encode(GET_ATOM_NAME, 0, &atom.to_le_bytes()),
        timeout,
    )?;
    let length = usize::from(reply_u16(&reply, 8)?);
    let name = reply.get(32..32 + length).ok_or_else(short)?;
    Ok(String::from_utf8_lossy(name).into_owned())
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
        let mut request = vec![GET_PROPERTY, 0];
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

    /// One monitor of a stand-in server.
    #[derive(Debug, Clone, Copy)]
    pub(crate) struct FakeMonitor {
        pub name: &'static str,
        pub primary: bool,
        pub automatic: bool,
        /// x, y, width and height in pixels.
        pub rect: (i16, i16, u16, u16),
        /// Width and height in millimetres.
        pub mm: (u32, u32),
        /// How many outputs it lists.
        pub outputs: u16,
    }

    /// What a stand-in server says about its screen.
    #[derive(Debug, Clone, Copy)]
    pub(crate) struct FakeScreen {
        /// Width, height, width and height in millimetres, as the setup
        /// gives them.
        pub size: [u16; 4],
        /// The RANDR version it agrees to; `None` without the extension.
        pub randr: Option<(u32, u32)>,
        /// Its active monitors.
        pub monitors: &'static [FakeMonitor],
        /// A RANDR minor request it answers with a `BadMatch` error.
        pub fail: Option<u8>,
    }

    /// The major opcode the stand-in gives RANDR.
    const RANDR_OPCODE: u8 = 140;
    /// The first atom of the stand-in's monitor names.
    const FIRST_ATOM: u32 = 300;

    /// A reply: its data byte, the fixed part after the header (padded to
    /// 24 bytes) and the variable part.
    fn reply(sequence: u16, data: u8, fixed: &[u8], extra: &[u8]) -> Vec<u8> {
        let mut extra = extra.to_vec();
        pad4(&mut extra);
        let mut out = vec![1u8, data];
        out.extend_from_slice(&sequence.to_le_bytes());
        out.extend_from_slice(&((extra.len() / 4) as u32).to_le_bytes());
        out.extend_from_slice(fixed);
        out.resize(32, 0);
        out.extend_from_slice(&extra);
        out
    }

    /// Accepts the setup on `server` and answers `QueryExtension`,
    /// `RRQueryVersion`, `RRGetMonitors` and `GetAtomName` as `fake` says,
    /// until the client hangs up.
    pub(crate) fn serve_screen(server: &mut UnixStream, fake: FakeScreen) {
        let mut setup = [0u8; 12];
        server.read_exact(&mut setup).unwrap();
        let (name, data) = (
            u16::from_le_bytes([setup[6], setup[7]]) as usize,
            u16::from_le_bytes([setup[8], setup[9]]) as usize,
        );
        let mut auth = vec![0u8; name.div_ceil(4) * 4 + data.div_ceil(4) * 4];
        server.read_exact(&mut auth).unwrap();
        // One screen whose root is 0x2a0, after an 8-byte vendor and two
        // formats.
        let mut body = vec![0u8; 32];
        body[16..18].copy_from_slice(&8u16.to_le_bytes());
        body[20] = 1;
        body[21] = 2;
        body.extend_from_slice(b"Stand-in");
        body.extend_from_slice(&[0u8; 16]);
        let mut screen = vec![0u8; 40];
        screen[..4].copy_from_slice(&0x2a0u32.to_le_bytes());
        for (i, value) in fake.size.iter().enumerate() {
            screen[20 + 2 * i..22 + 2 * i].copy_from_slice(&value.to_le_bytes());
        }
        body.extend_from_slice(&screen);
        let mut head = vec![1u8, 0, 11, 0, 0, 0];
        head.extend_from_slice(&((body.len() / 4) as u16).to_le_bytes());
        server.write_all(&head).unwrap();
        server.write_all(&body).unwrap();
        let mut sequence = 0u16;
        loop {
            let mut head = [0u8; 4];
            if server.read_exact(&mut head).is_err() {
                return;
            }
            let length = u16::from_le_bytes([head[2], head[3]]) as usize * 4;
            let mut request = vec![0u8; length.saturating_sub(4)];
            if server.read_exact(&mut request).is_err() {
                return;
            }
            sequence = sequence.wrapping_add(1);
            let word = |at: usize| u32::from_le_bytes(request[at..at + 4].try_into().unwrap());
            let out = match (head[0], head[1]) {
                (QUERY_EXTENSION, _) => {
                    let length = u16::from_le_bytes([request[0], request[1]]) as usize;
                    let present = fake.randr.is_some() && &request[4..4 + length] == b"RANDR";
                    reply(sequence, 0, &[u8::from(present), RANDR_OPCODE, 0, 0], &[])
                }
                (RANDR_OPCODE, minor) if fake.fail == Some(minor) => {
                    let mut error = vec![0u8, 8];
                    error.extend_from_slice(&sequence.to_le_bytes());
                    error.extend_from_slice(&0x2a0u32.to_le_bytes());
                    error.extend_from_slice(&u16::from(minor).to_le_bytes());
                    error.push(RANDR_OPCODE);
                    error.resize(32, 0);
                    error
                }
                (RANDR_OPCODE, RR_QUERY_VERSION) => {
                    assert_eq!((word(0), word(4)), RANDR_VERSION);
                    let (major, minor) = fake.randr.unwrap();
                    let mut fixed = major.to_le_bytes().to_vec();
                    fixed.extend_from_slice(&minor.to_le_bytes());
                    reply(sequence, 0, &fixed, &[])
                }
                (RANDR_OPCODE, RR_GET_MONITORS) => {
                    assert_eq!(word(0), 0x2a0);
                    assert_eq!(request[4], 1, "only the active monitors");
                    // An event first, which the client skips.
                    server.write_all(&[34u8; 32]).unwrap();
                    let mut extra = Vec::new();
                    let mut outputs = 0u32;
                    for (i, m) in fake.monitors.iter().enumerate() {
                        extra.extend_from_slice(&(FIRST_ATOM + i as u32).to_le_bytes());
                        extra.push(u8::from(m.primary));
                        extra.push(u8::from(m.automatic));
                        extra.extend_from_slice(&m.outputs.to_le_bytes());
                        extra.extend_from_slice(&m.rect.0.to_le_bytes());
                        extra.extend_from_slice(&m.rect.1.to_le_bytes());
                        extra.extend_from_slice(&m.rect.2.to_le_bytes());
                        extra.extend_from_slice(&m.rect.3.to_le_bytes());
                        extra.extend_from_slice(&m.mm.0.to_le_bytes());
                        extra.extend_from_slice(&m.mm.1.to_le_bytes());
                        for output in 0..u32::from(m.outputs) {
                            extra.extend_from_slice(&(0x60 + output).to_le_bytes());
                        }
                        outputs += u32::from(m.outputs);
                    }
                    let mut fixed = 0x1234u32.to_le_bytes().to_vec();
                    fixed.extend_from_slice(&(fake.monitors.len() as u32).to_le_bytes());
                    fixed.extend_from_slice(&outputs.to_le_bytes());
                    reply(sequence, 0, &fixed, &extra)
                }
                // The root window has no resources.
                (GET_PROPERTY, _) => reply(sequence, 0, &[], &[]),
                (GET_ATOM_NAME, _) => {
                    let name = fake.monitors[(word(0) - FIRST_ATOM) as usize].name;
                    reply(
                        sequence,
                        0,
                        &(name.len() as u16).to_le_bytes(),
                        name.as_bytes(),
                    )
                }
                other => panic!("unexpected request {other:?}"),
            };
            if server.write_all(&out).is_err() {
                return;
            }
        }
    }

    /// The description of a stand-in server's screen.
    fn describe_fake(fake: FakeScreen) -> Result<Screen, X11Error> {
        let (mut client, mut server) = UnixStream::pair().unwrap();
        thread::spawn(move || serve_screen(&mut server, fake));
        let timeout = Duration::from_secs(5);
        let root = setup(&mut client, None, Instant::now() + timeout)?;
        assert_eq!(root.root, 0x2a0);
        describe(&mut client, root, timeout)
    }

    const PANEL: FakeMonitor = FakeMonitor {
        name: "eDP-1",
        primary: true,
        automatic: true,
        rect: (0, 0, 3840, 2160),
        mm: (344, 194),
        outputs: 1,
    };

    const LEFT: FakeMonitor = FakeMonitor {
        name: "HDMI-1",
        primary: false,
        automatic: false,
        rect: (-1920, 1080, 1920, 1080),
        mm: (527, 296),
        outputs: 0,
    };

    #[test]
    fn the_screen_size_and_the_active_monitors_in_order() {
        let fake = FakeScreen {
            size: [5760, 2160, 1524, 571],
            randr: Some((1, 6)),
            monitors: &[PANEL, LEFT],
            fail: None,
        };
        let screen = describe_fake(fake).unwrap();
        assert_eq!(
            serde_json::to_value(&screen).unwrap(),
            serde_json::json!({
                "width": 5760, "height": 2160, "width_mm": 1524, "height_mm": 571,
                "randr": "1.6",
                "monitors": [
                    { "name": "eDP-1", "primary": true, "automatic": true,
                      "x": 0, "y": 0, "width": 3840, "height": 2160,
                      "width_mm": 344, "height_mm": 194 },
                    { "name": "HDMI-1", "primary": false, "automatic": false,
                      "x": -1920, "y": 1080, "width": 1920, "height": 1080,
                      "width_mm": 527, "height_mm": 296 },
                ],
            })
        );
    }

    #[test]
    fn without_randr_or_monitors_and_with_an_error_reply() {
        let fake = FakeScreen {
            size: [1024, 768, 271, 203],
            randr: None,
            monitors: &[PANEL],
            fail: None,
        };
        let screen = describe_fake(fake).unwrap();
        assert_eq!((screen.width, screen.height_mm), (1024, 203));
        assert_eq!((screen.randr, screen.monitors), (None, None));
        // RANDR 1.4 has no monitors.
        let screen = describe_fake(FakeScreen {
            randr: Some((1, 4)),
            ..fake
        })
        .unwrap();
        assert_eq!(
            (screen.randr.as_deref(), screen.monitors),
            (Some("1.4"), None)
        );
        // RANDR 1.5 lists them; a server with no monitor lists none.
        let screen = describe_fake(FakeScreen {
            randr: Some((1, 5)),
            monitors: &[],
            ..fake
        })
        .unwrap();
        assert_eq!(screen.monitors, Some(Vec::new()));
        assert_eq!(
            describe_fake(FakeScreen {
                randr: Some((1, 6)),
                fail: Some(RR_GET_MONITORS),
                ..fake
            }),
            Err(X11Error::Failed("the X server answered error 8".to_owned()))
        );
    }

    #[test]
    fn reads_the_property_in_full_and_unset_as_none() {
        let timeout = Duration::from_secs(5);
        let mut stream = serve(Some(b"Xft.dpi:\t96\nwm.gaps:\t4\n"), 8);
        let root = setup(&mut stream, Some(b"cookie"), Instant::now() + timeout)
            .unwrap()
            .root;
        assert_eq!(root, 0x1e6);
        let value = get_property(&mut stream, root, RESOURCE_MANAGER, STRING, timeout).unwrap();
        assert_eq!(value.as_deref(), Some(&b"Xft.dpi:\t96\nwm.gaps:\t4\n"[..]));
        let mut stream = serve(None, 8);
        let root = setup(&mut stream, Some(b"cookie"), Instant::now() + timeout)
            .unwrap()
            .root;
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

    fn setup_with(reply: Vec<u8>) -> Result<RootScreen, X11Error> {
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
