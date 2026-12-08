//! A small D-Bus client for the session bus.
//!
//! It speaks the wire protocol of the D-Bus specification directly: a
//! Unix socket, `EXTERNAL` authentication with the client's numeric user
//! id, `Hello`, and method calls matched to their replies by serial. It
//! marshals what its calls need (the header fields and string arguments)
//! and reads every type the specification defines, so that any reply or
//! signal can be taken apart.
//!
//! The client's user id is the owner of a socket it creates itself, so no
//! library call and no `/proc` is needed.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// The bus daemon's name, path and interface.
pub const BUS_NAME: &str = "org.freedesktop.DBus";
/// The bus daemon's object path.
pub const BUS_PATH: &str = "/org/freedesktop/DBus";

/// The largest message accepted (the specification's limit).
const MAX_MESSAGE: usize = 128 << 20;

/// How many signals are kept while waiting for replies.
const MAX_QUEUED_SIGNALS: usize = 256;

/// Message types.
const METHOD_CALL: u8 = 1;
const METHOD_RETURN: u8 = 2;
const ERROR: u8 = 3;
const SIGNAL: u8 = 4;

/// Header field codes.
const FIELD_PATH: u8 = 1;
const FIELD_INTERFACE: u8 = 2;
const FIELD_MEMBER: u8 = 3;
const FIELD_ERROR_NAME: u8 = 4;
const FIELD_REPLY_SERIAL: u8 = 5;
const FIELD_DESTINATION: u8 = 6;
const FIELD_SENDER: u8 = 7;
const FIELD_SIGNATURE: u8 = 8;

/// A bus address the client can connect to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Address {
    /// `unix:path=<path>`.
    Path(PathBuf),
    /// `unix:abstract=<name>`.
    Abstract(Vec<u8>),
}

impl std::fmt::Display for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Address::Path(path) => write!(f, "unix:path={}", path.display()),
            Address::Abstract(name) => {
                write!(f, "unix:abstract={}", String::from_utf8_lossy(name))
            }
        }
    }
}

/// The session bus address: the first entry of `DBUS_SESSION_BUS_ADDRESS`
/// when it is `unix:path=` or `unix:abstract=`; otherwise
/// `unix:path=<XDG_RUNTIME_DIR>/bus`; `None` when neither gives one.
pub fn session_address(variable: Option<&str>, runtime_dir: Option<&str>) -> Option<Address> {
    variable
        .and_then(|v| v.split(';').next())
        .and_then(parse_entry)
        .or_else(|| {
            runtime_dir
                .filter(|dir| !dir.is_empty())
                .map(|dir| Address::Path(PathBuf::from(dir).join("bus")))
        })
}

/// One address entry, `unix:key=value,...`; `None` unless it names a path
/// or an abstract socket.
fn parse_entry(entry: &str) -> Option<Address> {
    let pairs = entry.strip_prefix("unix:")?;
    for pair in pairs.split(',') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        let value = unescape(value)?;
        match key {
            "path" if !value.is_empty() => {
                return Some(Address::Path(PathBuf::from(String::from_utf8(value).ok()?)));
            }
            "abstract" if !value.is_empty() => return Some(Address::Abstract(value)),
            _ => {}
        }
    }
    None
}

/// Undoes the `%XX` escapes of an address value.
fn unescape(value: &str) -> Option<Vec<u8>> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Some(out)
}

/// The numeric user id the process runs with: the owner of a socket it
/// creates.
pub fn own_uid() -> io::Result<u32> {
    let (socket, _peer) = UnixStream::pair()?;
    let file = File::from(OwnedFd::from(socket));
    Ok(file.metadata()?.uid())
}

/// A value read from a message.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// `y`.
    Byte(u8),
    /// `b`.
    Bool(bool),
    /// `n`.
    Int16(i16),
    /// `q`.
    Uint16(u16),
    /// `i`.
    Int32(i32),
    /// `u`.
    Uint32(u32),
    /// `x`.
    Int64(i64),
    /// `t`.
    Uint64(u64),
    /// `d`.
    Double(f64),
    /// `s`.
    Str(String),
    /// `o`.
    ObjectPath(String),
    /// `g`.
    Signature(String),
    /// `h`: an index into the message's file descriptors.
    UnixFd(u32),
    /// `v`.
    Variant(Box<Value>),
    /// `a` of anything but dictionary entries.
    Array(Vec<Value>),
    /// `a{..}`.
    Dict(Vec<(Value, Value)>),
    /// `(..)`.
    Struct(Vec<Value>),
}

impl Value {
    /// The text of a string, object path or signature.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) | Value::ObjectPath(s) | Value::Signature(s) => Some(s),
            _ => None,
        }
    }

    /// A `u`.
    pub fn as_u32(&self) -> Option<u32> {
        match self {
            Value::Uint32(n) => Some(*n),
            _ => None,
        }
    }

    /// The value inside a variant; the value itself otherwise.
    pub fn unwrap_variant(&self) -> &Value {
        match self {
            Value::Variant(inner) => inner.unwrap_variant(),
            other => other,
        }
    }

    /// An array of strings.
    pub fn as_strings(&self) -> Option<Vec<String>> {
        match self {
            Value::Array(items) => items
                .iter()
                .map(|v| v.as_str().map(str::to_owned))
                .collect(),
            _ => None,
        }
    }

    /// The value as JSON: numbers, strings and booleans as themselves,
    /// arrays and structures as arrays, dictionaries with string keys as
    /// objects (others as arrays of pairs), variants as their contents.
    pub fn to_json(&self) -> serde_json::Value {
        use serde_json::Value as J;
        match self {
            Value::Byte(n) => J::from(*n),
            Value::Bool(b) => J::from(*b),
            Value::Int16(n) => J::from(*n),
            Value::Uint16(n) => J::from(*n),
            Value::Int32(n) => J::from(*n),
            Value::Uint32(n) | Value::UnixFd(n) => J::from(*n),
            Value::Int64(n) => J::from(*n),
            Value::Uint64(n) => J::from(*n),
            Value::Double(d) => J::from(*d),
            Value::Str(s) | Value::ObjectPath(s) | Value::Signature(s) => J::from(s.as_str()),
            Value::Variant(inner) => inner.to_json(),
            Value::Array(items) | Value::Struct(items) => {
                J::Array(items.iter().map(Value::to_json).collect())
            }
            Value::Dict(pairs) => {
                if pairs.iter().all(|(k, _)| k.as_str().is_some()) {
                    J::Object(
                        pairs
                            .iter()
                            .map(|(k, v)| (k.as_str().unwrap_or_default().to_owned(), v.to_json()))
                            .collect(),
                    )
                } else {
                    J::Array(
                        pairs
                            .iter()
                            .map(|(k, v)| J::Array(vec![k.to_json(), v.to_json()]))
                            .collect(),
                    )
                }
            }
        }
    }
}

/// A message received from the bus.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    /// 1 method call, 2 method return, 3 error, 4 signal.
    pub kind: u8,
    /// Its serial.
    pub serial: u32,
    /// The serial it answers.
    pub reply_serial: Option<u32>,
    /// Object path.
    pub path: Option<String>,
    /// Interface.
    pub interface: Option<String>,
    /// Member.
    pub member: Option<String>,
    /// Error name.
    pub error_name: Option<String>,
    /// Sender.
    pub sender: Option<String>,
    /// The body's values.
    pub body: Vec<Value>,
}

impl Message {
    /// Whether it is the signal `interface.member`.
    pub fn is_signal(&self, interface: &str, member: &str) -> bool {
        self.kind == SIGNAL
            && self.interface.as_deref() == Some(interface)
            && self.member.as_deref() == Some(member)
    }
}

/// Why connecting to the bus failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectError {
    /// No socket at the address, or the connection was refused.
    Unavailable(String),
    /// The bus did not answer in time.
    Timeout,
    /// Authentication or `Hello` failed.
    Failed(String),
}

impl std::fmt::Display for ConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConnectError::Unavailable(why) => write!(f, "cannot connect to the bus: {why}"),
            ConnectError::Timeout => f.write_str("the bus did not answer in time"),
            ConnectError::Failed(why) => write!(f, "the bus refused the connection: {why}"),
        }
    }
}

/// Why a method call gave no result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallError {
    /// No reply within the timeout.
    Timeout,
    /// An error reply: its name and message.
    Remote {
        /// The error name.
        name: String,
        /// The error's message, empty when it carried none.
        message: String,
    },
    /// The connection failed or a message was malformed.
    Failed(String),
}

impl CallError {
    /// Whether it is the error reply `name`.
    pub fn is(&self, name: &str) -> bool {
        matches!(self, CallError::Remote { name: n, .. } if n == name)
    }
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallError::Timeout => f.write_str("no reply in time"),
            CallError::Remote { name, message } if message.is_empty() => f.write_str(name),
            CallError::Remote { name, message } => write!(f, "{name}: {message}"),
            CallError::Failed(why) => f.write_str(why),
        }
    }
}

/// A method call.
#[derive(Debug, Clone, Copy)]
pub struct Call<'a> {
    /// Destination bus name.
    pub destination: &'a str,
    /// Object path.
    pub path: &'a str,
    /// Interface.
    pub interface: &'a str,
    /// Member.
    pub member: &'a str,
    /// String arguments, marshalled as `s` each.
    pub args: &'a [&'a str],
}

/// A connection to a bus.
#[derive(Debug)]
pub struct Connection {
    stream: UnixStream,
    input: Vec<u8>,
    serial: u32,
    signals: Vec<Message>,
    unique_name: String,
}

impl Connection {
    /// Connects, authenticates and says `Hello`, each step within
    /// `timeout`.
    pub fn open(address: &Address, timeout: Duration) -> Result<Connection, ConnectError> {
        let stream = match address {
            Address::Path(path) => UnixStream::connect(path),
            Address::Abstract(name) => connect_abstract(name),
        }
        .map_err(|e| ConnectError::Unavailable(format!("{address}: {e}")))?;
        let mut connection = Connection {
            stream,
            input: Vec::new(),
            serial: 0,
            signals: Vec::new(),
            unique_name: String::new(),
        };
        connection.authenticate(timeout)?;
        let hello = connection
            .call(
                &Call {
                    destination: BUS_NAME,
                    path: BUS_PATH,
                    interface: BUS_NAME,
                    member: "Hello",
                    args: &[],
                },
                timeout,
            )
            .map_err(|e| match e {
                CallError::Timeout => ConnectError::Timeout,
                other => ConnectError::Failed(format!("Hello: {other}")),
            })?;
        connection.unique_name = hello
            .first()
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| ConnectError::Failed("Hello returned no name".to_owned()))?;
        Ok(connection)
    }

    /// The unique name the bus assigned.
    pub fn unique_name(&self) -> &str {
        &self.unique_name
    }

    /// `EXTERNAL` authentication with the user id in hex-encoded ASCII.
    fn authenticate(&mut self, timeout: Duration) -> Result<(), ConnectError> {
        let deadline = Instant::now() + timeout;
        let uid = own_uid().map_err(|e| ConnectError::Failed(format!("user id: {e}")))?;
        let hex = hex_ascii(&uid.to_string());
        let failed = |e: Transport| match e {
            Transport::Timeout => ConnectError::Timeout,
            Transport::Failed(why) => ConnectError::Failed(why),
        };
        self.write_all(format!("\0AUTH EXTERNAL {hex}\r\n").as_bytes(), deadline)
            .map_err(failed)?;
        let line = self.read_line(deadline).map_err(failed)?;
        if !line.starts_with("OK ") {
            return Err(ConnectError::Failed(format!(
                "authentication failed: {}",
                line.trim_end()
            )));
        }
        self.write_all(b"BEGIN\r\n", deadline).map_err(failed)
    }

    fn write_all(&mut self, bytes: &[u8], deadline: Instant) -> Result<(), Transport> {
        let left = remaining(deadline)?;
        self.stream
            .set_write_timeout(Some(left))
            .and_then(|()| self.stream.write_all(bytes))
            .map_err(transport)
    }

    /// Reads more bytes into the input buffer.
    fn fill(&mut self, deadline: Instant) -> Result<(), Transport> {
        let left = remaining(deadline)?;
        let mut chunk = [0u8; 8192];
        loop {
            let read = self
                .stream
                .set_read_timeout(Some(left))
                .and_then(|()| self.stream.read(&mut chunk));
            match read {
                Ok(0) => return Err(Transport::Failed("the bus closed the connection".into())),
                Ok(n) => {
                    self.input.extend_from_slice(&chunk[..n]);
                    return Ok(());
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(transport(e)),
            }
        }
    }

    /// One line of the authentication conversation, `\r\n` included.
    fn read_line(&mut self, deadline: Instant) -> Result<String, Transport> {
        loop {
            if let Some(end) = self.input.windows(2).position(|w| w == b"\r\n") {
                let line: Vec<u8> = self.input.drain(..end + 2).collect();
                return Ok(String::from_utf8_lossy(&line).into_owned());
            }
            if self.input.len() > 16384 {
                return Err(Transport::Failed("authentication line too long".into()));
            }
            self.fill(deadline)?;
        }
    }

    /// The next message from the bus.
    fn read_message(&mut self, deadline: Instant) -> Result<Message, Transport> {
        loop {
            if let Some(total) = message_length(&self.input)? {
                if self.input.len() >= total {
                    let bytes: Vec<u8> = self.input.drain(..total).collect();
                    return parse_message(&bytes).map_err(Transport::Failed);
                }
            }
            self.fill(deadline)?;
        }
    }

    /// Calls a method and waits up to `timeout` for its reply. Signals
    /// that arrive meanwhile are kept for [`Connection::wait_signal`].
    pub fn call(&mut self, call: &Call<'_>, timeout: Duration) -> Result<Vec<Value>, CallError> {
        let deadline = Instant::now() + timeout;
        self.serial = self.serial.wrapping_add(1).max(1);
        let serial = self.serial;
        let bytes = encode_call(call, serial).map_err(CallError::Failed)?;
        self.write_all(&bytes, deadline).map_err(call_error)?;
        loop {
            let message = self.read_message(deadline).map_err(call_error)?;
            match message.kind {
                METHOD_RETURN | ERROR if message.reply_serial == Some(serial) => {
                    if message.kind == METHOD_RETURN {
                        return Ok(message.body);
                    }
                    let text = message
                        .body
                        .first()
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    return Err(CallError::Remote {
                        name: message.error_name.unwrap_or_default(),
                        message: text,
                    });
                }
                SIGNAL => {
                    if self.signals.len() >= MAX_QUEUED_SIGNALS {
                        self.signals.remove(0);
                    }
                    self.signals.push(message);
                }
                _ => {}
            }
        }
    }

    /// Waits until the deadline for a signal `accept` accepts, looking at
    /// the signals kept while waiting for replies first.
    pub fn wait_signal(
        &mut self,
        deadline: Instant,
        accept: impl Fn(&Message) -> bool,
    ) -> Result<Message, CallError> {
        if let Some(index) = self.signals.iter().position(&accept) {
            return Ok(self.signals.remove(index));
        }
        loop {
            let message = self.read_message(deadline).map_err(call_error)?;
            if message.kind == SIGNAL && accept(&message) {
                return Ok(message);
            }
        }
    }
}

/// Text as the hex digits of its bytes, as `EXTERNAL` wants the user id.
fn hex_ascii(text: &str) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(text.len() * 2);
    for b in text.bytes() {
        out.push(DIGITS[usize::from(b >> 4)] as char);
        out.push(DIGITS[usize::from(b & 0xf)] as char);
    }
    out
}

/// Connects to an abstract socket.
fn connect_abstract(name: &[u8]) -> io::Result<UnixStream> {
    use std::os::linux::net::SocketAddrExt;
    let addr = std::os::unix::net::SocketAddr::from_abstract_name(name)?;
    UnixStream::connect_addr(&addr)
}

/// Transport-level failures.
#[derive(Debug)]
enum Transport {
    Timeout,
    Failed(String),
}

fn transport(e: io::Error) -> Transport {
    match e.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => Transport::Timeout,
        _ => Transport::Failed(e.to_string()),
    }
}

fn call_error(e: Transport) -> CallError {
    match e {
        Transport::Timeout => CallError::Timeout,
        Transport::Failed(why) => CallError::Failed(why),
    }
}

fn remaining(deadline: Instant) -> Result<Duration, Transport> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        Err(Transport::Timeout)
    } else {
        Ok(left)
    }
}

/// The length of the message at the start of `input`, once its fixed
/// header is there.
fn message_length(input: &[u8]) -> Result<Option<usize>, Transport> {
    if input.len() < 16 {
        return Ok(None);
    }
    let big = match input[0] {
        b'l' => false,
        b'B' => true,
        other => {
            return Err(Transport::Failed(format!(
                "a message with byte order {other:#x}"
            )));
        }
    };
    let word = |at: usize| {
        let bytes = [input[at], input[at + 1], input[at + 2], input[at + 3]];
        if big {
            u32::from_be_bytes(bytes)
        } else {
            u32::from_le_bytes(bytes)
        }
    };
    let body = word(4) as usize;
    let fields = word(12) as usize;
    let total = align(16 + fields, 8) + body;
    if total > MAX_MESSAGE {
        return Err(Transport::Failed(format!(
            "a message of {total} bytes is too large"
        )));
    }
    Ok(Some(total))
}

fn align(n: usize, to: usize) -> usize {
    n.div_ceil(to) * to
}

/// Marshals a method call with string arguments, little-endian.
fn encode_call(call: &Call<'_>, serial: u32) -> Result<Vec<u8>, String> {
    let mut body = Encoder::default();
    for arg in call.args {
        body.string(arg)?;
    }
    let signature = "s".repeat(call.args.len());
    let mut fields = vec![
        (FIELD_PATH, "o", call.path),
        (FIELD_DESTINATION, "s", call.destination),
        (FIELD_INTERFACE, "s", call.interface),
        (FIELD_MEMBER, "s", call.member),
    ];
    if !signature.is_empty() {
        fields.push((FIELD_SIGNATURE, "g", signature.as_str()));
    }
    let mut out = Encoder::default();
    out.byte(b'l');
    out.byte(METHOD_CALL);
    out.byte(0);
    out.byte(1);
    out.u32(u32::try_from(body.bytes.len()).map_err(|_| "body too large".to_owned())?);
    out.u32(serial);
    let length_at = out.bytes.len();
    out.u32(0);
    out.align(8);
    let start = out.bytes.len();
    for (code, ty, value) in fields {
        out.align(8);
        out.byte(code);
        out.signature(ty)?;
        match ty {
            "g" => out.signature(value)?,
            _ => out.string(value)?,
        }
    }
    let length = u32::try_from(out.bytes.len() - start).map_err(|_| "header too large")?;
    out.bytes[length_at..length_at + 4].copy_from_slice(&length.to_le_bytes());
    out.align(8);
    out.bytes.extend_from_slice(&body.bytes);
    Ok(out.bytes)
}

/// Little-endian marshalling of the types a call needs.
#[derive(Debug, Default)]
struct Encoder {
    bytes: Vec<u8>,
}

impl Encoder {
    fn align(&mut self, to: usize) {
        let target = align(self.bytes.len(), to);
        self.bytes.resize(target, 0);
    }

    fn byte(&mut self, b: u8) {
        self.bytes.push(b);
    }

    fn u32(&mut self, n: u32) {
        self.align(4);
        self.bytes.extend_from_slice(&n.to_le_bytes());
    }

    fn string(&mut self, s: &str) -> Result<(), String> {
        if s.contains('\0') {
            return Err("a string holds a NUL byte".to_owned());
        }
        self.u32(u32::try_from(s.len()).map_err(|_| "string too long")?);
        self.bytes.extend_from_slice(s.as_bytes());
        self.bytes.push(0);
        Ok(())
    }

    fn signature(&mut self, s: &str) -> Result<(), String> {
        let length = u8::try_from(s.len()).map_err(|_| "signature too long")?;
        self.bytes.push(length);
        self.bytes.extend_from_slice(s.as_bytes());
        self.bytes.push(0);
        Ok(())
    }
}

/// Takes a whole message apart.
fn parse_message(bytes: &[u8]) -> Result<Message, String> {
    let big = bytes[0] == b'B';
    let mut d = Decoder {
        bytes,
        pos: 1,
        big,
        depth: 0,
    };
    let kind = d.byte()?;
    let _flags = d.byte()?;
    let version = d.byte()?;
    if version != 1 {
        return Err(format!("protocol version {version}"));
    }
    let body_length = d.u32()? as usize;
    let serial = d.u32()?;
    let fields = d.value(b"a(yv)")?;
    d.align(8)?;
    let body_start = d.pos;
    if body_start + body_length != bytes.len() {
        return Err("the body length does not match".to_owned());
    }
    let mut message = Message {
        kind,
        serial,
        reply_serial: None,
        path: None,
        interface: None,
        member: None,
        error_name: None,
        sender: None,
        body: Vec::new(),
    };
    let mut signature = String::new();
    if let Value::Array(fields) = fields {
        for field in fields {
            let Value::Struct(parts) = field else {
                continue;
            };
            let (Some(Value::Byte(code)), Some(value)) = (parts.first(), parts.get(1)) else {
                continue;
            };
            let value = value.unwrap_variant();
            let text = value.as_str().map(str::to_owned);
            match *code {
                FIELD_PATH => message.path = text,
                FIELD_INTERFACE => message.interface = text,
                FIELD_MEMBER => message.member = text,
                FIELD_ERROR_NAME => message.error_name = text,
                FIELD_REPLY_SERIAL => message.reply_serial = value.as_u32(),
                FIELD_SENDER => message.sender = text,
                FIELD_SIGNATURE => signature = text.unwrap_or_default(),
                _ => {}
            }
        }
    }
    let mut body = Decoder {
        bytes,
        pos: body_start,
        big,
        depth: 0,
    };
    let mut rest = signature.as_bytes();
    while !rest.is_empty() {
        let (ty, tail) = single_type(rest)?;
        message.body.push(body.value(ty)?);
        rest = tail;
    }
    Ok(message)
}

/// Splits the first complete type off a signature.
fn single_type(sig: &[u8]) -> Result<(&[u8], &[u8]), String> {
    let end = type_end(sig, 0, 0)?;
    Ok(sig.split_at(end))
}

fn type_end(sig: &[u8], at: usize, depth: usize) -> Result<usize, String> {
    if depth > 64 {
        return Err("signature nested too deeply".to_owned());
    }
    match sig.get(at) {
        None => Err("truncated signature".to_owned()),
        Some(b'a') => type_end(sig, at + 1, depth + 1),
        Some(b'(') => {
            let mut i = at + 1;
            while sig.get(i) != Some(&b')') {
                if i >= sig.len() {
                    return Err("unterminated structure in a signature".to_owned());
                }
                i = type_end(sig, i, depth + 1)?;
            }
            Ok(i + 1)
        }
        Some(b'{') => {
            let key = type_end(sig, at + 1, depth + 1)?;
            let value = type_end(sig, key, depth + 1)?;
            if sig.get(value) != Some(&b'}') {
                return Err("bad dictionary entry in a signature".to_owned());
            }
            Ok(value + 1)
        }
        Some(c) if b"ybnqiuxtdsoghv".contains(c) => Ok(at + 1),
        Some(c) => Err(format!("unknown type code {:?}", *c as char)),
    }
}

/// Reads values from a message, aligning against the message's start.
struct Decoder<'a> {
    bytes: &'a [u8],
    pos: usize,
    big: bool,
    depth: usize,
}

impl Decoder<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], String> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|&e| e <= self.bytes.len())
            .ok_or_else(|| "truncated message".to_owned())?;
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn align(&mut self, to: usize) -> Result<(), String> {
        let target = align(self.pos, to);
        self.take(target - self.pos).map(|_| ())
    }

    fn byte(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn fixed<const N: usize>(&mut self) -> Result<[u8; N], String> {
        self.align(N)?;
        let mut out = [0u8; N];
        out.copy_from_slice(self.take(N)?);
        if self.big {
            out.reverse();
        }
        Ok(out)
    }

    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.fixed::<4>()?))
    }

    fn text(&mut self, length: usize) -> Result<String, String> {
        let bytes = self.take(length)?.to_vec();
        if self.byte()? != 0 {
            return Err("a string is not NUL-terminated".to_owned());
        }
        String::from_utf8(bytes).map_err(|_| "a string is not UTF-8".to_owned())
    }

    fn value(&mut self, ty: &[u8]) -> Result<Value, String> {
        self.depth += 1;
        if self.depth > 64 {
            return Err("value nested too deeply".to_owned());
        }
        let value = self.value_inner(ty);
        self.depth -= 1;
        value
    }

    fn value_inner(&mut self, ty: &[u8]) -> Result<Value, String> {
        Ok(match ty.first().copied() {
            Some(b'y') => Value::Byte(self.byte()?),
            Some(b'b') => Value::Bool(self.u32()? != 0),
            Some(b'n') => Value::Int16(i16::from_le_bytes(self.fixed::<2>()?)),
            Some(b'q') => Value::Uint16(u16::from_le_bytes(self.fixed::<2>()?)),
            Some(b'i') => Value::Int32(i32::from_le_bytes(self.fixed::<4>()?)),
            Some(b'u') => Value::Uint32(self.u32()?),
            Some(b'h') => Value::UnixFd(self.u32()?),
            Some(b'x') => Value::Int64(i64::from_le_bytes(self.fixed::<8>()?)),
            Some(b't') => Value::Uint64(u64::from_le_bytes(self.fixed::<8>()?)),
            Some(b'd') => Value::Double(f64::from_le_bytes(self.fixed::<8>()?)),
            Some(b's') => {
                let length = self.u32()? as usize;
                Value::Str(self.text(length)?)
            }
            Some(b'o') => {
                let length = self.u32()? as usize;
                Value::ObjectPath(self.text(length)?)
            }
            Some(b'g') => {
                let length = self.byte()? as usize;
                Value::Signature(self.text(length)?)
            }
            Some(b'v') => {
                let length = self.byte()? as usize;
                let sig = self.text(length)?;
                let (inner, rest) = single_type(sig.as_bytes())?;
                if !rest.is_empty() {
                    return Err("a variant holds more than one type".to_owned());
                }
                let inner = inner.to_vec();
                Value::Variant(Box::new(self.value(&inner)?))
            }
            Some(b'a') => {
                let length = self.u32()? as usize;
                if length > 64 << 20 {
                    return Err("array too long".to_owned());
                }
                let element = &ty[1..];
                let element_align = match element.first() {
                    Some(b'(' | b'{' | b'x' | b't' | b'd') => 8,
                    Some(b'n' | b'q') => 2,
                    Some(b'y' | b'g' | b'v') => 1,
                    _ => 4,
                };
                self.align(element_align)?;
                let end = self.pos + length;
                if end > self.bytes.len() {
                    return Err("truncated array".to_owned());
                }
                let dict = element.first() == Some(&b'{');
                let mut items = Vec::new();
                let mut pairs = Vec::new();
                while self.pos < end {
                    if dict {
                        self.align(8)?;
                        let key_end = type_end(element, 1, 0)?;
                        let key = self.value(&element[1..key_end])?;
                        let value = self.value(&element[key_end..element.len() - 1])?;
                        pairs.push((key, value));
                    } else {
                        items.push(self.value(element)?);
                    }
                }
                if self.pos != end {
                    return Err("an array's elements overrun its length".to_owned());
                }
                if dict {
                    Value::Dict(pairs)
                } else {
                    Value::Array(items)
                }
            }
            Some(b'(') => {
                self.align(8)?;
                let mut items = Vec::new();
                let mut i = 1;
                while ty.get(i) != Some(&b')') {
                    let end = type_end(ty, i, 0)?;
                    items.push(self.value(&ty[i..end])?);
                    i = end;
                }
                Value::Struct(items)
            }
            _ => return Err(format!("cannot read type {}", String::from_utf8_lossy(ty))),
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::sync::mpsc;
    use std::thread;

    #[test]
    fn addresses() {
        let path = |p: &str| Some(Address::Path(PathBuf::from(p)));
        assert_eq!(
            session_address(Some("unix:path=/run/user/7/bus,guid=abc"), None),
            path("/run/user/7/bus")
        );
        assert_eq!(
            session_address(Some("unix:abstract=/tmp/dbus-x%2dy;unix:path=/b"), None),
            Some(Address::Abstract(b"/tmp/dbus-x-y".to_vec()))
        );
        // Only the first entry counts; anything else falls back.
        assert_eq!(
            session_address(Some("tcp:host=h,port=1;unix:path=/b"), Some("/run/user/7")),
            path("/run/user/7/bus")
        );
        assert_eq!(
            session_address(Some("unix:dir=/tmp"), Some("/r")),
            path("/r/bus")
        );
        assert_eq!(session_address(None, Some("/r")), path("/r/bus"));
        assert_eq!(session_address(Some(""), None), None);
        assert_eq!(session_address(None, Some("")), None);
        assert_eq!(session_address(None, None), None);
    }

    #[test]
    fn the_user_id_is_sent_as_hex_ascii() {
        assert_eq!(hex_ascii("1000"), "31303030");
        assert_eq!(hex_ascii("65534"), "3635353334");
    }

    #[test]
    fn the_user_id_is_the_owner_of_a_new_socket() {
        let dir = crate::testutil::TempTree::new();
        dir.file("probe", "");
        let owner = std::fs::metadata(dir.path("probe")).unwrap().uid();
        assert_eq!(own_uid().unwrap(), owner);
    }

    #[test]
    fn calls_are_marshalled_as_the_specification_says() {
        let bytes = encode_call(
            &Call {
                destination: "org.freedesktop.DBus",
                path: "/org/freedesktop/DBus",
                interface: "org.freedesktop.DBus",
                member: "GetNameOwner",
                args: &["org.freedesktop.Notifications"],
            },
            7,
        )
        .unwrap();
        assert_eq!(&bytes[..4], &[b'l', 1, 0, 1]);
        assert_eq!(bytes.len() % 8, (4 + 29 + 1) % 8);
        let message = parse_message(&bytes).unwrap();
        assert_eq!(message.kind, METHOD_CALL);
        assert_eq!(message.serial, 7);
        assert_eq!(message.member.as_deref(), Some("GetNameOwner"));
        assert_eq!(message.path.as_deref(), Some("/org/freedesktop/DBus"));
        assert_eq!(
            message.body,
            [Value::Str("org.freedesktop.Notifications".into())]
        );
        assert_eq!(message_length(&bytes).unwrap(), Some(bytes.len()));
    }

    /// Builds a reply the way a bus would, in either byte order.
    pub(crate) fn reply(
        big: bool,
        kind: u8,
        reply_serial: u32,
        extra: &[(u8, &str, &str)],
        signature: &str,
        body: &[u8],
    ) -> Vec<u8> {
        let mut fields: Vec<u8> = Vec::new();
        // Every number below starts 4-aligned: the header fields begin
        // 8-aligned, and a code, a one-letter signature and its NUL take 4.
        let put32 = |v: &mut Vec<u8>, n: u32| {
            debug_assert_eq!(v.len() % 4, 0);
            v.extend_from_slice(&if big {
                n.to_be_bytes()
            } else {
                n.to_le_bytes()
            });
        };
        // The header starts at offset 16 of the message, so 8-alignment of
        // `fields` matches the message's.
        let add = |fields: &mut Vec<u8>, code: u8, ty: &str, value: &[u8], number: Option<u32>| {
            while fields.len() % 8 != 0 {
                fields.push(0);
            }
            fields.push(code);
            fields.push(ty.len() as u8);
            fields.extend_from_slice(ty.as_bytes());
            fields.push(0);
            match number {
                Some(n) => put32(fields, n),
                None if ty == "g" => {
                    fields.push(value.len() as u8);
                    fields.extend_from_slice(value);
                    fields.push(0);
                }
                None => {
                    put32(fields, value.len() as u32);
                    fields.extend_from_slice(value);
                    fields.push(0);
                }
            }
        };
        add(
            &mut fields,
            FIELD_REPLY_SERIAL,
            "u",
            b"",
            Some(reply_serial),
        );
        for (code, ty, value) in extra {
            add(&mut fields, *code, ty, value.as_bytes(), None);
        }
        if !signature.is_empty() {
            add(
                &mut fields,
                FIELD_SIGNATURE,
                "g",
                signature.as_bytes(),
                None,
            );
        }
        let mut out = vec![if big { b'B' } else { b'l' }, kind, 0, 1];
        put32(&mut out, body.len() as u32);
        put32(&mut out, 1000 + reply_serial);
        put32(&mut out, fields.len() as u32);
        out.extend_from_slice(&fields);
        while out.len() % 8 != 0 {
            out.push(0);
        }
        out.extend_from_slice(body);
        out
    }

    fn le_string(s: &str) -> Vec<u8> {
        let mut v = (s.len() as u32).to_le_bytes().to_vec();
        v.extend_from_slice(s.as_bytes());
        v.push(0);
        v
    }

    #[test]
    fn replies_of_both_byte_orders_and_nested_types() {
        // ReadOne → v holding u32 2, little-endian.
        let body = [1u8, b'u', 0, 0, 2, 0, 0, 0];
        let message = parse_message(&reply(false, METHOD_RETURN, 3, &[], "v", &body)).unwrap();
        assert_eq!(message.reply_serial, Some(3));
        assert_eq!(message.body[0].unwrap_variant(), &Value::Uint32(2));
        assert_eq!(message.body[0].to_json(), serde_json::json!(2));
        // as, big-endian.
        let mut body = Vec::new();
        let items: Vec<u8> = {
            let mut v = Vec::new();
            for s in ["a", "bc"] {
                while v.len() % 4 != 0 {
                    v.push(0);
                }
                v.extend_from_slice(&(s.len() as u32).to_be_bytes());
                v.extend_from_slice(s.as_bytes());
                v.push(0);
            }
            v
        };
        body.extend_from_slice(&(items.len() as u32).to_be_bytes());
        body.extend_from_slice(&items);
        let message = parse_message(&reply(true, METHOD_RETURN, 4, &[], "as", &body)).unwrap();
        assert_eq!(
            message.body[0].as_strings().unwrap(),
            ["a".to_owned(), "bc".to_owned()]
        );
        // a{sv} and an error with its message.
        // The key ends at offset 14; the variant's signature follows
        // unaligned (14..17), then its string at the next multiple of
        // four (20).
        let mut entry = le_string("k");
        entry.extend_from_slice(&[1, b's', 0, 0, 0, 0]);
        entry.extend_from_slice(&le_string("v"));
        let mut body = (entry.len() as u32).to_le_bytes().to_vec();
        body.extend_from_slice(&[0, 0, 0, 0]);
        body.extend_from_slice(&entry);
        let message = parse_message(&reply(false, METHOD_RETURN, 5, &[], "a{sv}", &body)).unwrap();
        assert_eq!(message.body[0].to_json(), serde_json::json!({"k": "v"}));
        let error = reply(
            false,
            ERROR,
            6,
            &[(
                FIELD_ERROR_NAME,
                "s",
                "org.freedesktop.DBus.Error.ServiceUnknown",
            )],
            "s",
            &le_string("no such name"),
        );
        let message = parse_message(&error).unwrap();
        assert_eq!(
            message.error_name.as_deref(),
            Some("org.freedesktop.DBus.Error.ServiceUnknown")
        );
        assert!(parse_message(&error[..error.len() - 1]).is_err());
    }

    /// A stand-in bus that authenticates and answers `Hello`, then runs
    /// `serve` over the decoded calls.
    pub(crate) fn fake_bus(
        serve: impl FnOnce(&mut UnixStream, &mpsc::Sender<Message>) + Send + 'static,
    ) -> (crate::testutil::TempTree, Address, mpsc::Receiver<Message>) {
        let dir = crate::testutil::TempTree::new();
        let path = dir.path("bus");
        let listener = UnixListener::bind(&path).unwrap();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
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
            stream.write_all(b"OK 0123456789abcdef\r\n").unwrap();
            let mut begin = [0u8; 7];
            stream.read_exact(&mut begin).unwrap();
            assert_eq!(&begin, b"BEGIN\r\n");
            let hello = read_call(&mut stream);
            assert_eq!(hello.member.as_deref(), Some("Hello"));
            stream
                .write_all(&reply(
                    false,
                    METHOD_RETURN,
                    hello.serial,
                    &[],
                    "s",
                    &le_string(":1.42"),
                ))
                .unwrap();
            serve(&mut stream, &tx);
        });
        (dir, Address::Path(path), rx)
    }

    pub(crate) fn read_call(stream: &mut UnixStream) -> Message {
        try_read_call(stream).unwrap()
    }

    /// The next message, or `None` when the client hung up.
    pub(crate) fn try_read_call(stream: &mut UnixStream) -> Option<Message> {
        let mut buf = vec![0u8; 16];
        stream.read_exact(&mut buf).ok()?;
        let total = message_length(&buf).unwrap().unwrap();
        buf.resize(total, 0);
        stream.read_exact(&mut buf[16..]).unwrap();
        Some(parse_message(&buf).unwrap())
    }

    #[test]
    fn calls_match_replies_by_serial_and_keep_signals() {
        let (_dir, address, _rx) = fake_bus(|stream, _| {
            let call = read_call(stream);
            assert_eq!(call.member.as_deref(), Some("GetNameOwner"));
            // A late reply to another serial, a signal, then the reply.
            stream
                .write_all(&reply(
                    false,
                    METHOD_RETURN,
                    999,
                    &[],
                    "s",
                    &le_string("stale"),
                ))
                .unwrap();
            stream
                .write_all(&reply(
                    false,
                    SIGNAL,
                    0,
                    &[
                        (FIELD_INTERFACE, "s", "org.example.I"),
                        (FIELD_MEMBER, "s", "Changed"),
                    ],
                    "",
                    &[],
                ))
                .unwrap();
            stream
                .write_all(&reply(
                    false,
                    METHOD_RETURN,
                    call.serial,
                    &[],
                    "s",
                    &le_string(":1.7"),
                ))
                .unwrap();
            let call = read_call(stream);
            stream
                .write_all(&reply(
                    false,
                    ERROR,
                    call.serial,
                    &[(
                        FIELD_ERROR_NAME,
                        "s",
                        "org.freedesktop.DBus.Error.NameHasNoOwner",
                    )],
                    "s",
                    &le_string("nobody"),
                ))
                .unwrap();
            // The third call gets no reply at all.
            let _ = read_call(stream);
            std::thread::sleep(Duration::from_millis(500));
        });
        let mut bus = Connection::open(&address, Duration::from_secs(5)).unwrap();
        assert_eq!(bus.unique_name(), ":1.42");
        let call = |member| Call {
            destination: BUS_NAME,
            path: BUS_PATH,
            interface: BUS_NAME,
            member,
            args: &["org.freedesktop.Notifications"],
        };
        let owner = bus
            .call(&call("GetNameOwner"), Duration::from_secs(5))
            .unwrap();
        assert_eq!(owner, [Value::Str(":1.7".into())]);
        let error = bus
            .call(&call("GetNameOwner"), Duration::from_secs(5))
            .unwrap_err();
        assert!(error.is("org.freedesktop.DBus.Error.NameHasNoOwner"));
        assert_eq!(
            error.to_string(),
            "org.freedesktop.DBus.Error.NameHasNoOwner: nobody"
        );
        assert_eq!(
            bus.call(&call("ListQueuedOwners"), Duration::from_millis(200)),
            Err(CallError::Timeout)
        );
        let signal = bus
            .wait_signal(Instant::now() + Duration::from_secs(1), |m| {
                m.is_signal("org.example.I", "Changed")
            })
            .unwrap();
        assert_eq!(signal.member.as_deref(), Some("Changed"));
    }

    #[test]
    fn a_missing_socket_is_unavailable() {
        let dir = crate::testutil::TempTree::new();
        let address = Address::Path(dir.path("no-bus"));
        assert!(matches!(
            Connection::open(&address, Duration::from_secs(1)),
            Err(ConnectError::Unavailable(_))
        ));
    }

    #[test]
    fn abstract_addresses_print_and_pairs_without_a_value_are_skipped() {
        assert_eq!(
            Address::Abstract(b"/tmp/dbus-x".to_vec()).to_string(),
            "unix:abstract=/tmp/dbus-x"
        );
        assert_eq!(
            session_address(Some("unix:guid=1,flag,path=/run/bus"), None),
            Some(Address::Path(PathBuf::from("/run/bus")))
        );
    }

    #[test]
    fn every_value_as_json_and_the_accessors_of_other_kinds() {
        use serde_json::json;
        let values = [
            (Value::Byte(7), json!(7)),
            (Value::Bool(true), json!(true)),
            (Value::Int16(-2), json!(-2)),
            (Value::Uint16(2), json!(2)),
            (Value::Int32(-3), json!(-3)),
            (Value::UnixFd(3), json!(3)),
            (Value::Int64(-5), json!(-5)),
            (Value::Uint64(5), json!(5)),
            (Value::Double(1.5), json!(1.5)),
            (Value::Signature("as".into()), json!("as")),
            (
                Value::Struct(vec![Value::Str("a".into()), Value::Uint32(1)]),
                json!(["a", 1]),
            ),
            (
                Value::Dict(vec![(Value::Uint32(1), Value::Str("one".into()))]),
                json!([[1, "one"]]),
            ),
        ];
        for (value, expected) in values {
            assert_eq!(value.to_json(), expected, "{value:?}");
        }
        assert_eq!(Value::Str("1".into()).as_u32(), None);
        assert_eq!(Value::Uint32(1).as_str(), None);
        assert_eq!(Value::Uint32(1).as_strings(), None);
    }

    #[test]
    fn connection_and_call_errors_read_as_sentences() {
        assert_eq!(
            ConnectError::Unavailable("/run/bus: refused".into()).to_string(),
            "cannot connect to the bus: /run/bus: refused"
        );
        assert_eq!(
            ConnectError::Timeout.to_string(),
            "the bus did not answer in time"
        );
        assert_eq!(
            ConnectError::Failed("no".into()).to_string(),
            "the bus refused the connection: no"
        );
        assert_eq!(CallError::Timeout.to_string(), "no reply in time");
        assert_eq!(CallError::Failed("gone".into()).to_string(), "gone");
    }

    /// A bus on a path of its own whose one connection `serve` handles from
    /// the first byte.
    fn raw_bus(
        serve: impl FnOnce(&mut UnixStream) + Send + 'static,
    ) -> (crate::testutil::TempTree, Address) {
        let dir = crate::testutil::TempTree::new();
        let path = dir.path("bus");
        let listener = UnixListener::bind(&path).unwrap();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            serve(&mut stream);
            let mut rest = Vec::new();
            let _ = stream.read_to_end(&mut rest);
        });
        (dir, Address::Path(path))
    }

    /// Authenticates the client, reads its `Hello` and answers it with
    /// `out`.
    fn hello(
        stream: &mut UnixStream,
        kind: u8,
        extra: &[(u8, &str, &str)],
        sig: &str,
        body: &[u8],
    ) {
        crate::probe::fake::authenticate(stream, "OK 0123456789abcdef\r\n");
        let call = read_call(stream);
        assert_eq!(call.member.as_deref(), Some("Hello"));
        stream
            .write_all(&reply(false, kind, call.serial, extra, sig, body))
            .unwrap();
    }

    #[test]
    fn a_bus_on_an_abstract_socket() {
        use std::os::linux::net::SocketAddrExt;
        let name = format!("/tmp/regolith-doctor-test-bus-{}", std::process::id());
        let addr = std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes()).unwrap();
        let listener = UnixListener::bind_addr(&addr).unwrap();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            hello(&mut stream, METHOD_RETURN, &[], "s", &le_string(":1.5"));
            let mut rest = Vec::new();
            let _ = stream.read_to_end(&mut rest);
        });
        let bus = Connection::open(
            &Address::Abstract(name.into_bytes()),
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(bus.unique_name(), ":1.5");
    }

    #[test]
    fn a_hello_that_fails_has_no_name_or_never_comes() {
        // Time enough for a bus that answers, even on a loaded machine; the
        // bus that never answers is given less, since it waits all of it.
        let open = |address: &Address, timeout| Connection::open(address, timeout).unwrap_err();
        let answered = Duration::from_secs(5);
        let (_dir, address) = raw_bus(|stream| {
            hello(
                stream,
                ERROR,
                &[(
                    FIELD_ERROR_NAME,
                    "s",
                    "org.freedesktop.DBus.Error.AccessDenied",
                )],
                "s",
                &le_string("no"),
            );
        });
        assert_eq!(
            open(&address, answered),
            ConnectError::Failed("Hello: org.freedesktop.DBus.Error.AccessDenied: no".to_owned())
        );
        let (_dir, address) =
            raw_bus(|stream| hello(stream, METHOD_RETURN, &[], "u", &[1, 0, 0, 0]));
        assert_eq!(
            open(&address, answered),
            ConnectError::Failed("Hello returned no name".to_owned())
        );
        let (_dir, address) = raw_bus(|stream| {
            crate::probe::fake::authenticate(stream, "OK 0123456789abcdef\r\n");
        });
        assert_eq!(
            open(&address, Duration::from_millis(300)),
            ConnectError::Timeout
        );
    }

    #[test]
    fn an_authentication_cut_short_or_without_an_end() {
        let open =
            |address: &Address| Connection::open(address, Duration::from_secs(5)).unwrap_err();
        let (_dir, address) = raw_bus(|stream| {
            let mut first = [0u8; 1];
            stream.read_exact(&mut first).unwrap();
            stream.shutdown(std::net::Shutdown::Both).unwrap();
        });
        assert_eq!(
            open(&address),
            ConnectError::Failed("the bus closed the connection".to_owned())
        );
        let (_dir, address) = raw_bus(|stream| stream.write_all(&[b'x'; 20000]).unwrap());
        assert_eq!(
            open(&address),
            ConnectError::Failed("authentication line too long".to_owned())
        );
    }

    #[test]
    fn signals_are_kept_the_oldest_dropped_and_waited_for() {
        let (_dir, address, _rx) = fake_bus(|stream, _| {
            let call = read_call(stream);
            let signal = |member: &str| {
                reply(
                    false,
                    SIGNAL,
                    0,
                    &[
                        (FIELD_INTERFACE, "s", "org.example.I"),
                        (FIELD_MEMBER, "s", member),
                    ],
                    "",
                    &[],
                )
            };
            for i in 0..=MAX_QUEUED_SIGNALS {
                stream.write_all(&signal(&format!("N{i}"))).unwrap();
            }
            let answer = reply(false, METHOD_RETURN, call.serial, &[], "", &[]);
            // The reply in parts: the fixed header not yet whole, then the
            // header whole but not the rest.
            stream.write_all(&answer[..10]).unwrap();
            std::thread::sleep(Duration::from_millis(50));
            stream.write_all(&answer[10..20]).unwrap();
            std::thread::sleep(Duration::from_millis(50));
            stream.write_all(&answer[20..]).unwrap();
            stream
                .write_all(&reply(false, METHOD_RETURN, 999, &[], "", &[]))
                .unwrap();
            stream.write_all(&signal("Other")).unwrap();
            stream.write_all(&signal("Late")).unwrap();
            std::thread::sleep(Duration::from_millis(500));
        });
        let mut bus = Connection::open(&address, Duration::from_secs(5)).unwrap();
        let call = Call {
            destination: BUS_NAME,
            path: BUS_PATH,
            interface: BUS_NAME,
            member: "AddMatch",
            args: &[],
        };
        assert_eq!(bus.call(&call, Duration::from_secs(5)), Ok(Vec::new()));
        let named = |name: &'static str| move |m: &Message| m.member.as_deref() == Some(name);
        let soon = || Instant::now() + Duration::from_secs(2);
        // Not kept: a reply to another call and another signal pass.
        assert_eq!(
            bus.wait_signal(soon(), named("Late"))
                .unwrap()
                .member
                .as_deref(),
            Some("Late")
        );
        // Kept from the wait for the reply, all but the oldest.
        assert_eq!(
            bus.wait_signal(soon(), named("N1"))
                .unwrap()
                .member
                .as_deref(),
            Some("N1")
        );
        assert_eq!(
            bus.wait_signal(Instant::now() + Duration::from_millis(100), named("N0")),
            Err(CallError::Timeout)
        );
    }

    #[test]
    fn a_call_with_a_nul_byte_or_no_time_left() {
        let (_dir, address, _rx) = fake_bus(|stream, _| {
            let _ = read_call(stream);
        });
        let mut bus = Connection::open(&address, Duration::from_secs(5)).unwrap();
        let call = Call {
            destination: BUS_NAME,
            path: BUS_PATH,
            interface: BUS_NAME,
            member: "GetNameOwner",
            args: &["a\0b"],
        };
        assert_eq!(
            bus.call(&call, Duration::from_secs(5)),
            Err(CallError::Failed("a string holds a NUL byte".to_owned()))
        );
        let call = Call { args: &[], ..call };
        assert_eq!(bus.call(&call, Duration::ZERO), Err(CallError::Timeout));
    }

    #[test]
    fn big_endian_frames_a_sender_and_frames_that_cannot_be_read() {
        let mut body = 1u32.to_be_bytes().to_vec();
        body.extend_from_slice(b"x\0");
        let bytes = reply(
            true,
            METHOD_RETURN,
            1,
            &[(FIELD_SENDER, "s", ":1.1")],
            "s",
            &body,
        );
        assert_eq!(message_length(&bytes).unwrap(), Some(bytes.len()));
        let message = parse_message(&bytes).unwrap();
        assert_eq!(message.sender.as_deref(), Some(":1.1"));
        assert_eq!(message.body, [Value::Str("x".into())]);
        let mut header = bytes[..16].to_vec();
        header[4..8].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(matches!(
            message_length(&header),
            Err(Transport::Failed(why)) if why.ends_with("bytes is too large")
        ));
        let mut order = bytes.clone();
        order[0] = b'x';
        assert!(matches!(
            message_length(&order),
            Err(Transport::Failed(why)) if why == "a message with byte order 0x78"
        ));
        let mut version = bytes.clone();
        version[3] = 2;
        assert_eq!(parse_message(&version).unwrap_err(), "protocol version 2");
    }

    #[test]
    fn signatures_that_cannot_be_read() {
        let deep = format!("{}y", "a".repeat(70));
        for (sig, error) in [
            (deep.as_str(), "signature nested too deeply"),
            ("{sss}", "bad dictionary entry in a signature"),
            ("z", "unknown type code 'z'"),
            ("a", "truncated signature"),
            ("(s", "unterminated structure in a signature"),
        ] {
            assert_eq!(single_type(sig.as_bytes()).unwrap_err(), error, "{sig}");
        }
        assert_eq!(single_type(b"(su)as").unwrap(), (&b"(su)"[..], &b"as"[..]));
    }

    fn decode(ty: &str, bytes: &[u8]) -> Result<Value, String> {
        let mut d = Decoder {
            bytes,
            pos: 0,
            big: false,
            depth: 0,
        };
        d.value(ty.as_bytes())
    }

    #[test]
    fn values_that_cannot_be_read_and_the_rarer_types() {
        assert_eq!(decode("b", &[1, 0, 0, 0]), Ok(Value::Bool(true)));
        assert_eq!(decode("h", &[2, 0, 0, 0]), Ok(Value::UnixFd(2)));
        assert_eq!(decode("q", &[2, 0]), Ok(Value::Uint16(2)));
        assert_eq!(decode("i", &[0xfe, 0xff, 0xff, 0xff]), Ok(Value::Int32(-2)));
        assert_eq!(
            decode("x", &[0xfd; 8]),
            Ok(Value::Int64(i64::from_le_bytes([0xfd; 8])))
        );
        assert_eq!(decode("t", &[1, 0, 0, 0, 0, 0, 0, 0]), Ok(Value::Uint64(1)));
        assert_eq!(decode("d", &1.5f64.to_le_bytes()), Ok(Value::Double(1.5)));
        assert_eq!(
            decode("an", &[4, 0, 0, 0, 1, 0, 2, 0]),
            Ok(Value::Array(vec![Value::Int16(1), Value::Int16(2)]))
        );
        let nested: Vec<u8> = [1u8, b'v', 0].repeat(70);
        for (ty, bytes, error) in [
            ("u", &[1u8, 2][..], "truncated message"),
            (
                "s",
                &[1, 0, 0, 0, b'a', b'x'][..],
                "a string is not NUL-terminated",
            ),
            ("s", &[1, 0, 0, 0, 0xff, 0][..], "a string is not UTF-8"),
            ("v", &nested[..], "value nested too deeply"),
            (
                "v",
                &[2, b's', b'u', 0][..],
                "a variant holds more than one type",
            ),
            ("ay", &[0, 0, 0, 5][..], "array too long"),
            ("ay", &[10, 0, 0, 0, 1][..], "truncated array"),
            (
                "au",
                &[3, 0, 0, 0, 1, 0, 0, 0][..],
                "an array's elements overrun its length",
            ),
            (")", &[][..], "cannot read type )"),
        ] {
            assert_eq!(decode(ty, bytes).unwrap_err(), error, "{ty}");
        }
    }
}
