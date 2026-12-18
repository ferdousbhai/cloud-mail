//! The worker's push channel for `cloudmail watch`: a WebSocket on `/api/watch`, opened with the API token, on which
//! the worker says `{"event":"changed"}` the moment the user's mail changes (docs/API.md, "Watching"). It says
//! nothing of what changed: the watcher reads that with the usual calls.

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tungstenite::client::IntoClientRequest;
use tungstenite::handshake::HandshakeError;
use tungstenite::http::{HeaderValue, Uri};
use tungstenite::{Message, WebSocket};

use crate::client::Client;
use crate::error::{Error, ErrorKind, Result};

/// How long the line may stay quiet before the watcher asks the worker whether it is still there ("ping", answered
/// "pong" without waking anything on the worker's side), and then how long the answer may take.
const QUIET: Duration = Duration::from_secs(30);
const CONNECT: Duration = Duration::from_secs(15);

/// An open push channel.
pub struct Push {
    ws: WebSocket<Stream>,
}

/// Handle that unblocks a sleeping [`Push::wait`] call immediately by shutting down its TCP socket.
#[derive(Clone)]
pub struct PushCloser {
    tcp: Arc<TcpStream>,
}

impl PushCloser {
    pub fn close(&self) {
        let _ = self.tcp.shutdown(std::net::Shutdown::Both);
    }
}

enum Stream {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Stream {
    fn tcp(&self) -> &TcpStream {
        match self {
            Stream::Plain(s) => s,
            Stream::Tls(s) => s.get_ref(),
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.read(buf),
            Stream::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.write(buf),
            Stream::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Stream::Plain(s) => s.flush(),
            Stream::Tls(s) => s.flush(),
        }
    }
}

fn network(e: impl std::fmt::Display) -> Error {
    Error::new(ErrorKind::Network, e.to_string())
}

fn tls_config() -> Result<Arc<rustls::ClientConfig>> {
    static CONFIG: std::sync::OnceLock<Arc<rustls::ClientConfig>> = std::sync::OnceLock::new();
    if let Some(cached) = CONFIG.get() {
        return Ok(cached.clone());
    }
    let roots = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let config = Arc::new(
        rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(network)?
            .with_root_certificates(roots)
            .with_no_client_auth(),
    );
    Ok(CONFIG.get_or_init(|| config).clone())
}

impl Client {
    /// Opens the push channel. `Ok(None)`: this worker has none (one deployed before it answers 404), so the caller
    /// checks on an interval instead.
    pub fn watch_socket(&self) -> Result<Option<Push>> {
        let uri: Uri = format!("{}/api/watch", self.base_url())
            .parse()
            .map_err(|e| Error::new(ErrorKind::Config, format!("bad api_url: {e}")))?;
        let tls = match uri.scheme_str() {
            Some("https") => true,
            Some("http") => false,
            _ => {
                return Err(Error::new(
                    ErrorKind::Config,
                    "api_url must start with https:// or http://",
                ));
            }
        };
        let host = uri
            .host()
            .unwrap_or_default()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_string();
        let port = uri.port_u16().unwrap_or(if tls { 443 } else { 80 });
        let path = uri.path_and_query().map_or("/api/watch", |p| p.as_str());
        let authority = uri.authority().map_or(host.as_str(), |a| a.as_str());
        let ws_url = format!("{}://{authority}{path}", if tls { "wss" } else { "ws" });

        let addrs = (host.as_str(), port).to_socket_addrs().map_err(network)?;
        let mut last = None;
        let tcp = addrs
            .into_iter()
            .find_map(|addr| {
                TcpStream::connect_timeout(&addr, CONNECT)
                    .map_err(|e| last = Some(e))
                    .ok()
            })
            .ok_or_else(|| network(last.map_or_else(|| format!("{host}: no address"), |e| e.to_string())))?;
        tcp.set_read_timeout(Some(CONNECT)).map_err(network)?;
        tcp.set_write_timeout(Some(CONNECT)).map_err(network)?;
        tcp.set_nodelay(true).ok();
        let stream = if tls {
            let name = rustls::pki_types::ServerName::try_from(host.clone()).map_err(network)?;
            let conn = rustls::ClientConnection::new(tls_config()?, name).map_err(network)?;
            Stream::Tls(Box::new(rustls::StreamOwned::new(conn, tcp)))
        } else {
            Stream::Plain(tcp)
        };

        let mut request = ws_url.into_client_request().map_err(network)?;
        let auth = HeaderValue::from_str(self.auth())
            .map_err(|_| Error::new(ErrorKind::Config, "the API token holds characters a header can't"))?;
        request.headers_mut().insert("Authorization", auth);
        let ws = match tungstenite::client::client(request, stream) {
            Ok((ws, _)) => ws,
            Err(HandshakeError::Failure(tungstenite::Error::Http(resp))) => {
                let status = resp.status().as_u16();
                let message = resp
                    .body()
                    .as_deref()
                    .and_then(|b| serde_json::from_slice::<serde_json::Value>(b).ok())
                    .and_then(|v| v["error"].as_str().map(str::to_string))
                    .unwrap_or_else(|| format!("HTTP {status}"));
                return match status {
                    401 | 403 => Err(Error::new(ErrorKind::Unauthorized, message)),
                    // The worker, or the network on the way, failing for now: try again.
                    429 | 500.. => Err(Error::new(ErrorKind::Api, message)),
                    // Any other answer than the upgrade is a worker without push: one from before it (404), or
                    // something on the way that dropped the upgrade (426).
                    _ => Ok(None),
                };
            }
            Err(HandshakeError::Failure(e)) => return Err(network(e)),
            Err(HandshakeError::Interrupted(_)) => return Err(network("the worker took too long to answer")),
        };
        ws.get_ref().tcp().set_read_timeout(Some(QUIET)).map_err(network)?;
        Ok(Some(Push { ws }))
    }
}

impl Push {
    /// Returns a handle that can unblock [`Push::wait`] immediately from another thread.
    pub fn closer(&self) -> io::Result<PushCloser> {
        Ok(PushCloser {
            tcp: Arc::new(self.ws.get_ref().tcp().try_clone()?),
        })
    }

    /// Waits until the worker says the user's mail changed. An error means the channel is gone (closed, silent for
    /// too long, or the network failed): open it again, and catch up.
    pub fn wait(&mut self) -> Result<()> {
        let mut asked = false;
        loop {
            match self.ws.read() {
                Ok(Message::Text(text)) => {
                    asked = false;
                    let event = serde_json::from_str::<serde_json::Value>(text.as_str()).ok();
                    if event.as_ref().and_then(|v| v["event"].as_str()) == Some("changed") {
                        return Ok(());
                    }
                }
                Ok(Message::Close(frame)) => {
                    let why = frame.map(|f| f.reason.to_string()).filter(|r| !r.is_empty());
                    return Err(network(format!(
                        "the worker closed the connection{}",
                        why.map(|r| format!(" ({r})")).unwrap_or_default()
                    )));
                }
                Ok(_) => asked = false,
                Err(tungstenite::Error::Io(e))
                    if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) =>
                {
                    if asked {
                        return Err(network("the worker stopped answering"));
                    }
                    self.ws.send(Message::text("ping")).map_err(network)?;
                    asked = true;
                }
                Err(e) => return Err(network(e)),
            }
        }
    }
}

impl Drop for Push {
    fn drop(&mut self) {
        // A clean goodbye where the line still works; nothing waits for the answer.
        let _ = self.ws.close(None);
        let _ = self.ws.flush();
    }
}

const MAX_BACKOFF_SECS: u64 = 60;

/// Events emitted by [`spawn_watcher`] over `/api/watch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushEvent {
    /// Connected to `/api/watch` (`reconnected: true` after a drop so the caller catches up).
    Connected { reconnected: bool },
    /// Worker sent `{"event":"changed"}`.
    Changed,
    /// Connection failed or dropped; backing off before reconnecting.
    Disconnected,
    /// Worker does not support `/api/watch` (404 / 426); fall back to polling.
    Unsupported,
    /// Token was rejected (401 / 403); stop watching and sign out / wipe local cache.
    Unauthorized,
}

#[derive(Default)]
struct StopState {
    stopped: bool,
    closer: Option<PushCloser>,
}

/// Cooperative shutdown handle that immediately unblocks both backoff sleeps and blocked socket reads.
#[derive(Clone, Default)]
pub struct PushStop {
    inner: Arc<(Mutex<StopState>, Condvar)>,
}

impl PushStop {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_stopped(&self) -> bool {
        self.inner.0.lock().is_ok_and(|s| s.stopped)
    }

    fn set_closer(&self, closer: Option<PushCloser>) -> bool {
        let Ok(mut state) = self.inner.0.lock() else {
            return false;
        };
        if state.stopped {
            if let Some(c) = closer {
                c.close();
            }
            return false;
        }
        state.closer = closer;
        true
    }

    fn wait_backoff(&self, delay: Duration) -> bool {
        let Ok(mut state) = self.inner.0.lock() else {
            return false;
        };
        if state.stopped {
            return false;
        }
        let (guard, _) = self
            .inner
            .1
            .wait_timeout_while(state, delay, |s| !s.stopped)
            .unwrap_or_else(|e| e.into_inner());
        state = guard;
        !state.stopped
    }

    pub fn stop(&self) {
        let closer = if let Ok(mut state) = self.inner.0.lock() {
            state.stopped = true;
            state.closer.take()
        } else {
            None
        };
        if let Some(c) = closer {
            c.close();
        }
        self.inner.1.notify_all();
    }
}

/// Jittered exponential backoff (1s -> 2s -> 4s -> 8s -> 16s -> 32s -> 60s, +/- ~20% jitter).
pub fn backoff_delay(attempt: u32) -> Duration {
    let base_secs = 1u64
        .checked_shl(attempt.min(6))
        .unwrap_or(MAX_BACKOFF_SECS)
        .min(MAX_BACKOFF_SECS);
    let base_ms = base_secs * 1000;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos() as u64);
    let jitter_span = (base_ms / 5).max(1);
    let jitter = nanos % (jitter_span * 2 + 1);
    Duration::from_millis((base_ms - jitter_span).saturating_add(jitter).max(250))
}

/// Spawns a background `/api/watch` WebSocket loop with exponential reconnect backoff and instant shutdown.
pub fn spawn_watcher(client: Client, on_event: impl Fn(PushEvent) + Send + 'static) -> PushStop {
    spawn_watcher_with(move || client.watch_socket(), backoff_delay, on_event)
}

fn spawn_watcher_with(
    connect: impl Fn() -> Result<Option<Push>> + Send + 'static,
    backoff: impl Fn(u32) -> Duration + Send + 'static,
    on_event: impl Fn(PushEvent) + Send + 'static,
) -> PushStop {
    let stop = PushStop::new();
    let stop_bg = stop.clone();
    std::thread::spawn(move || {
        let mut attempt = 0u32;
        let mut had_connected = false;
        while !stop_bg.is_stopped() {
            match connect() {
                Ok(Some(mut push)) => {
                    let closer = push.closer().ok();
                    if !stop_bg.set_closer(closer) {
                        break;
                    }
                    attempt = 0;
                    let reconnected = had_connected;
                    had_connected = true;
                    on_event(PushEvent::Connected { reconnected });
                    loop {
                        match push.wait() {
                            Ok(()) => {
                                if stop_bg.is_stopped() {
                                    break;
                                }
                                on_event(PushEvent::Changed);
                            }
                            Err(_) => {
                                if !stop_bg.is_stopped() {
                                    on_event(PushEvent::Disconnected);
                                }
                                break;
                            }
                        }
                    }
                    let _ = stop_bg.set_closer(None);
                }
                Ok(None) => {
                    if !stop_bg.is_stopped() {
                        on_event(PushEvent::Unsupported);
                    }
                    return;
                }
                Err(e) if e.kind == ErrorKind::Unauthorized => {
                    if !stop_bg.is_stopped() {
                        on_event(PushEvent::Unauthorized);
                    }
                    return;
                }
                Err(_) => {
                    if !stop_bg.is_stopped() {
                        on_event(PushEvent::Disconnected);
                    }
                }
            }
            if !stop_bg.wait_backoff(backoff(attempt)) {
                break;
            }
            attempt = attempt.saturating_add(1);
        }
    });
    stop
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::time::Instant;

    fn test_client(url: String) -> Client {
        Client::new(&crate::config::Config {
            api_url: url,
            api_token: "test-token".into(),
            poll_seconds: 60,
            local_cache: true,
        })
    }

    fn ws_accept(mut stream: TcpStream) -> WebSocket<TcpStream> {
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
        let accept = tungstenite::handshake::derive_accept_key(key.as_bytes());
        let resp = format!(
            "HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\nconnection: Upgrade\r\nsec-websocket-accept: {accept}\r\n\r\n"
        );
        stream.write_all(resp.as_bytes()).unwrap();
        WebSocket::from_raw_socket(stream, tungstenite::protocol::Role::Server, None)
    }

    #[test]
    fn backoff_grows_exponentially_and_caps() {
        for attempt in 0..=8 {
            let d = backoff_delay(attempt);
            let base = (1u64 << attempt.min(6)).min(MAX_BACKOFF_SECS) * 1000;
            let span = base / 5;
            assert!(
                d >= Duration::from_millis(base - span) && d <= Duration::from_millis(base + span),
                "attempt {attempt}: {d:?} outside [{}, {}]",
                base - span,
                base + span
            );
        }
    }

    #[test]
    fn watcher_streams_changes_reconnects_after_drop_and_stops_immediately() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (srv_done_tx, srv_done_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let (s1, _) = listener.accept().unwrap();
            let mut ws1 = ws_accept(s1);
            ws1.send(Message::text(r#"{"event":"changed"}"#)).unwrap();
            let _ = ws1.close(None);
            drop(ws1);

            let (s2, _) = listener.accept().unwrap();
            let mut ws2 = ws_accept(s2);
            ws2.send(Message::text(r#"{"event":"changed"}"#)).unwrap();
            let _ = srv_done_rx.recv_timeout(Duration::from_secs(5));
            drop(ws2);
        });

        let client = test_client(url);
        let (tx, rx) = mpsc::channel();
        let stop = spawn_watcher_with(
            move || client.watch_socket(),
            |_| Duration::from_millis(20),
            move |ev| {
                let _ = tx.send(ev);
            },
        );

        let mut got = Vec::new();
        for _ in 0..5 {
            got.push(rx.recv_timeout(Duration::from_secs(5)).unwrap());
        }
        assert_eq!(
            got,
            vec![
                PushEvent::Connected { reconnected: false },
                PushEvent::Changed,
                PushEvent::Disconnected,
                PushEvent::Connected { reconnected: true },
                PushEvent::Changed,
            ]
        );

        let started = Instant::now();
        stop.stop();
        assert!(started.elapsed() < Duration::from_secs(1));
        let _ = srv_done_tx.send(());
    }

    #[test]
    fn watcher_reports_unsupported_on_404_and_unauthorized_on_401() {
        for (status, expected) in [(404, PushEvent::Unsupported), (401, PushEvent::Unauthorized)] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
                        break;
                    }
                }
                let body = r#"{"error":"nope"}"#;
                let resp = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            });
            let client = test_client(url);
            let (tx, rx) = mpsc::channel();
            let _stop = spawn_watcher_with(
                move || client.watch_socket(),
                |_| Duration::from_millis(10),
                move |ev| {
                    let _ = tx.send(ev);
                },
            );
            assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), expected);
        }
    }
}
