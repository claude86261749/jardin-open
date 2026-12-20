//! The few HTTPS requests this crate makes (Google's token endpoint, Drive's `about`): HTTP/1.1
//! over TLS checked against the public roots (webpki-roots), with a deadline and a cap on what
//! is read back. Plain HTTP only to this computer's loopback, for tests' stand-ins.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail};
use http::{Method, Request, Uri};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use rustls_pki_types::ServerName;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

const DEADLINE: Duration = Duration::from_secs(20);
const MAX_BODY: usize = 1 << 20;

pub(crate) struct Response {
    pub status: u16,
    pub body: Bytes,
}

#[derive(Clone)]
pub(crate) struct Http {
    tls: TlsConnector,
}

/// The TLS crypto: ring, as the workspace builds rustls (as the guard does).
#[allow(deprecated)]
fn crypto() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

impl Http {
    pub fn new() -> anyhow::Result<Self> {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let mut cfg = rustls::ClientConfig::builder_with_provider(crypto())
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth();
        cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(Self {
            tls: TlsConnector::from(Arc::new(cfg)),
        })
    }

    /// One request; the whole of it (connecting, sending, reading the answer) within the
    /// deadline. Never logs headers or bodies: they carry credentials.
    pub async fn send(
        &self,
        method: Method,
        url: &str,
        headers: &[(&str, &str)],
        body: Vec<u8>,
    ) -> anyhow::Result<Response> {
        tokio::time::timeout(DEADLINE, self.send_inner(method, url, headers, body))
            .await
            .map_err(|_| anyhow::anyhow!("no answer within {} s", DEADLINE.as_secs()))?
    }

    async fn send_inner(
        &self,
        method: Method,
        url: &str,
        headers: &[(&str, &str)],
        body: Vec<u8>,
    ) -> anyhow::Result<Response> {
        let uri: Uri = url.parse().context("a bad URL")?;
        let host = uri.host().context("a URL without a host")?.to_string();
        let tls = match uri.scheme_str() {
            Some("https") => true,
            Some("http") if is_loopback(&host) => false,
            _ => bail!("only https (or http to this computer, for tests)"),
        };
        let port = uri.port_u16().unwrap_or(if tls { 443 } else { 80 });
        let bare = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_string();
        let tcp = TcpStream::connect((bare.as_str(), port))
            .await
            .with_context(|| format!("connecting to {host}"))?;
        let _ = tcp.set_nodelay(true);
        let path = uri
            .path_and_query()
            .map(|p| p.as_str())
            .unwrap_or("/")
            .to_string();
        let authority = uri.authority().context("a URL without a host")?.to_string();
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header(http::header::HOST, authority)
            .header(http::header::USER_AGENT, "jardin")
            .header(http::header::CONNECTION, "close");
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let req = req.body(Full::new(Bytes::from(body)))?;
        let res = if tls {
            let name = ServerName::try_from(bare.clone()).context("a bad host name")?;
            let stream = self
                .tls
                .connect(name, tcp)
                .await
                .with_context(|| format!("TLS with {host}"))?;
            exchange(TokioIo::new(stream), req).await?
        } else {
            exchange(TokioIo::new(tcp), req).await?
        };
        Ok(res)
    }
}

async fn exchange<I>(io: I, req: Request<Full<Bytes>>) -> anyhow::Result<Response>
where
    I: hyper::rt::Read + hyper::rt::Write + Unpin + Send + 'static,
{
    let (mut send, conn) = hyper::client::conn::http1::handshake(io).await?;
    let driver = tokio::spawn(async move {
        let _ = conn.await;
    });
    let res = send.send_request(req).await;
    let out = async {
        let res = res?;
        let status = res.status().as_u16();
        let body = Limited::new(res.into_body(), MAX_BODY)
            .collect()
            .await
            .map_err(|e| anyhow::anyhow!("reading the answer: {e}"))?
            .to_bytes();
        Ok(Response { status, body })
    }
    .await;
    driver.abort();
    out
}

fn is_loopback(host: &str) -> bool {
    let h = host.trim_start_matches('[').trim_end_matches(']');
    h == "localhost"
        || h.parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn plain_http_only_to_loopback() {
        let h = Http::new().unwrap();
        let e = h
            .send(Method::GET, "http://example.com/", &[], Vec::new())
            .await
            .err()
            .unwrap();
        assert!(e.to_string().contains("only https"), "{e}");
        let e = h
            .send(Method::GET, "ftp://127.0.0.1/", &[], Vec::new())
            .await
            .err()
            .unwrap();
        assert!(e.to_string().contains("only https"), "{e}");
        assert!(is_loopback("127.0.0.1") && is_loopback("[::1]") && !is_loopback("10.0.0.1"));
    }
}
