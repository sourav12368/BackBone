//! A small client for Meta's Graph API: one authenticated GET that returns JSON. It is shared
//! by anything in the app that has to read from Meta (lead ads now, WhatsApp later).
//!
//! The access token goes in an `Authorization` header, never in the address, so it cannot
//! end up in a log of addresses. Plain `http` is accepted only for a loopback host, which is
//! how tests and a local stand-in for Meta are reached.
use backbone_core::graph::{Graph, GraphError, GraphFuture, Method};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{Request, body::Bytes};
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use zeroize::Zeroizing;

/// Where Meta's Graph API lives, with the version in the path.
pub const DEFAULT_BASE: &str = "https://graph.facebook.com/v21.0";
const TIMEOUT: Duration = Duration::from_secs(10);
const RESPONSE_MAX: usize = 1024 * 1024;

pub struct GraphClient {
    tls: bool,
    host: String,
    port: u16,
    prefix: String,
    token: Zeroizing<String>,
    connector: TlsConnector,
}

fn is_loopback(host: &str) -> bool {
    host == "localhost" || host == "127.0.0.1" || host == "[::1]"
}

fn is_safe_segment(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Percent-encode everything but the unreserved characters.
fn encode(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

impl GraphClient {
    pub fn new(base: &str, token: &str) -> Result<Self, GraphError> {
        let token = token.trim();
        if token.is_empty()
            || token.len() > 1000
            || token.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(GraphError::Config);
        }
        let (tls, rest) = if let Some(rest) = base.strip_prefix("https://") {
            (true, rest)
        } else if let Some(rest) = base.strip_prefix("http://") {
            (false, rest)
        } else {
            return Err(GraphError::Config);
        };
        let (authority, prefix) = match rest.find('/') {
            Some(i) => (&rest[..i], rest[i..].trim_end_matches('/')),
            None => (rest, ""),
        };
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) if !h.ends_with(']') || p.chars().all(|c| c.is_ascii_digit()) => {
                (h, p.parse().map_err(|_| GraphError::Config)?)
            }
            _ => (authority, if tls { 443 } else { 80 }),
        };
        if host.is_empty()
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'[' | b']' | b':'))
            || !prefix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-'))
            || (!tls && !is_loopback(host))
        {
            return Err(GraphError::Config);
        }
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        // The ring provider's own default is marked deprecated only because it has no
        // post-quantum groups; it is the provider the mail client in this workspace uses too.
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .map_err(|_| GraphError::Config)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Self {
            tls,
            host: host.to_owned(),
            port,
            prefix: prefix.to_owned(),
            token: Zeroizing::new(token.to_owned()),
            connector: TlsConnector::from(Arc::new(config)),
        })
    }

    async fn run(
        &self,
        method: Method,
        id: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
    ) -> Result<Value, GraphError> {
        if !is_safe_segment(id) {
            return Err(GraphError::Config);
        }
        let mut target = format!("{}/{id}", self.prefix);
        for (i, (k, v)) in query.iter().enumerate() {
            target.push(if i == 0 { '?' } else { '&' });
            target.push_str(&encode(k));
            target.push('=');
            target.push_str(&encode(v));
        }
        let body = match body {
            Some(value) => serde_json::to_vec(value).map_err(|_| GraphError::Config)?,
            None => Vec::new(),
        };
        tokio::time::timeout(TIMEOUT, self.request(method, target, body))
            .await
            .map_err(|_| GraphError::Network)?
    }

    /// `GET {base}/{id}?{query}` as JSON. `id` is a Graph object id or edge name.
    pub async fn get(&self, id: &str, query: &[(&str, &str)]) -> Result<Value, GraphError> {
        self.run(Method::Get, id, query, None).await
    }

    async fn request(
        &self,
        method: Method,
        target: String,
        body: Vec<u8>,
    ) -> Result<Value, GraphError> {
        let tcp = TcpStream::connect((self.host.trim_matches(['[', ']']), self.port))
            .await
            .map_err(|_| GraphError::Network)?;
        if self.tls {
            let name = ServerName::try_from(self.host.clone()).map_err(|_| GraphError::Config)?;
            let stream = self
                .connector
                .connect(name, tcp)
                .await
                .map_err(|_| GraphError::Network)?;
            self.send(stream, method, target, body).await
        } else {
            self.send(tcp, method, target, body).await
        }
    }

    async fn send<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
        &self,
        stream: S,
        method: Method,
        target: String,
        body: Vec<u8>,
    ) -> Result<Value, GraphError> {
        let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|_| GraphError::Network)?;
        tokio::spawn(connection);
        let request = Request::builder()
            .method(match method {
                Method::Get => hyper::Method::GET,
                Method::Post => hyper::Method::POST,
            })
            .uri(target)
            .header("host", &self.host)
            .header("accept", "application/json")
            .header("authorization", format!("Bearer {}", self.token.as_str()))
            .header("connection", "close")
            .header("content-type", "application/json")
            .body(Full::new(Bytes::from(body)))
            .map_err(|_| GraphError::Config)?;
        let response = sender
            .send_request(request)
            .await
            .map_err(|_| GraphError::Network)?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(GraphError::Status(status));
        }
        let answer = Limited::new(response.into_body(), RESPONSE_MAX)
            .collect()
            .await
            .map_err(|_| GraphError::Body)?
            .to_bytes();
        serde_json::from_slice(&answer).map_err(|_| GraphError::Body)
    }
}

impl Graph for GraphClient {
    fn call<'a>(
        &'a self,
        method: Method,
        path: &'a str,
        query: &'a [(&'a str, &'a str)],
        body: Option<&'a Value>,
    ) -> GraphFuture<'a> {
        Box::pin(self.run(method, path, query, body))
    }
}

#[cfg(test)]
mod tests;
