//! The worker's push channel for `cloudmail watch`: a WebSocket on `/api/watch`, opened with the API token, on which
//! the worker says `{"event":"changed"}` the moment the user's mail changes (docs/API.md, "Watching"). It says
//! nothing of what changed: the watcher reads that with the usual calls.

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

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
        let auth = HeaderValue::from_str(&self.auth())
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
