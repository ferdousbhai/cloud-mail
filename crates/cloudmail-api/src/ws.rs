//! Self-contained RFC 6455 WebSocket client (and minimal server framing for tests) over
//! `http::Connection` (plain TCP or `libcurl` TLS).

use std::fmt::{self, Write as _};
use std::io::{self, BufReader, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use crate::http::{self, Connection};

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_ERROR_BODY: u64 = 64 * 1024;

const OP_CONT: u8 = 0x0;
const OP_TEXT: u8 = 0x1;
const OP_BINARY: u8 = 0x2;
const OP_CLOSE: u8 = 0x8;
const OP_PING: u8 = 0x9;
const OP_PONG: u8 = 0xA;

#[derive(Debug)]
pub enum WsError {
    Config(String),
    Http { status: u16, body: Vec<u8> },
    Protocol(String),
    Io(io::Error),
}

impl fmt::Display for WsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(s) | Self::Protocol(s) => f.write_str(s),
            Self::Http { status, .. } => write!(f, "HTTP {status}"),
            Self::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for WsError {}

impl From<io::Error> for WsError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close(Option<(u16, String)>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Client,
    Server,
}

/// Computes RFC 6455 `Sec-WebSocket-Accept` for a given `Sec-WebSocket-Key`.
pub fn derive_accept_key(key: &str) -> String {
    let mut input = Vec::with_capacity(key.len() + WS_GUID.len());
    input.extend_from_slice(key.as_bytes());
    input.extend_from_slice(WS_GUID.as_bytes());
    crate::base64::encode(&crate::hash::sha1(&input))
}

fn fill_random(buf: &mut [u8]) -> io::Result<()> {
    let mut filled = 0;
    while filled < buf.len() {
        // SAFETY: `buf[filled..]` is valid writable memory.
        let n = unsafe { libc::getrandom(buf[filled..].as_mut_ptr().cast(), buf.len() - filled, 0) };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        filled += n as usize;
    }
    Ok(())
}

/// An active RFC 6455 WebSocket stream.
pub struct WebSocket<S: Read + Write> {
    reader: BufReader<S>,
    role: Role,
    close_sent: bool,
}

impl WebSocket<TcpStream> {
    /// Wraps an already-upgraded server-side `TcpStream` (used by local test servers).
    pub fn from_server_stream(stream: TcpStream) -> Self {
        Self {
            reader: BufReader::new(stream),
            role: Role::Server,
            close_sent: false,
        }
    }
}

impl WebSocket<Connection> {
    pub(crate) fn get_ref(&self) -> &Connection {
        self.reader.get_ref()
    }
}

/// Opens a client WebSocket connection to `url` (`http://`, `https://`, `ws://`, or `wss://`).
pub(crate) fn connect(
    url: &str,
    headers: &[(&str, &str)],
    timeout: Duration,
) -> Result<WebSocket<Connection>, WsError> {
    let parsed = http::parse_url(url).map_err(WsError::Config)?;
    http::validate_outgoing("GET", &parsed.target, &parsed.host_header, headers)
        .map_err(|e| WsError::Config(e.to_string()))?;

    let mut conn = Connection::connect(&parsed.host, parsed.port, parsed.tls, Some(timeout))?;
    let mut key_bytes = [0u8; 16];
    fill_random(&mut key_bytes)?;
    let key = crate::base64::encode(&key_bytes);
    let expected_accept = derive_accept_key(&key);

    let mut req = format!(
        "GET {} HTTP/1.1\r\n\
         Host: {}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: {key}\r\n\
         Sec-WebSocket-Version: 13\r\n",
        parsed.target, parsed.host_header
    );
    for (name, value) in headers {
        let _ = write!(req, "{name}: {value}\r\n");
    }
    req.push_str("\r\n");
    conn.write_all(req.as_bytes())?;
    conn.flush()?;

    let mut reader = BufReader::new(conn);
    let raw_head = http::read_head(&mut reader)?;
    let (status, resp_headers) = http::parse_response_head(&raw_head)?;
    if status != 101 {
        let (body, _) = http::read_body_bounded(&mut reader, "GET", status, &resp_headers, MAX_ERROR_BODY)
            .unwrap_or_else(|_| (Vec::new(), false));
        return Err(WsError::Http { status, body });
    }
    let upgrade_ok = http::header_value(&resp_headers, "upgrade")
        .is_some_and(|v| v.split(',').any(|p| p.trim().eq_ignore_ascii_case("websocket")));
    let conn_ok = http::header_value(&resp_headers, "connection")
        .is_some_and(|v| v.split(',').any(|p| p.trim().eq_ignore_ascii_case("upgrade")));
    let accept_ok = http::header_value(&resp_headers, "sec-websocket-accept") == Some(expected_accept.as_str());
    if !upgrade_ok || !conn_ok || !accept_ok {
        return Err(WsError::Protocol("invalid WebSocket upgrade response".into()));
    }

    Ok(WebSocket {
        reader,
        role: Role::Client,
        close_sent: false,
    })
}

impl<S: Read + Write> WebSocket<S> {
    pub fn send_text(&mut self, text: &str) -> Result<(), WsError> {
        self.write_frame(OP_TEXT, text.as_bytes())
    }

    pub fn send_binary(&mut self, data: &[u8]) -> Result<(), WsError> {
        self.write_frame(OP_BINARY, data)
    }

    pub fn send_ping(&mut self, data: &[u8]) -> Result<(), WsError> {
        if data.len() > 125 {
            return Err(WsError::Protocol("ping payload exceeds 125 bytes".into()));
        }
        self.write_frame(OP_PING, data)
    }

    pub fn send_pong(&mut self, data: &[u8]) -> Result<(), WsError> {
        if data.len() > 125 {
            return Err(WsError::Protocol("pong payload exceeds 125 bytes".into()));
        }
        self.write_frame(OP_PONG, data)
    }

    pub fn close(&mut self, code: Option<u16>, reason: &str) -> Result<(), WsError> {
        if self.close_sent {
            return Ok(());
        }
        self.close_sent = true;
        let mut payload = Vec::new();
        if let Some(c) = code {
            payload.extend_from_slice(&c.to_be_bytes());
            let max_reason = 123.min(reason.len());
            let mut end = max_reason;
            while end > 0 && !reason.is_char_boundary(end) {
                end -= 1;
            }
            payload.extend_from_slice(&reason.as_bytes()[..end]);
        }
        self.write_frame(OP_CLOSE, &payload)
    }

    pub fn flush(&mut self) -> Result<(), WsError> {
        self.reader.get_mut().flush()?;
        Ok(())
    }

    /// Reads the next complete WebSocket message, handling fragmentation and replying to Pings.
    pub fn read(&mut self) -> Result<Message, WsError> {
        let mut frag_opcode: Option<u8> = None;
        let mut frag_buf: Vec<u8> = Vec::new();

        loop {
            let (fin, opcode, payload) = self.read_frame()?;
            match opcode {
                OP_PING => {
                    if !fin || payload.len() > 125 {
                        return Err(WsError::Protocol("invalid ping frame".into()));
                    }
                    self.write_frame(OP_PONG, &payload)?;
                    if frag_opcode.is_none() {
                        return Ok(Message::Ping(payload));
                    }
                }
                OP_PONG => {
                    if !fin || payload.len() > 125 {
                        return Err(WsError::Protocol("invalid pong frame".into()));
                    }
                    if frag_opcode.is_none() {
                        return Ok(Message::Pong(payload));
                    }
                }
                OP_CLOSE => {
                    if !fin || payload.len() > 125 || payload.len() == 1 {
                        return Err(WsError::Protocol("invalid close frame".into()));
                    }
                    let info = if payload.len() >= 2 {
                        let code = u16::from_be_bytes([payload[0], payload[1]]);
                        let reason = String::from_utf8(payload[2..].to_vec())
                            .map_err(|_| WsError::Protocol("close reason is not valid UTF-8".into()))?;
                        Some((code, reason))
                    } else {
                        None
                    };
                    if !self.close_sent {
                        let _ = self.close(info.as_ref().map(|(c, _)| *c), "");
                    }
                    return Ok(Message::Close(info));
                }
                OP_TEXT | OP_BINARY => {
                    if frag_opcode.is_some() {
                        return Err(WsError::Protocol("interleaved data frame during fragmentation".into()));
                    }
                    if fin {
                        return finish_data(opcode, payload);
                    }
                    frag_opcode = Some(opcode);
                    frag_buf = payload;
                }
                OP_CONT => {
                    let Some(op) = frag_opcode else {
                        return Err(WsError::Protocol("unexpected continuation frame".into()));
                    };
                    if frag_buf.len().saturating_add(payload.len()) > MAX_MESSAGE_BYTES {
                        return Err(WsError::Protocol("WebSocket message exceeds size limit".into()));
                    }
                    frag_buf.extend_from_slice(&payload);
                    if fin {
                        return finish_data(op, frag_buf);
                    }
                }
                _ => return Err(WsError::Protocol(format!("unsupported WebSocket opcode {opcode:#x}"))),
            }
        }
    }

    fn read_frame(&mut self) -> Result<(bool, u8, Vec<u8>), WsError> {
        // Read the first header byte alone so a clean idle timeout leaves the stream aligned on a frame boundary.
        let mut b0 = [0u8; 1];
        loop {
            match self.reader.read(&mut b0) {
                Ok(0) => {
                    return Err(WsError::Io(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "WebSocket connection closed",
                    )));
                }
                Ok(_) => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(WsError::Io(e)),
            }
        }
        let mut b1 = [0u8; 1];
        self.reader.read_exact(&mut b1)?;

        let fin = (b0[0] & 0x80) != 0;
        let rsv = b0[0] & 0x70;
        if rsv != 0 {
            return Err(WsError::Protocol("non-zero WebSocket RSV bits".into()));
        }
        let opcode = b0[0] & 0x0f;
        let masked = (b1[0] & 0x80) != 0;
        match self.role {
            Role::Client if masked => {
                return Err(WsError::Protocol("server sent a masked WebSocket frame".into()));
            }
            Role::Server if !masked => {
                return Err(WsError::Protocol("client sent an unmasked WebSocket frame".into()));
            }
            _ => {}
        }

        let len_code = b1[0] & 0x7f;
        let payload_len: usize = match len_code {
            0..=125 => usize::from(len_code),
            126 => {
                let mut ext = [0u8; 2];
                self.reader.read_exact(&mut ext)?;
                usize::from(u16::from_be_bytes(ext))
            }
            127 => {
                let mut ext = [0u8; 8];
                self.reader.read_exact(&mut ext)?;
                let len = u64::from_be_bytes(ext);
                if (len & (1u64 << 63)) != 0 {
                    return Err(WsError::Protocol("invalid 64-bit WebSocket frame length".into()));
                }
                usize::try_from(len).map_err(|_| WsError::Protocol("WebSocket frame too large".into()))?
            }
            _ => unreachable!(),
        };
        if payload_len > MAX_MESSAGE_BYTES {
            return Err(WsError::Protocol("WebSocket frame exceeds size limit".into()));
        }

        let mask = if masked {
            let mut key = [0u8; 4];
            self.reader.read_exact(&mut key)?;
            Some(key)
        } else {
            None
        };

        let mut payload = vec![0u8; payload_len];
        self.reader.read_exact(&mut payload)?;
        if let Some(key) = mask {
            for (i, byte) in payload.iter_mut().enumerate() {
                *byte ^= key[i & 3];
            }
        }
        Ok((fin, opcode, payload))
    }

    fn write_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), WsError> {
        let mask_bit = if self.role == Role::Client { 0x80u8 } else { 0u8 };
        let mut frame = Vec::with_capacity(14 + payload.len());
        frame.push(0x80 | (opcode & 0x0f));
        if payload.len() <= 125 {
            frame.push(mask_bit | (payload.len() as u8));
        } else if payload.len() <= u16::MAX as usize {
            frame.push(mask_bit | 126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            frame.push(mask_bit | 127);
            frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        if self.role == Role::Client {
            let mut key = [0u8; 4];
            fill_random(&mut key)?;
            frame.extend_from_slice(&key);
            for (i, &b) in payload.iter().enumerate() {
                frame.push(b ^ key[i & 3]);
            }
        } else {
            frame.extend_from_slice(payload);
        }
        let writer = self.reader.get_mut();
        writer.write_all(&frame)?;
        writer.flush()?;
        Ok(())
    }
}

fn finish_data(opcode: u8, payload: Vec<u8>) -> Result<Message, WsError> {
    if opcode == OP_TEXT {
        let text = String::from_utf8(payload).map_err(|_| WsError::Protocol("invalid UTF-8 in text frame".into()))?;
        Ok(Message::Text(text))
    } else {
        Ok(Message::Binary(payload))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;
    use std::net::TcpListener;

    fn accept_ws(mut stream: TcpStream) -> WebSocket<TcpStream> {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let mut key = String::new();
        loop {
            let mut h = String::new();
            reader.read_line(&mut h).unwrap();
            let h = h.trim_end();
            if h.is_empty() {
                break;
            }
            if let Some((k, v)) = h.split_once(':')
                && k.eq_ignore_ascii_case("sec-websocket-key")
            {
                key = v.trim().to_string();
            }
        }
        let accept = derive_accept_key(&key);
        let resp = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
        );
        stream.write_all(resp.as_bytes()).unwrap();
        WebSocket::from_server_stream(stream)
    }

    #[test]
    fn derive_accept_key_matches_rfc6455_example() {
        assert_eq!(
            derive_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn round_trips_text_binary_ping_pong_and_close() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let big_text = "x".repeat(70_000);
        let big_clone = big_text.clone();
        let server = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            let mut ws = accept_ws(s);
            assert_eq!(ws.read().unwrap(), Message::Text("ping".into()));
            ws.send_text("pong").unwrap();
            ws.send_ping(b"hi").unwrap();
            assert_eq!(ws.read().unwrap(), Message::Pong(b"hi".to_vec()));
            ws.send_binary(&[0, 1, 2, 255]).unwrap();
            ws.send_text(&big_clone).unwrap();
            ws.close(Some(1000), "bye").unwrap();
            assert_eq!(ws.read().unwrap(), Message::Close(Some((1000, String::new()))));
        });

        let mut client = connect(
            &format!("http://{addr}/api/watch"),
            &[("Authorization", "Bearer tok")],
            Duration::from_secs(5),
        )
        .unwrap();
        client.send_text("ping").unwrap();
        assert_eq!(client.read().unwrap(), Message::Text("pong".into()));
        assert_eq!(client.read().unwrap(), Message::Ping(b"hi".to_vec()));
        assert_eq!(client.read().unwrap(), Message::Binary(vec![0, 1, 2, 255]));
        assert_eq!(client.read().unwrap(), Message::Text(big_text));
        assert_eq!(client.read().unwrap(), Message::Close(Some((1000, "bye".into()))));
        server.join().unwrap();
    }

    #[test]
    fn reassembles_fragmented_frames_with_interleaved_ping() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(s.try_clone().unwrap());
            let mut key = String::new();
            loop {
                let mut h = String::new();
                reader.read_line(&mut h).unwrap();
                let h = h.trim_end();
                if h.is_empty() {
                    break;
                }
                if let Some((k, v)) = h.split_once(':')
                    && k.eq_ignore_ascii_case("sec-websocket-key")
                {
                    key = v.trim().to_string();
                }
            }
            let accept = derive_accept_key(&key);
            let resp = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
            );
            s.write_all(resp.as_bytes()).unwrap();
            // Fragment 1: FIN=0, OP=TEXT, "hel"
            s.write_all(&[0x01, 3, b'h', b'e', b'l']).unwrap();
            // Interleaved Ping: FIN=1, OP=PING, "p"
            s.write_all(&[0x89, 1, b'p']).unwrap();
            // Fragment 2: FIN=1, OP=CONT, "lo"
            s.write_all(&[0x80, 2, b'l', b'o']).unwrap();
            s.flush().unwrap();
            // Client must have sent a masked Pong("p") in reply.
            let mut ws = WebSocket::from_server_stream(s);
            assert_eq!(ws.read().unwrap(), Message::Pong(b"p".to_vec()));
        });

        let mut client = connect(&format!("http://{addr}/api/watch"), &[], Duration::from_secs(5)).unwrap();
        assert_eq!(client.read().unwrap(), Message::Text("hello".into()));
        server.join().unwrap();
    }

    #[test]
    fn surfaces_http_error_status_and_body() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(s.try_clone().unwrap());
            loop {
                let mut h = String::new();
                if reader.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
                    break;
                }
            }
            let body = br#"{"error":"unauthorized"}"#;
            let resp = format!("HTTP/1.1 401 Unauthorized\r\nContent-Length: {}\r\n\r\n", body.len());
            let _ = s.write_all(resp.as_bytes()).and_then(|()| s.write_all(body));
        });
        let err = connect(&format!("http://{addr}/api/watch"), &[], Duration::from_secs(5))
            .err()
            .unwrap();
        match err {
            WsError::Http { status, body } => {
                assert_eq!(status, 401);
                assert_eq!(body, br#"{"error":"unauthorized"}"#);
            }
            other => panic!("expected Http error, got {other:?}"),
        }
    }
}
