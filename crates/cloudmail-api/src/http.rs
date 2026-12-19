//! Self-contained pooled HTTP/1.1 client over plain TCP and `libcurl` TLS (`crate::curl`).

use std::fmt::Write as _;
use std::io::{self, BufRead, BufReader, IoSlice, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::os::fd::AsRawFd;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const MAX_HEAD_BYTES: usize = 64 * 1024;
const MAX_HEADERS: usize = 128;
const MAX_CHUNK_LINE_BYTES: usize = 4 * 1024;
const POOL_IDLE_TTL: Duration = Duration::from_secs(45);
const POOL_MAX_IDLE: usize = 16;
const POOL_MAX_PER_HOST: usize = 8;
const MAX_REDIRECTS: usize = 5;

/// Parsed HTTP/HTTPS/WS/WSS URL components.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedUrl {
    pub tls: bool,
    pub host: String,
    pub port: u16,
    pub host_header: String,
    pub target: String,
}

pub(crate) fn parse_url(url: &str) -> Result<ParsedUrl, String> {
    let (tls, rest) = if let Some(r) = url.strip_prefix("https://").or_else(|| url.strip_prefix("wss://")) {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://").or_else(|| url.strip_prefix("ws://")) {
        (false, r)
    } else {
        return Err("URL must start with https:// or http://".into());
    };
    let rest = rest.split('#').next().unwrap_or(rest);
    let (authority, target) = match rest.find(['/', '?']) {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let target = if target.is_empty() {
        "/".to_string()
    } else if target.starts_with('?') {
        format!("/{target}")
    } else {
        target.to_string()
    };
    if authority.is_empty() {
        return Err("URL is missing a host".into());
    }
    if authority.contains('@') {
        return Err("URL userinfo is not supported".into());
    }
    let default_port = if tls { 443 } else { 80 };
    let (host, port) = if let Some(after_bracket) = authority.strip_prefix('[') {
        let Some((ipv6, tail)) = after_bracket.split_once(']') else {
            return Err("unterminated IPv6 address in URL".into());
        };
        let port = if tail.is_empty() {
            default_port
        } else if let Some(p) = tail.strip_prefix(':') {
            p.parse::<u16>().map_err(|_| "invalid port in URL")?
        } else {
            return Err("invalid host in URL".into());
        };
        (ipv6.to_string(), port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        let port = p.parse::<u16>().map_err(|_| "invalid port in URL")?;
        (h.to_string(), port)
    } else {
        (authority.to_string(), default_port)
    };
    if host.is_empty() || host.bytes().any(|b| b <= b' ' || b == 0x7f) {
        return Err("invalid host in URL".into());
    }
    let bare = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.clone()
    };
    let host_header = if port == default_port {
        bare
    } else {
        format!("{bare}:{port}")
    };
    Ok(ParsedUrl {
        tls,
        host,
        port,
        host_header,
        target,
    })
}

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

fn has_crlf_or_nul(text: &str) -> bool {
    text.bytes().any(|b| matches!(b, b'\r' | b'\n' | b'\0'))
}

pub(crate) fn validate_outgoing(method: &str, target: &str, host: &str, headers: &[(&str, &str)]) -> io::Result<()> {
    if method.is_empty()
        || !method.bytes().all(|b| b.is_ascii_uppercase())
        || target.is_empty()
        || !target.starts_with('/')
        || target.bytes().any(|b| b <= b' ' || b == 0x7f)
        || host.is_empty()
        || has_crlf_or_nul(host)
        || host.bytes().any(|b| b.is_ascii_whitespace())
    {
        return Err(bad("invalid outgoing request line or host"));
    }
    for (name, value) in headers {
        if name.is_empty() || name.bytes().any(|b| b <= b' ' || b == b':' || b == 0x7f) || has_crlf_or_nul(value) {
            return Err(bad("invalid outgoing header"));
        }
    }
    Ok(())
}

/// Plain TCP or libcurl TLS stream.
pub(crate) enum Connection {
    Plain(TcpStream),
    Tls(crate::curl::Stream),
}

impl Connection {
    pub(crate) fn connect(host: &str, port: u16, tls: bool, timeout: Option<Duration>) -> io::Result<Self> {
        if tls {
            return Ok(Self::Tls(crate::curl::connect(host, port, timeout)?));
        }
        let addrs: Vec<SocketAddr> = if let Ok(ip) = host.parse::<IpAddr>() {
            vec![SocketAddr::new(ip, port)]
        } else {
            (host, port).to_socket_addrs()?.collect()
        };
        let mut last = io::Error::new(io::ErrorKind::NotFound, format!("{host}: no address"));
        let mut connected = None;
        for addr in addrs {
            let res = match timeout {
                Some(t) => TcpStream::connect_timeout(&addr, t),
                None => TcpStream::connect(addr),
            };
            match res {
                Ok(s) => {
                    connected = Some(s);
                    break;
                }
                Err(e) => last = e,
            }
        }
        let stream = connected.ok_or(last)?;
        let _ = stream.set_nodelay(true);
        stream.set_read_timeout(timeout)?;
        stream.set_write_timeout(timeout)?;
        Ok(Self::Plain(stream))
    }

    pub(crate) fn socket(&self) -> &TcpStream {
        match self {
            Self::Plain(s) => s,
            Self::Tls(s) => s.socket(),
        }
    }

    pub(crate) fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Self::Plain(s) => s.set_read_timeout(timeout),
            Self::Tls(s) => {
                s.set_read_timeout(timeout);
                Ok(())
            }
        }
    }

    pub(crate) fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Self::Plain(s) => s.set_write_timeout(timeout),
            Self::Tls(_) => Ok(()),
        }
    }
}

impl Read for Connection {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(s) => s.read(buf),
            Self::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Connection {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Plain(s) => s.write(buf),
            Self::Tls(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Plain(s) => s.flush(),
            Self::Tls(s) => s.flush(),
        }
    }
}

fn read_line_bounded<R: Read>(
    reader: &mut BufReader<R>,
    out: &mut Vec<u8>,
    max: usize,
    label: &str,
) -> io::Result<usize> {
    let mut added = 0;
    loop {
        let available = match reader.fill_buf() {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if available.is_empty() {
            return Ok(added);
        }
        let (take, done) = match available.iter().position(|&b| b == b'\n') {
            Some(at) => (at + 1, true),
            None => (available.len(), false),
        };
        if out.len() + take > max {
            return Err(bad(label));
        }
        out.extend_from_slice(&available[..take]);
        reader.consume(take);
        added += take;
        if done {
            return Ok(added);
        }
    }
}

/// Reads an HTTP head up to the blank `\r\n` (or `\n`) line.
/// Returns `UnexpectedEof` only when 0 bytes arrived (clean idle close before a response).
pub(crate) fn read_head<R: Read>(reader: &mut BufReader<R>) -> io::Result<Vec<u8>> {
    let mut head = Vec::new();
    loop {
        let before = head.len();
        if read_line_bounded(reader, &mut head, MAX_HEAD_BYTES, "response head too large")? == 0 {
            if before == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "connection closed before response",
                ));
            }
            return Err(bad("connection closed mid-head"));
        }
        let line = &head[before..];
        if line == b"\r\n" || line == b"\n" {
            return Ok(head);
        }
    }
}

/// Parses an HTTP/1.x status line and lowercased headers without external dependencies.
pub(crate) fn parse_response_head(head: &[u8]) -> io::Result<(u16, Vec<(String, String)>)> {
    let text = std::str::from_utf8(head).map_err(|_| bad("non-UTF-8 response head"))?;
    let mut lines = text.split('\n');
    let status_line = lines
        .next()
        .ok_or_else(|| bad("empty response"))?
        .trim_end_matches('\r');
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or("");
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(bad("malformed HTTP status line"));
    }
    let status_str = parts.next().ok_or_else(|| bad("missing HTTP status code"))?;
    if status_str.len() != 3 || !status_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad("invalid HTTP status code"));
    }
    let status: u16 = status_str.parse().map_err(|_| bad("invalid HTTP status code"))?;

    let mut headers = Vec::new();
    for raw in lines {
        let line = raw.trim_end_matches('\r');
        if line.is_empty() {
            break;
        }
        if headers.len() >= MAX_HEADERS {
            return Err(bad("too many response headers"));
        }
        let Some((name, val)) = line.split_once(':') else {
            return Err(bad("malformed HTTP header"));
        };
        let name = name.trim();
        if name.is_empty() {
            return Err(bad("empty HTTP header name"));
        }
        headers.push((name.to_ascii_lowercase(), val.trim().to_string()));
    }
    Ok((status, headers))
}

pub(crate) fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn connection_has(headers: &[(String, String)], token: &str) -> bool {
    headers
        .iter()
        .filter(|(k, _)| k == "connection")
        .flat_map(|(_, v)| v.split(','))
        .any(|part| part.trim().eq_ignore_ascii_case(token))
}

#[derive(Debug)]
enum Framing {
    Length(u64),
    Chunked { left: u64, done: bool },
    UntilClose,
}

fn determine_framing(method: &str, status: u16, headers: &[(String, String)]) -> io::Result<Framing> {
    if method == "HEAD" || (100..200).contains(&status) || status == 204 || status == 304 {
        return Ok(Framing::Length(0));
    }
    if header_value(headers, "transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked")) {
        return Ok(Framing::Chunked { left: 0, done: false });
    }
    let mut content_length: Option<u64> = None;
    for (k, v) in headers {
        if k == "content-length" {
            let parsed = v.trim().parse::<u64>().map_err(|_| bad("bad content-length"))?;
            if let Some(prev) = content_length
                && prev != parsed
            {
                return Err(bad("conflicting content-length headers"));
            }
            content_length = Some(parsed);
        }
    }
    match content_length {
        Some(len) => Ok(Framing::Length(len)),
        None => Ok(Framing::UntilClose),
    }
}

pub(crate) fn read_body_bounded<R: Read>(
    reader: &mut BufReader<R>,
    method: &str,
    status: u16,
    headers: &[(String, String)],
    max_bytes: u64,
) -> io::Result<(Vec<u8>, bool)> {
    let mut framing = determine_framing(method, status, headers)?;
    let mut out = Vec::new();
    match &mut framing {
        Framing::Length(n) => {
            if *n > max_bytes {
                return Err(bad("response body exceeds size limit"));
            }
            let total = usize::try_from(*n).map_err(|_| bad("response body too large"))?;
            out.reserve(total.min(64 * 1024));
            reader.take(*n).read_to_end(&mut out)?;
            if out.len() != total {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "response body ended early",
                ));
            }
            Ok((out, true))
        }
        Framing::UntilClose => {
            let mut buf = [0u8; 8192];
            loop {
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                if (out.len() as u64) + (n as u64) > max_bytes {
                    return Err(bad("response body exceeds size limit"));
                }
                out.extend_from_slice(&buf[..n]);
            }
            Ok((out, false))
        }
        Framing::Chunked { left, done } => {
            let mut line = Vec::new();
            let mut buf = [0u8; 8192];
            while !*done {
                if *left == 0 {
                    line.clear();
                    if read_line_bounded(reader, &mut line, MAX_CHUNK_LINE_BYTES, "bad chunk size")? == 0 {
                        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "chunk size missing"));
                    }
                    let text = std::str::from_utf8(&line).map_err(|_| bad("bad chunk size"))?;
                    let hex = text.trim().split(';').next().unwrap_or("");
                    if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                        return Err(bad("bad chunk size"));
                    }
                    let size = u64::from_str_radix(hex, 16).map_err(|_| bad("bad chunk size"))?;
                    if size == 0 {
                        // Drain optional trailer lines through the terminating blank line.
                        let mut trailers = Vec::new();
                        loop {
                            let before = trailers.len();
                            if read_line_bounded(reader, &mut trailers, MAX_HEAD_BYTES, "trailers too large")? == 0 {
                                break;
                            }
                            let l = &trailers[before..];
                            if l == b"\r\n" || l == b"\n" {
                                break;
                            }
                        }
                        *done = true;
                        break;
                    }
                    *left = size;
                }
                let want = buf.len().min(usize::try_from(*left).unwrap_or(usize::MAX));
                let n = reader.read(&mut buf[..want])?;
                if n == 0 {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "chunk ended early"));
                }
                if (out.len() as u64) + (n as u64) > max_bytes {
                    return Err(bad("response body exceeds size limit"));
                }
                out.extend_from_slice(&buf[..n]);
                *left -= n as u64;
                if *left == 0 {
                    let mut crlf = [0u8; 2];
                    reader.read_exact(&mut crlf)?;
                    if crlf != *b"\r\n" {
                        return Err(bad("bad chunk terminator"));
                    }
                }
            }
            Ok((out, true))
        }
    }
}

fn write_both(stream: &mut TcpStream, mut head: &[u8], mut body: &[u8]) -> io::Result<()> {
    while !head.is_empty() || !body.is_empty() {
        let written = if head.is_empty() {
            stream.write(body)
        } else if body.is_empty() {
            stream.write(head)
        } else {
            stream.write_vectored(&[IoSlice::new(head), IoSlice::new(body)])
        };
        match written {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::WriteZero, "failed to write request")),
            Ok(n) => {
                if n >= head.len() {
                    body = &body[n - head.len()..];
                    head = &[];
                } else {
                    head = &head[n..];
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn write_request(conn: &mut Connection, head: &[u8], body: Option<&[u8]>) -> io::Result<()> {
    match (conn, body) {
        (Connection::Plain(s), Some(b)) => write_both(s, head, b),
        (Connection::Plain(s), None) => s.write_all(head),
        (Connection::Tls(tls), Some(b)) if b.len() <= 16_384 => {
            let mut combined = Vec::with_capacity(head.len() + b.len());
            combined.extend_from_slice(head);
            combined.extend_from_slice(b);
            tls.write_all(&combined)
        }
        (Connection::Tls(tls), Some(b)) => {
            tls.write_all(head)?;
            tls.write_all(b)
        }
        (Connection::Tls(tls), None) => tls.write_all(head),
    }
}

fn pooled_conn_alive(reader: &BufReader<Connection>) -> bool {
    if !reader.buffer().is_empty() {
        return false;
    }
    let fd = reader.get_ref().socket().as_raw_fd();
    let mut pfd = libc::pollfd {
        fd,
        events: libc::POLLIN | libc::POLLRDHUP,
        revents: 0,
    };
    // SAFETY: `fd` is owned by `reader` for the duration of this non-blocking poll.
    let ready = unsafe { libc::poll(&raw mut pfd, 1, 0) };
    if ready == 0 {
        return true;
    }
    if ready < 0 || pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL | libc::POLLRDHUP) != 0 {
        return false;
    }
    if pfd.revents & libc::POLLIN != 0 {
        let mut byte = [0u8; 1];
        // SAFETY: non-blocking peek of one byte.
        let n = unsafe { libc::recv(fd, byte.as_mut_ptr().cast(), 1, libc::MSG_PEEK | libc::MSG_DONTWAIT) };
        if n == 0 {
            return false;
        }
        if n > 0 {
            return matches!(reader.get_ref(), Connection::Tls(_));
        }
        return io::Error::last_os_error().kind() == io::ErrorKind::WouldBlock;
    }
    true
}

fn is_stale_reuse_error(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::UnexpectedEof
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
    )
}

#[derive(Clone, PartialEq, Eq)]
struct PoolKey {
    host: String,
    port: u16,
    tls: bool,
}

struct IdleConn {
    key: PoolKey,
    at: Instant,
    reader: BufReader<Connection>,
}

/// Completed HTTP response.
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        header_value(&self.headers, name)
    }

    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// Pooled keep-alive HTTP/1.1 client.
pub struct HttpClient {
    idle: Mutex<Vec<IdleConn>>,
    timeout: Duration,
}

impl HttpClient {
    pub fn new(timeout: Duration) -> Self {
        Self {
            idle: Mutex::new(Vec::new()),
            timeout,
        }
    }

    fn take(&self, key: &PoolKey) -> Option<BufReader<Connection>> {
        let mut idle = self.idle.lock().unwrap_or_else(|e| e.into_inner());
        idle.retain(|c| c.at.elapsed() < POOL_IDLE_TTL && pooled_conn_alive(&c.reader));
        idle.iter()
            .rposition(|c| c.key == *key)
            .map(|idx| idle.remove(idx).reader)
    }

    fn put(&self, key: PoolKey, reader: BufReader<Connection>) {
        if !pooled_conn_alive(&reader) {
            return;
        }
        let mut idle = self.idle.lock().unwrap_or_else(|e| e.into_inner());
        idle.retain(|c| c.at.elapsed() < POOL_IDLE_TTL && pooled_conn_alive(&c.reader));
        let per_host = idle.iter().filter(|c| c.key == key).count();
        if per_host >= POOL_MAX_PER_HOST
            && let Some(pos) = idle.iter().position(|c| c.key == key)
        {
            idle.remove(pos);
        }
        if idle.len() >= POOL_MAX_IDLE {
            idle.remove(0);
        }
        idle.push(IdleConn {
            key,
            at: Instant::now(),
            reader,
        });
    }

    /// Sends one HTTP request (following up to 5 redirects) and reads the bounded response body.
    pub fn request(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        max_bytes: u64,
    ) -> io::Result<HttpResponse> {
        let deadline = Instant::now() + self.timeout;
        let mut cur_method = method.to_string();
        let mut cur_url = url.to_string();
        let mut cur_body = body;
        let mut strip_auth = false;

        for redirect in 0..=MAX_REDIRECTS {
            let parsed = parse_url(&cur_url).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
            let filtered: Vec<(&str, &str)> = headers
                .iter()
                .copied()
                .filter(|(k, _)| !strip_auth || !k.eq_ignore_ascii_case("authorization"))
                .filter(|(k, _)| cur_body.is_some() || !k.eq_ignore_ascii_case("content-type"))
                .collect();
            let resp = self.send_once(&cur_method, &parsed, &filtered, cur_body, deadline, max_bytes)?;
            let is_redirect = matches!(resp.status, 301 | 302 | 303 | 307 | 308);
            if !is_redirect || redirect == MAX_REDIRECTS {
                return Ok(resp);
            }
            let Some(location) = resp.header("location") else {
                return Ok(resp);
            };
            let next_url = resolve_redirect(&parsed, location)?;
            let next_parsed = parse_url(&next_url).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            if (next_parsed.tls, &next_parsed.host, next_parsed.port) != (parsed.tls, &parsed.host, parsed.port) {
                strip_auth = true;
            }
            match resp.status {
                303 => {
                    if cur_method != "GET" && cur_method != "HEAD" {
                        cur_method = "GET".into();
                        cur_body = None;
                    }
                }
                301 | 302 if cur_method == "POST" => {
                    cur_method = "GET".into();
                    cur_body = None;
                }
                _ => {}
            }
            cur_url = next_url;
        }
        Err(bad("too many redirects"))
    }

    fn send_once(
        &self,
        method: &str,
        url: &ParsedUrl,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        deadline: Instant,
        max_bytes: u64,
    ) -> io::Result<HttpResponse> {
        validate_outgoing(method, &url.target, &url.host_header, headers)?;
        let mut head = format!(
            "{method} {} HTTP/1.1\r\nhost: {}\r\nconnection: keep-alive\r\n",
            url.target, url.host_header
        );
        for (name, value) in headers {
            let _ = write!(head, "{name}: {value}\r\n");
        }
        if let Some(b) = body {
            let _ = write!(head, "content-length: {}\r\n", b.len());
        }
        head.push_str("\r\n");

        let key = PoolKey {
            host: url.host.clone(),
            port: url.port,
            tls: url.tls,
        };

        let mut attempt = 0;
        loop {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "request timed out"))?;
            let (mut reader, reused) = match self.take(&key) {
                Some(existing) => (existing, true),
                None => (
                    BufReader::new(Connection::connect(&url.host, url.port, url.tls, Some(remaining))?),
                    false,
                ),
            };
            let _ = reader.get_ref().set_read_timeout(Some(remaining));
            let _ = reader.get_ref().set_write_timeout(Some(remaining));

            let send_and_head = write_request(reader.get_mut(), head.as_bytes(), body).and_then(|()| {
                // Skip 1xx interim responses (e.g., 100 Continue) until the final status head arrives.
                loop {
                    let raw = read_head(&mut reader)?;
                    let (status, resp_headers) = parse_response_head(&raw)?;
                    if (100..200).contains(&status) && status != 101 {
                        continue;
                    }
                    return Ok((status, resp_headers));
                }
            });

            let (status, resp_headers) = match send_and_head {
                Ok(parsed) => parsed,
                Err(err) if reused && attempt == 0 && is_stale_reuse_error(&err) => {
                    attempt += 1;
                    continue;
                }
                Err(err) => return Err(err),
            };

            let remaining = deadline
                .checked_duration_since(Instant::now())
                .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "request timed out"))?;
            let _ = reader.get_ref().set_read_timeout(Some(remaining));

            let (resp_body, framing_reusable) =
                read_body_bounded(&mut reader, method, status, &resp_headers, max_bytes)?;
            let peer_closes = connection_has(&resp_headers, "close");
            if framing_reusable && !peer_closes {
                self.put(key, reader);
            }
            return Ok(HttpResponse {
                status,
                headers: resp_headers,
                body: resp_body,
            });
        }
    }
}

fn resolve_redirect(base: &ParsedUrl, location: &str) -> io::Result<String> {
    let loc = location.trim();
    if loc.starts_with("https://") || loc.starts_with("http://") {
        return Ok(loc.to_string());
    }
    let scheme = if base.tls { "https" } else { "http" };
    if let Some(rest) = loc.strip_prefix("//") {
        return Ok(format!("{scheme}://{rest}"));
    }
    if loc.starts_with('/') {
        return Ok(format!("{scheme}://{}{loc}", base.host_header));
    }
    let base_path = base.target.split('?').next().unwrap_or("/");
    let prefix = match base_path.rfind('/') {
        Some(idx) => &base_path[..=idx],
        None => "/",
    };
    Ok(format!("{scheme}://{}{prefix}{loc}", base.host_header))
}

/// One-shot GET helper (used e.g. by `setup` DNS-over-HTTPS MX lookups).
pub fn get(url: &str, headers: &[(&str, &str)], timeout: Duration, max_bytes: u64) -> io::Result<HttpResponse> {
    HttpClient::new(timeout).request("GET", url, headers, None, max_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn parses_urls_including_ipv6_and_queries() {
        let u = parse_url("https://mail.example.org/api/threads?folder=inbox#frag").unwrap();
        assert_eq!(
            (
                u.tls,
                u.host.as_str(),
                u.port,
                u.host_header.as_str(),
                u.target.as_str()
            ),
            (
                true,
                "mail.example.org",
                443,
                "mail.example.org",
                "/api/threads?folder=inbox"
            )
        );
        let u = parse_url("http://127.0.0.1:8080").unwrap();
        assert_eq!(
            (
                u.tls,
                u.host.as_str(),
                u.port,
                u.host_header.as_str(),
                u.target.as_str()
            ),
            (false, "127.0.0.1", 8080, "127.0.0.1:8080", "/")
        );
        let u = parse_url("http://[::1]:9000/api/boot").unwrap();
        assert_eq!(
            (
                u.tls,
                u.host.as_str(),
                u.port,
                u.host_header.as_str(),
                u.target.as_str()
            ),
            (false, "::1", 9000, "[::1]:9000", "/api/boot")
        );
        assert!(parse_url("ftp://example.org/x").is_err());
        assert!(parse_url("https://user:pass@example.org/").is_err());
    }

    #[test]
    fn pools_keep_alive_connections_and_handles_chunked_and_204() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let connections = Arc::new(AtomicUsize::new(0));
        let conns_bg = connections.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                conns_bg.fetch_add(1, Ordering::SeqCst);
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut stream = stream;
                loop {
                    let mut req_line = String::new();
                    if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                        break;
                    }
                    let path = req_line.split_whitespace().nth(1).unwrap_or("").to_string();
                    loop {
                        let mut h = String::new();
                        if reader.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
                            break;
                        }
                    }
                    let resp = match path.as_str() {
                        "/chunked" => {
                            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: text/plain\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n"
                                .to_string()
                        }
                        "/empty" => "HTTP/1.1 204 No Content\r\n\r\n".to_string(),
                        _ => "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok".to_string(),
                    };
                    if stream.write_all(resp.as_bytes()).is_err() {
                        break;
                    }
                }
            }
        });

        let client = HttpClient::new(Duration::from_secs(5));
        let r1 = client
            .request("GET", &format!("http://{addr}/chunked"), &[], None, 1024)
            .unwrap();
        assert_eq!((r1.status, r1.body.as_slice()), (200, &b"hello world"[..]));
        assert_eq!(r1.header("content-type"), Some("text/plain"));

        let r2 = client
            .request("DELETE", &format!("http://{addr}/empty"), &[], None, 1024)
            .unwrap();
        assert_eq!((r2.status, r2.body.as_slice()), (204, &b""[..]));

        let r3 = client
            .request("GET", &format!("http://{addr}/ok"), &[], None, 1024)
            .unwrap();
        assert_eq!((r3.status, r3.body.as_slice()), (200, &b"ok"[..]));
        assert_eq!(connections.load(Ordering::SeqCst), 1, "reused one keep-alive socket");
    }

    #[test]
    fn enforces_max_body_limit() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut h = String::new();
                if reader.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
                    break;
                }
            }
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n0123456789");
        });
        let client = HttpClient::new(Duration::from_secs(5));
        assert!(
            client
                .request("GET", &format!("http://{addr}/big"), &[], None, 5)
                .is_err()
        );
    }

    #[test]
    fn follows_redirects_and_strips_authorization_cross_origin() {
        let target = TcpListener::bind("127.0.0.1:0").unwrap();
        let target_addr = target.local_addr().unwrap();
        let seen_auth = Arc::new(Mutex::new(None::<String>));
        let seen_bg = seen_auth.clone();
        std::thread::spawn(move || {
            let (mut s, _) = target.accept().unwrap();
            let mut reader = BufReader::new(s.try_clone().unwrap());
            loop {
                let mut h = String::new();
                if reader.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
                    break;
                }
                if let Some((k, v)) = h.split_once(':')
                    && k.eq_ignore_ascii_case("authorization")
                {
                    *seen_bg.lock().unwrap() = Some(v.trim().to_string());
                }
            }
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\ndone");
        });

        let origin = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin_addr = origin.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut s, _) = origin.accept().unwrap();
            let mut reader = BufReader::new(s.try_clone().unwrap());
            loop {
                let mut h = String::new();
                if reader.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
                    break;
                }
            }
            let resp =
                format!("HTTP/1.1 302 Found\r\nLocation: http://{target_addr}/final\r\nContent-Length: 0\r\n\r\n");
            let _ = s.write_all(resp.as_bytes());
        });

        let client = HttpClient::new(Duration::from_secs(5));
        let resp = client
            .request(
                "GET",
                &format!("http://{origin_addr}/start"),
                &[("authorization", "Bearer secret")],
                None,
                1024,
            )
            .unwrap();
        assert_eq!((resp.status, resp.body.as_slice()), (200, &b"done"[..]));
        assert_eq!(
            *seen_auth.lock().unwrap(),
            None,
            "Authorization must not leak cross-origin"
        );
    }
}
