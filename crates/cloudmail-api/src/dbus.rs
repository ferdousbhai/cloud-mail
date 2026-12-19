//! Pure-Rust D-Bus 1.0 wire-protocol client and message codec over Unix domain sockets.
//!
//! Speaks `EXTERNAL` SASL authentication over `$DBUS_SESSION_BUS_ADDRESS` (supporting `unix:path=`,
//! `unix:abstract=`, and `unix:runtime=yes`) with zero C libraries or async runtime dependencies,
//! keeping `cloudmail-api` and the `cloudmail` CLI completely GTK/GLib-free.

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::{SocketAddr, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const DBUS_DEST: &str = "org.freedesktop.DBus";
pub const DBUS_PATH: &str = "/org/freedesktop/DBus";
pub const DBUS_IFACE: &str = "org.freedesktop.DBus";

pub const MSG_METHOD_CALL: u8 = 1;
pub const MSG_METHOD_RETURN: u8 = 2;
pub const MSG_ERROR: u8 = 3;
pub const MSG_SIGNAL: u8 = 4;

const HDR_PATH: u8 = 1;
const HDR_INTERFACE: u8 = 2;
const HDR_MEMBER: u8 = 3;
const HDR_ERROR_NAME: u8 = 4;
const HDR_REPLY_SERIAL: u8 = 5;
const HDR_DESTINATION: u8 = 6;
const HDR_SENDER: u8 = 7;
const HDR_SIGNATURE: u8 = 8;

const MAX_HEADER_FIELDS: usize = 1024 * 1024;
const MAX_BODY_LEN: usize = 16 * 1024 * 1024;
const MAX_SIG_DEPTH: usize = 64;
const IO_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub enum DbusError {
    Io(io::Error),
    Protocol(String),
    Remote { name: String, message: String },
}

impl fmt::Display for DbusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => e.fmt(f),
            Self::Protocol(s) => f.write_str(s),
            Self::Remote { name, message } => {
                if message.is_empty() {
                    write!(f, "D-Bus error {name}")
                } else {
                    write!(f, "D-Bus error {name}: {message}")
                }
            }
        }
    }
}

impl std::error::Error for DbusError {}

impl From<io::Error> for DbusError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

fn proto(msg: impl Into<String>) -> DbusError {
    DbusError::Protocol(msg.into())
}

#[derive(Debug, Clone, PartialEq)]
pub enum DbusVal {
    Byte(u8),
    Bool(bool),
    I16(i16),
    U16(u16),
    I32(i32),
    U32(u32),
    I64(i64),
    U64(u64),
    F64(f64),
    Str(String),
    ObjectPath(String),
    Signature(String),
    Bytes(Vec<u8>),
    Array {
        elem_sig: String,
        items: Vec<DbusVal>,
    },
    Dict {
        key_sig: String,
        val_sig: String,
        entries: Vec<(DbusVal, DbusVal)>,
    },
    Struct(Vec<DbusVal>),
    Variant(Box<DbusVal>),
}

impl DbusVal {
    pub fn variant(inner: DbusVal) -> Self {
        Self::Variant(Box::new(inner))
    }

    pub fn unwrap_variant(&self) -> &Self {
        match self {
            Self::Variant(inner) => inner.unwrap_variant(),
            other => other,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self.unwrap_variant() {
            Self::Str(s) | Self::ObjectPath(s) | Self::Signature(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self.unwrap_variant() {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_u32(&self) -> Option<u32> {
        match self.unwrap_variant() {
            Self::U32(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self.unwrap_variant() {
            Self::Bytes(b) => Some(b.as_slice()),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[DbusVal]> {
        match self.unwrap_variant() {
            Self::Array { items, .. } => Some(items.as_slice()),
            _ => None,
        }
    }

    pub fn as_dict(&self) -> Option<&[(DbusVal, DbusVal)]> {
        match self.unwrap_variant() {
            Self::Dict { entries, .. } => Some(entries.as_slice()),
            _ => None,
        }
    }

    pub fn as_struct(&self) -> Option<&[DbusVal]> {
        match self.unwrap_variant() {
            Self::Struct(fields) => Some(fields.as_slice()),
            _ => None,
        }
    }

    pub fn signature(&self) -> String {
        match self {
            Self::Byte(_) => "y".into(),
            Self::Bool(_) => "b".into(),
            Self::I16(_) => "n".into(),
            Self::U16(_) => "q".into(),
            Self::I32(_) => "i".into(),
            Self::U32(_) => "u".into(),
            Self::I64(_) => "x".into(),
            Self::U64(_) => "t".into(),
            Self::F64(_) => "d".into(),
            Self::Str(_) => "s".into(),
            Self::ObjectPath(_) => "o".into(),
            Self::Signature(_) => "g".into(),
            Self::Bytes(_) => "ay".into(),
            Self::Array { elem_sig, .. } => format!("a{elem_sig}"),
            Self::Dict { key_sig, val_sig, .. } => format!("a{{{key_sig}{val_sig}}}"),
            Self::Struct(fields) => {
                let mut sig = String::from("(");
                for f in fields {
                    sig.push_str(&f.signature());
                }
                sig.push(')');
                sig
            }
            Self::Variant(_) => "v".into(),
        }
    }
}

/// A decoded D-Bus wire message.
#[derive(Debug, Clone)]
pub struct Message {
    pub msg_type: u8,
    pub serial: u32,
    pub reply_serial: Option<u32>,
    pub path: Option<String>,
    pub interface: Option<String>,
    pub member: Option<String>,
    pub sender: Option<String>,
    pub error_name: Option<String>,
    pub signature: String,
    pub args: Vec<DbusVal>,
}

enum BusEndpoint {
    Path(PathBuf),
    Abstract(Vec<u8>),
}

fn parse_bus_endpoints(address: &str) -> Result<Vec<BusEndpoint>, DbusError> {
    let mut out = Vec::new();
    for part in address.split(';') {
        let Some(rest) = part.trim().strip_prefix("unix:") else {
            continue;
        };
        for kv in rest.split(',') {
            if let Some(raw) = kv.strip_prefix("path=") {
                let decoded = decode_dbus_escaped(raw)?;
                if !decoded.is_empty() {
                    out.push(BusEndpoint::Path(PathBuf::from(OsStr::from_bytes(&decoded))));
                }
            } else if let Some(raw) = kv.strip_prefix("abstract=") {
                let decoded = decode_dbus_escaped(raw)?;
                if !decoded.is_empty() {
                    out.push(BusEndpoint::Abstract(decoded));
                }
            } else if kv == "runtime=yes"
                && let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty())
            {
                out.push(BusEndpoint::Path(PathBuf::from(dir).join("bus")));
            }
        }
    }
    if out.is_empty() {
        return Err(proto("unsupported or empty D-Bus address"));
    }
    Ok(out)
}

fn decode_dbus_escaped(s: &str) -> Result<Vec<u8>, DbusError> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(proto("malformed percent escape in D-Bus address"));
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).map_err(|_| proto("invalid D-Bus escape"))?;
            let val = u8::from_str_radix(hex, 16).map_err(|_| proto("invalid hex in D-Bus address"))?;
            out.push(val);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Ok(out)
}

fn connect_endpoint(ep: &BusEndpoint) -> io::Result<UnixStream> {
    match ep {
        BusEndpoint::Path(p) => UnixStream::connect(p),
        BusEndpoint::Abstract(name) => {
            let addr = SocketAddr::from_abstract_name(name)?;
            UnixStream::connect_addr(&addr)
        }
    }
}

fn connect_session_stream() -> Result<UnixStream, DbusError> {
    if let Ok(addr) = std::env::var("DBUS_SESSION_BUS_ADDRESS")
        && !addr.trim().is_empty()
    {
        return connect_address_stream(&addr);
    }
    if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        let p = Path::new(&runtime).join("bus");
        return Ok(UnixStream::connect(p)?);
    }
    Err(proto("DBUS_SESSION_BUS_ADDRESS is not set"))
}

fn connect_address_stream(addr: &str) -> Result<UnixStream, DbusError> {
    let endpoints = parse_bus_endpoints(addr)?;
    let mut last = io::Error::new(io::ErrorKind::NotFound, "no D-Bus socket found");
    for ep in &endpoints {
        match connect_endpoint(ep) {
            Ok(s) => return Ok(s),
            Err(e) => last = e,
        }
    }
    Err(DbusError::Io(last))
}

/// A live D-Bus 1.0 connection.
pub struct Connection {
    stream: BufReader<UnixStream>,
    next_serial: u32,
    queued_signals: VecDeque<Message>,
}

impl Connection {
    /// Connects to the user's session bus (`$DBUS_SESSION_BUS_ADDRESS`, else `$XDG_RUNTIME_DIR/bus`).
    pub fn connect_session() -> Result<Self, DbusError> {
        let stream = connect_session_stream()?;
        Self::from_stream(stream)
    }

    /// Connects to a specific D-Bus address string (e.g. a private test `dbus-daemon`).
    pub fn connect_address(addr: &str) -> Result<Self, DbusError> {
        let stream = connect_address_stream(addr)?;
        Self::from_stream(stream)
    }

    fn from_stream(stream: UnixStream) -> Result<Self, DbusError> {
        stream.set_read_timeout(Some(IO_TIMEOUT))?;
        stream.set_write_timeout(Some(IO_TIMEOUT))?;
        let mut conn = Self {
            stream: BufReader::new(stream),
            next_serial: 1,
            queued_signals: VecDeque::new(),
        };
        conn.auth_external()?;
        let _ = conn.call(DBUS_DEST, DBUS_PATH, DBUS_IFACE, "Hello", &[])?;
        Ok(conn)
    }

    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.stream.get_ref().set_read_timeout(timeout)
    }

    fn next_serial(&mut self) -> u32 {
        let s = self.next_serial;
        self.next_serial = self.next_serial.checked_add(1).unwrap_or(1);
        s
    }

    fn auth_external(&mut self) -> Result<(), DbusError> {
        // SAFETY: `geteuid` has no preconditions or failure modes.
        let uid = unsafe { libc::geteuid() };
        let uid_hex: String = uid.to_string().bytes().map(|b| format!("{b:02x}")).collect();
        {
            let w = self.stream.get_mut();
            w.write_all(b"\0")?;
            w.write_all(format!("AUTH EXTERNAL {uid_hex}\r\n").as_bytes())?;
            w.flush()?;
        }
        let mut line = String::new();
        let n = self.stream.by_ref().take(4096).read_line(&mut line)?;
        if n == 0 || !line.starts_with("OK ") {
            return Err(proto(format!("D-Bus EXTERNAL auth failed: {}", line.trim())));
        }
        let w = self.stream.get_mut();
        w.write_all(b"BEGIN\r\n")?;
        w.flush()?;
        Ok(())
    }

    /// Invokes a D-Bus method and returns its decoded reply arguments.
    pub fn call(
        &mut self,
        dest: &str,
        path: &str,
        iface: &str,
        member: &str,
        args: &[DbusVal],
    ) -> Result<Vec<DbusVal>, DbusError> {
        let serial = self.next_serial();
        let msg = encode_method_call(serial, dest, path, iface, member, args);
        {
            let w = self.stream.get_mut();
            w.write_all(&msg)?;
            w.flush()?;
        }
        loop {
            let reply = self.read_message()?;
            if reply.msg_type == MSG_SIGNAL {
                self.queued_signals.push_back(reply);
                continue;
            }
            if reply.reply_serial != Some(serial) {
                continue;
            }
            match reply.msg_type {
                MSG_METHOD_RETURN => return Ok(reply.args),
                MSG_ERROR => {
                    let message = reply.args.first().and_then(DbusVal::as_str).unwrap_or("").to_string();
                    return Err(DbusError::Remote {
                        name: reply
                            .error_name
                            .unwrap_or_else(|| "org.freedesktop.DBus.Error.Failed".into()),
                        message,
                    });
                }
                _ => continue,
            }
        }
    }

    /// Registers a signal match rule on the bus daemon.
    pub fn add_match(&mut self, rule: &str) -> Result<(), DbusError> {
        self.call(
            DBUS_DEST,
            DBUS_PATH,
            DBUS_IFACE,
            "AddMatch",
            &[DbusVal::Str(rule.to_string())],
        )?;
        Ok(())
    }

    /// Requests ownership of a well-known bus name (used by local service/test servers).
    pub fn request_name(&mut self, name: &str, flags: u32) -> Result<u32, DbusError> {
        let reply = self.call(
            DBUS_DEST,
            DBUS_PATH,
            DBUS_IFACE,
            "RequestName",
            &[DbusVal::Str(name.to_string()), DbusVal::U32(flags)],
        )?;
        reply
            .first()
            .and_then(DbusVal::as_u32)
            .ok_or_else(|| proto("RequestName returned no status"))
    }

    /// Waits for a specific signal (checking signals already buffered during prior calls first).
    pub fn wait_signal(&mut self, path: &str, interface: &str, member: &str) -> Result<Vec<DbusVal>, DbusError> {
        if let Some(pos) = self.queued_signals.iter().position(|m| {
            m.path.as_deref() == Some(path)
                && m.interface.as_deref() == Some(interface)
                && m.member.as_deref() == Some(member)
        }) {
            return Ok(self.queued_signals.remove(pos).unwrap().args);
        }
        // Interactive prompts (e.g. keyring unlock) may wait for user input; suspend short IO timeout while waiting.
        let _ = self.set_read_timeout(None);
        let result = loop {
            match self.read_message() {
                Ok(msg)
                    if msg.msg_type == MSG_SIGNAL
                        && msg.path.as_deref() == Some(path)
                        && msg.interface.as_deref() == Some(interface)
                        && msg.member.as_deref() == Some(member) =>
                {
                    break Ok(msg.args);
                }
                Ok(_) => continue,
                Err(e) => break Err(e),
            }
        };
        let _ = self.set_read_timeout(Some(IO_TIMEOUT));
        result
    }

    /// Reads and decodes the next message from the bus.
    pub fn read_message(&mut self) -> Result<Message, DbusError> {
        read_message(&mut self.stream)
    }

    /// Sends a `METHOD_RETURN` reply (used by local service/test servers).
    pub fn send_return(
        &mut self,
        reply_serial: u32,
        destination: Option<&str>,
        args: &[DbusVal],
    ) -> Result<(), DbusError> {
        let serial = self.next_serial();
        let msg = encode_method_return(serial, reply_serial, destination, args);
        let w = self.stream.get_mut();
        w.write_all(&msg)?;
        w.flush()?;
        Ok(())
    }

    /// Sends an `ERROR` reply (used by local service/test servers).
    pub fn send_error(
        &mut self,
        reply_serial: u32,
        destination: Option<&str>,
        error_name: &str,
        message: &str,
    ) -> Result<(), DbusError> {
        let serial = self.next_serial();
        let msg = encode_error(serial, reply_serial, destination, error_name, message);
        let w = self.stream.get_mut();
        w.write_all(&msg)?;
        w.flush()?;
        Ok(())
    }

    /// Broadcasts a `SIGNAL` message (used by local service/test servers).
    pub fn send_signal(
        &mut self,
        path: &str,
        interface: &str,
        member: &str,
        args: &[DbusVal],
    ) -> Result<(), DbusError> {
        let serial = self.next_serial();
        let msg = encode_signal(serial, path, interface, member, args);
        let w = self.stream.get_mut();
        w.write_all(&msg)?;
        w.flush()?;
        Ok(())
    }
}

// ---------- Wire encoding ----------

fn align_up(pos: usize, align: usize) -> usize {
    if align <= 1 {
        pos
    } else {
        (pos + align - 1) & !(align - 1)
    }
}

fn pad_to(buf: &mut Vec<u8>, align: usize) {
    let target = align_up(buf.len(), align);
    buf.resize(target, 0);
}

fn type_alignment(sig: &[u8]) -> usize {
    match sig.first().copied() {
        Some(b'y' | b'g' | b'v') => 1,
        Some(b'n' | b'q') => 2,
        Some(b'b' | b'i' | b'u' | b'h' | b's' | b'o' | b'a') => 4,
        Some(b'x' | b't' | b'd' | b'(' | b'{') => 8,
        _ => 1,
    }
}

fn write_dbus_str(buf: &mut Vec<u8>, s: &str) {
    pad_to(buf, 4);
    buf.extend_from_slice(&(u32::try_from(s.len()).expect("str len")).to_le_bytes());
    buf.extend_from_slice(s.as_bytes());
    buf.push(0);
}

fn write_dbus_sig(buf: &mut Vec<u8>, s: &str) {
    buf.push(u8::try_from(s.len()).expect("sig len"));
    buf.extend_from_slice(s.as_bytes());
    buf.push(0);
}

fn write_value(buf: &mut Vec<u8>, val: &DbusVal) {
    match val {
        DbusVal::Byte(v) => buf.push(*v),
        DbusVal::Bool(v) => {
            pad_to(buf, 4);
            buf.extend_from_slice(&u32::from(*v).to_le_bytes());
        }
        DbusVal::I16(v) => {
            pad_to(buf, 2);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        DbusVal::U16(v) => {
            pad_to(buf, 2);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        DbusVal::I32(v) => {
            pad_to(buf, 4);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        DbusVal::U32(v) => {
            pad_to(buf, 4);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        DbusVal::I64(v) => {
            pad_to(buf, 8);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        DbusVal::U64(v) => {
            pad_to(buf, 8);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        DbusVal::F64(v) => {
            pad_to(buf, 8);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        DbusVal::Str(s) | DbusVal::ObjectPath(s) => write_dbus_str(buf, s),
        DbusVal::Signature(s) => write_dbus_sig(buf, s),
        DbusVal::Bytes(b) => {
            pad_to(buf, 4);
            buf.extend_from_slice(&(u32::try_from(b.len()).expect("bytes len")).to_le_bytes());
            buf.extend_from_slice(b);
        }
        DbusVal::Array { elem_sig, items } => {
            pad_to(buf, 4);
            let len_pos = buf.len();
            buf.extend_from_slice(&0u32.to_le_bytes());
            pad_to(buf, type_alignment(elem_sig.as_bytes()));
            let start = buf.len();
            for item in items {
                write_value(buf, item);
            }
            let byte_len = u32::try_from(buf.len() - start).expect("array len");
            buf[len_pos..len_pos + 4].copy_from_slice(&byte_len.to_le_bytes());
        }
        DbusVal::Dict { entries, .. } => {
            pad_to(buf, 4);
            let len_pos = buf.len();
            buf.extend_from_slice(&0u32.to_le_bytes());
            // D-Bus spec: dict-entry elements are always 8-byte aligned even when the array is empty.
            pad_to(buf, 8);
            let start = buf.len();
            for (k, v) in entries {
                pad_to(buf, 8);
                write_value(buf, k);
                write_value(buf, v);
            }
            let byte_len = u32::try_from(buf.len() - start).expect("dict len");
            buf[len_pos..len_pos + 4].copy_from_slice(&byte_len.to_le_bytes());
        }
        DbusVal::Struct(fields) => {
            pad_to(buf, 8);
            for f in fields {
                write_value(buf, f);
            }
        }
        DbusVal::Variant(inner) => {
            write_dbus_sig(buf, &inner.signature());
            write_value(buf, inner);
        }
    }
}

fn encode_body(args: &[DbusVal]) -> (String, Vec<u8>) {
    let mut sig = String::new();
    let mut body = Vec::new();
    for arg in args {
        sig.push_str(&arg.signature());
        write_value(&mut body, arg);
    }
    (sig, body)
}

fn write_header_field_str(fields: &mut Vec<u8>, code: u8, sig: &str, value: &str) {
    pad_to(fields, 8);
    fields.push(code);
    write_dbus_sig(fields, sig);
    if sig == "g" {
        write_dbus_sig(fields, value);
    } else {
        write_dbus_str(fields, value);
    }
}

fn write_header_field_u32(fields: &mut Vec<u8>, code: u8, value: u32) {
    pad_to(fields, 8);
    fields.push(code);
    write_dbus_sig(fields, "u");
    pad_to(fields, 4);
    fields.extend_from_slice(&value.to_le_bytes());
}

fn assemble_message(msg_type: u8, serial: u32, fields: &[u8], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + align_up(fields.len(), 8) + body.len());
    out.push(b'l');
    out.push(msg_type);
    out.push(0);
    out.push(1);
    out.extend_from_slice(&(u32::try_from(body.len()).expect("body len")).to_le_bytes());
    out.extend_from_slice(&serial.to_le_bytes());
    out.extend_from_slice(&(u32::try_from(fields.len()).expect("fields len")).to_le_bytes());
    out.extend_from_slice(fields);
    pad_to(&mut out, 8);
    out.extend_from_slice(body);
    out
}

fn encode_method_call(serial: u32, dest: &str, path: &str, iface: &str, member: &str, args: &[DbusVal]) -> Vec<u8> {
    let (body_sig, body) = encode_body(args);
    let mut fields = Vec::with_capacity(128);
    write_header_field_str(&mut fields, HDR_PATH, "o", path);
    write_header_field_str(&mut fields, HDR_INTERFACE, "s", iface);
    write_header_field_str(&mut fields, HDR_MEMBER, "s", member);
    write_header_field_str(&mut fields, HDR_DESTINATION, "s", dest);
    if !body_sig.is_empty() {
        write_header_field_str(&mut fields, HDR_SIGNATURE, "g", &body_sig);
    }
    assemble_message(MSG_METHOD_CALL, serial, &fields, &body)
}

fn encode_method_return(serial: u32, reply_serial: u32, destination: Option<&str>, args: &[DbusVal]) -> Vec<u8> {
    let (body_sig, body) = encode_body(args);
    let mut fields = Vec::with_capacity(64);
    write_header_field_u32(&mut fields, HDR_REPLY_SERIAL, reply_serial);
    if let Some(dest) = destination {
        write_header_field_str(&mut fields, HDR_DESTINATION, "s", dest);
    }
    if !body_sig.is_empty() {
        write_header_field_str(&mut fields, HDR_SIGNATURE, "g", &body_sig);
    }
    assemble_message(MSG_METHOD_RETURN, serial, &fields, &body)
}

fn encode_error(serial: u32, reply_serial: u32, destination: Option<&str>, error_name: &str, message: &str) -> Vec<u8> {
    let args = if message.is_empty() {
        Vec::new()
    } else {
        vec![DbusVal::Str(message.to_string())]
    };
    let (body_sig, body) = encode_body(&args);
    let mut fields = Vec::with_capacity(96);
    write_header_field_str(&mut fields, HDR_ERROR_NAME, "s", error_name);
    write_header_field_u32(&mut fields, HDR_REPLY_SERIAL, reply_serial);
    if let Some(dest) = destination {
        write_header_field_str(&mut fields, HDR_DESTINATION, "s", dest);
    }
    if !body_sig.is_empty() {
        write_header_field_str(&mut fields, HDR_SIGNATURE, "g", &body_sig);
    }
    assemble_message(MSG_ERROR, serial, &fields, &body)
}

fn encode_signal(serial: u32, path: &str, interface: &str, member: &str, args: &[DbusVal]) -> Vec<u8> {
    let (body_sig, body) = encode_body(args);
    let mut fields = Vec::with_capacity(128);
    write_header_field_str(&mut fields, HDR_PATH, "o", path);
    write_header_field_str(&mut fields, HDR_INTERFACE, "s", interface);
    write_header_field_str(&mut fields, HDR_MEMBER, "s", member);
    if !body_sig.is_empty() {
        write_header_field_str(&mut fields, HDR_SIGNATURE, "g", &body_sig);
    }
    assemble_message(MSG_SIGNAL, serial, &fields, &body)
}

// ---------- Wire decoding ----------

fn read_u32_raw(bytes: &[u8], le: bool) -> u32 {
    let arr: [u8; 4] = bytes.try_into().expect("4 bytes");
    if le {
        u32::from_le_bytes(arr)
    } else {
        u32::from_be_bytes(arr)
    }
}

fn read_message(r: &mut impl Read) -> Result<Message, DbusError> {
    let mut fixed = [0u8; 16];
    r.read_exact(&mut fixed)?;
    let le = match fixed[0] {
        b'l' => true,
        b'B' => false,
        other => return Err(proto(format!("invalid D-Bus endian byte {other}"))),
    };
    let msg_type = fixed[1];
    if fixed[3] != 1 {
        return Err(proto(format!("unsupported D-Bus protocol version {}", fixed[3])));
    }
    let body_len = usize::try_from(read_u32_raw(&fixed[4..8], le)).map_err(|_| proto("body length overflow"))?;
    let serial = read_u32_raw(&fixed[8..12], le);
    let fields_len = usize::try_from(read_u32_raw(&fixed[12..16], le)).map_err(|_| proto("fields length overflow"))?;
    if fields_len > MAX_HEADER_FIELDS || body_len > MAX_BODY_LEN {
        return Err(proto("D-Bus message exceeds size limit"));
    }
    let padded_fields = align_up(fields_len, 8);
    let mut fields_buf = vec![0u8; padded_fields];
    r.read_exact(&mut fields_buf)?;
    let mut body = vec![0u8; body_len];
    r.read_exact(&mut body)?;

    let mut reply_serial = None;
    let mut path = None;
    let mut interface = None;
    let mut member = None;
    let mut sender = None;
    let mut error_name = None;
    let mut signature = String::new();

    let mut hdr = DbusReader::new(&fields_buf[..fields_len], le);
    while hdr.pos < hdr.data.len() {
        hdr.align(8)?;
        let code = hdr.read_u8()?;
        let val = hdr.read_variant(0)?;
        match code {
            HDR_PATH => path = val.as_str().map(str::to_string),
            HDR_INTERFACE => interface = val.as_str().map(str::to_string),
            HDR_MEMBER => member = val.as_str().map(str::to_string),
            HDR_ERROR_NAME => error_name = val.as_str().map(str::to_string),
            HDR_REPLY_SERIAL => reply_serial = val.as_u32(),
            HDR_SENDER => sender = val.as_str().map(str::to_string),
            HDR_SIGNATURE => {
                if let Some(s) = val.as_str() {
                    signature = s.to_string();
                }
            }
            _ => {}
        }
    }

    let args = decode_body(&body, le, &signature)?;
    Ok(Message {
        msg_type,
        serial,
        reply_serial,
        path,
        interface,
        member,
        sender,
        error_name,
        signature,
        args,
    })
}

fn decode_body(body: &[u8], le: bool, sig: &str) -> Result<Vec<DbusVal>, DbusError> {
    let mut reader = DbusReader::new(body, le);
    let mut rem = sig.as_bytes();
    let mut out = Vec::new();
    while !rem.is_empty() {
        let (one, rest) = split_single_type(rem, 0)?;
        out.push(reader.read_value(one, 0)?);
        rem = rest;
    }
    Ok(out)
}

struct DbusReader<'a> {
    data: &'a [u8],
    pos: usize,
    le: bool,
}

impl<'a> DbusReader<'a> {
    fn new(data: &'a [u8], le: bool) -> Self {
        Self { data, pos: 0, le }
    }

    fn align(&mut self, n: usize) -> Result<(), DbusError> {
        let next = align_up(self.pos, n);
        if next > self.data.len() {
            return Err(proto("unexpected EOF aligning D-Bus stream"));
        }
        self.pos = next;
        Ok(())
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], DbusError> {
        let end = self.pos.checked_add(n).ok_or_else(|| proto("D-Bus offset overflow"))?;
        if end > self.data.len() {
            return Err(proto("unexpected EOF reading D-Bus stream"));
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, DbusError> {
        Ok(self.take(1)?[0])
    }

    fn read_u16(&mut self) -> Result<u16, DbusError> {
        self.align(2)?;
        let b: [u8; 2] = self.take(2)?.try_into().expect("2 bytes");
        Ok(if self.le {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    }

    fn read_i16(&mut self) -> Result<i16, DbusError> {
        self.align(2)?;
        let b: [u8; 2] = self.take(2)?.try_into().expect("2 bytes");
        Ok(if self.le {
            i16::from_le_bytes(b)
        } else {
            i16::from_be_bytes(b)
        })
    }

    fn read_u32(&mut self) -> Result<u32, DbusError> {
        self.align(4)?;
        Ok(read_u32_raw(self.take(4)?, self.le))
    }

    fn read_i32(&mut self) -> Result<i32, DbusError> {
        self.align(4)?;
        let b: [u8; 4] = self.take(4)?.try_into().expect("4 bytes");
        Ok(if self.le {
            i32::from_le_bytes(b)
        } else {
            i32::from_be_bytes(b)
        })
    }

    fn read_u64(&mut self) -> Result<u64, DbusError> {
        self.align(8)?;
        let b: [u8; 8] = self.take(8)?.try_into().expect("8 bytes");
        Ok(if self.le {
            u64::from_le_bytes(b)
        } else {
            u64::from_be_bytes(b)
        })
    }

    fn read_i64(&mut self) -> Result<i64, DbusError> {
        self.align(8)?;
        let b: [u8; 8] = self.take(8)?.try_into().expect("8 bytes");
        Ok(if self.le {
            i64::from_le_bytes(b)
        } else {
            i64::from_be_bytes(b)
        })
    }

    fn read_f64(&mut self) -> Result<f64, DbusError> {
        self.align(8)?;
        let b: [u8; 8] = self.take(8)?.try_into().expect("8 bytes");
        Ok(if self.le {
            f64::from_le_bytes(b)
        } else {
            f64::from_be_bytes(b)
        })
    }

    fn read_string(&mut self) -> Result<String, DbusError> {
        let len = usize::try_from(self.read_u32()?).map_err(|_| proto("string length overflow"))?;
        let bytes = self.take(len)?;
        if self.read_u8()? != 0 {
            return Err(proto("missing NUL terminator in D-Bus string"));
        }
        std::str::from_utf8(bytes)
            .map(str::to_string)
            .map_err(|_| proto("invalid UTF-8 in D-Bus string"))
    }

    fn read_sig(&mut self) -> Result<String, DbusError> {
        let len = usize::from(self.read_u8()?);
        let bytes = self.take(len)?;
        if self.read_u8()? != 0 {
            return Err(proto("missing NUL terminator in D-Bus signature"));
        }
        std::str::from_utf8(bytes)
            .map(str::to_string)
            .map_err(|_| proto("invalid UTF-8 in D-Bus signature"))
    }

    fn read_variant(&mut self, depth: usize) -> Result<DbusVal, DbusError> {
        if depth > MAX_SIG_DEPTH {
            return Err(proto("D-Bus variant nesting too deep"));
        }
        let sig = self.read_sig()?;
        let (first, rest) = split_single_type(sig.as_bytes(), depth)?;
        if !rest.is_empty() {
            return Err(proto("D-Bus variant must contain a single complete type"));
        }
        let inner = self.read_value(first, depth + 1)?;
        Ok(DbusVal::Variant(Box::new(inner)))
    }

    fn read_value(&mut self, sig: &[u8], depth: usize) -> Result<DbusVal, DbusError> {
        if depth > MAX_SIG_DEPTH || sig.is_empty() {
            return Err(proto("invalid D-Bus type signature"));
        }
        match sig[0] {
            b'y' => Ok(DbusVal::Byte(self.read_u8()?)),
            b'b' => Ok(DbusVal::Bool(self.read_u32()? != 0)),
            b'n' => Ok(DbusVal::I16(self.read_i16()?)),
            b'q' => Ok(DbusVal::U16(self.read_u16()?)),
            b'i' => Ok(DbusVal::I32(self.read_i32()?)),
            b'u' | b'h' => Ok(DbusVal::U32(self.read_u32()?)),
            b'x' => Ok(DbusVal::I64(self.read_i64()?)),
            b't' => Ok(DbusVal::U64(self.read_u64()?)),
            b'd' => Ok(DbusVal::F64(self.read_f64()?)),
            b's' => Ok(DbusVal::Str(self.read_string()?)),
            b'o' => Ok(DbusVal::ObjectPath(self.read_string()?)),
            b'g' => Ok(DbusVal::Signature(self.read_sig()?)),
            b'v' => self.read_variant(depth + 1),
            b'a' => {
                let elem_sig = &sig[1..];
                if elem_sig.is_empty() {
                    return Err(proto("empty D-Bus array element type"));
                }
                let byte_len = usize::try_from(self.read_u32()?).map_err(|_| proto("array length overflow"))?;
                self.align(type_alignment(elem_sig))?;
                let end = self
                    .pos
                    .checked_add(byte_len)
                    .ok_or_else(|| proto("D-Bus array overflow"))?;
                if end > self.data.len() {
                    return Err(proto("D-Bus array exceeds message bounds"));
                }
                if elem_sig == b"y" {
                    return Ok(DbusVal::Bytes(self.take(byte_len)?.to_vec()));
                }
                if elem_sig[0] == b'{' {
                    let inner = &elem_sig[1..elem_sig.len() - 1];
                    let (key_sig, val_sig) = split_single_type(inner, depth + 1)?;
                    let mut entries = Vec::new();
                    while self.pos < end {
                        self.align(8)?;
                        let k = self.read_value(key_sig, depth + 1)?;
                        let v = self.read_value(val_sig, depth + 1)?;
                        entries.push((k, v));
                    }
                    if self.pos != end {
                        return Err(proto("D-Bus dict entry overran array bounds"));
                    }
                    return Ok(DbusVal::Dict {
                        key_sig: std::str::from_utf8(key_sig).unwrap_or("").to_string(),
                        val_sig: std::str::from_utf8(val_sig).unwrap_or("").to_string(),
                        entries,
                    });
                }
                let mut items = Vec::new();
                while self.pos < end {
                    items.push(self.read_value(elem_sig, depth + 1)?);
                }
                if self.pos != end {
                    return Err(proto("D-Bus array element overran array bounds"));
                }
                Ok(DbusVal::Array {
                    elem_sig: std::str::from_utf8(elem_sig).unwrap_or("").to_string(),
                    items,
                })
            }
            b'(' => {
                self.align(8)?;
                let mut rem = &sig[1..sig.len() - 1];
                let mut fields = Vec::new();
                while !rem.is_empty() {
                    let (field_sig, rest) = split_single_type(rem, depth + 1)?;
                    fields.push(self.read_value(field_sig, depth + 1)?);
                    rem = rest;
                }
                Ok(DbusVal::Struct(fields))
            }
            other => Err(proto(format!("unsupported D-Bus type byte {other}"))),
        }
    }
}

fn split_single_type(sig: &[u8], depth: usize) -> Result<(&[u8], &[u8]), DbusError> {
    if depth > MAX_SIG_DEPTH || sig.is_empty() {
        return Err(proto("invalid D-Bus signature"));
    }
    match sig[0] {
        b'y' | b'b' | b'n' | b'q' | b'i' | b'u' | b'x' | b't' | b'd' | b's' | b'o' | b'g' | b'v' | b'h' => {
            Ok((&sig[..1], &sig[1..]))
        }
        b'a' => {
            let (elem, rest) = split_single_type(&sig[1..], depth + 1)?;
            Ok((&sig[..1 + elem.len()], rest))
        }
        b'(' | b'{' => {
            let close = if sig[0] == b'(' { b')' } else { b'}' };
            let mut rem = &sig[1..];
            let mut consumed = 1usize;
            while !rem.is_empty() && rem[0] != close {
                let (part, next) = split_single_type(rem, depth + 1)?;
                consumed += part.len();
                rem = next;
            }
            if rem.first().copied() != Some(close) {
                return Err(proto("unterminated D-Bus container signature"));
            }
            consumed += 1;
            Ok((&sig[..consumed], &sig[consumed..]))
        }
        other => Err(proto(format!("unknown D-Bus signature byte {other}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_secret_service_payloads_including_empty_dicts_and_structs() {
        // CreateItem: a{sv}(oayays)b
        let attrs = DbusVal::Dict {
            key_sig: "s".into(),
            val_sig: "s".into(),
            entries: vec![
                (DbusVal::Str("application".into()), DbusVal::Str("cloudmail".into())),
                (DbusVal::Str("secret".into()), DbusVal::Str("api_token".into())),
            ],
        };
        let props = DbusVal::Dict {
            key_sig: "s".into(),
            val_sig: "v".into(),
            entries: vec![
                (
                    DbusVal::Str("org.freedesktop.Secret.Item.Label".into()),
                    DbusVal::variant(DbusVal::Str("Cloudmail API token".into())),
                ),
                (
                    DbusVal::Str("org.freedesktop.Secret.Item.Attributes".into()),
                    DbusVal::variant(attrs),
                ),
            ],
        };
        let secret = DbusVal::Struct(vec![
            DbusVal::ObjectPath("/org/freedesktop/secrets/session/s1".into()),
            DbusVal::Bytes(vec![]),
            DbusVal::Bytes(b"dG9rZW4=".to_vec()),
            DbusVal::Str("text/plain".into()),
        ]);
        let args = vec![props, secret, DbusVal::Bool(true)];
        let raw = encode_method_call(
            7,
            "org.freedesktop.secrets",
            "/org/freedesktop/secrets/collection/login",
            "org.freedesktop.Secret.Collection",
            "CreateItem",
            &args,
        );
        let mut cursor = io::Cursor::new(raw);
        let decoded = read_message(&mut cursor).unwrap();
        assert_eq!(decoded.msg_type, MSG_METHOD_CALL);
        assert_eq!(decoded.serial, 7);
        assert_eq!(decoded.signature, "a{sv}(oayays)b");
        assert_eq!(decoded.args, args);

        // Empty dict followed by string tests 8-byte alignment after empty dict length.
        let empty_dict = DbusVal::Dict {
            key_sig: "s".into(),
            val_sig: "v".into(),
            entries: vec![],
        };
        let args2 = vec![empty_dict, DbusVal::Str("default".into())];
        let raw2 = encode_method_call(
            8,
            "org.freedesktop.secrets",
            "/org/freedesktop/secrets",
            "org.freedesktop.Secret.Service",
            "CreateCollection",
            &args2,
        );
        let decoded2 = read_message(&mut io::Cursor::new(raw2)).unwrap();
        assert_eq!(decoded2.signature, "a{sv}s");
        assert_eq!(decoded2.args, args2);
    }

    #[test]
    fn round_trips_signals_returns_and_errors() {
        let sig_raw = encode_signal(
            3,
            "/org/freedesktop/secrets/prompt/p1",
            "org.freedesktop.Secret.Prompt",
            "Completed",
            &[
                DbusVal::Bool(false),
                DbusVal::variant(DbusVal::ObjectPath(
                    "/org/freedesktop/secrets/collection/login/i1".into(),
                )),
            ],
        );
        let sig = read_message(&mut io::Cursor::new(sig_raw)).unwrap();
        assert_eq!(sig.msg_type, MSG_SIGNAL);
        assert_eq!(sig.member.as_deref(), Some("Completed"));
        assert_eq!(sig.args[0].as_bool(), Some(false));
        assert_eq!(
            sig.args[1].as_str(),
            Some("/org/freedesktop/secrets/collection/login/i1")
        );

        let err_raw = encode_error(4, 2, Some(":1.5"), "org.freedesktop.DBus.Error.NotSupported", "dh-ietf");
        let err = read_message(&mut io::Cursor::new(err_raw)).unwrap();
        assert_eq!(err.msg_type, MSG_ERROR);
        assert_eq!(err.reply_serial, Some(2));
        assert_eq!(
            err.error_name.as_deref(),
            Some("org.freedesktop.DBus.Error.NotSupported")
        );
        assert_eq!(err.args[0].as_str(), Some("dh-ietf"));
    }

    #[test]
    fn parses_session_bus_addresses() {
        let eps = parse_bus_endpoints("unix:path=/tmp/dbus%20test,guid=abc;unix:abstract=/tmp/abs").unwrap();
        assert_eq!(eps.len(), 2);
        match &eps[0] {
            BusEndpoint::Path(p) => assert_eq!(p, Path::new("/tmp/dbus test")),
            _ => panic!("expected path endpoint"),
        }
        match &eps[1] {
            BusEndpoint::Abstract(b) => assert_eq!(b, b"/tmp/abs"),
            _ => panic!("expected abstract endpoint"),
        }
        assert!(parse_bus_endpoints("tcp:host=127.0.0.1,port=1234").is_err());
    }
}
