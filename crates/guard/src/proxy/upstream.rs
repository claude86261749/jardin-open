//! Connections out: to a destination's vetted addresses (never a fresh lookup), over TLS that
//! checks the destination's certificate against the public roots (webpki-roots), HTTP/1.1.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use hyper::client::conn::http1::{self, SendRequest};
use hyper_util::rt::TokioIo;
use rustls::ClientConfig;
use rustls::crypto::CryptoProvider;
use rustls_pki_types::{CertificateDer, ServerName};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_util::sync::CancellationToken;

use super::body::ProxyBody;
use super::dest::Dest;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) struct Upstream {
    tls: TlsConnector,
}

impl Upstream {
    /// `extra_root`: one more CA to trust (tests only, for their local HTTPS servers).
    pub(crate) fn new(
        provider: Arc<CryptoProvider>,
        extra_root: Option<&CertificateDer<'static>>,
    ) -> anyhow::Result<Self> {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        if let Some(r) = extra_root {
            roots.add(r.clone())?;
        }
        let mut cfg = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth();
        cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(Self {
            tls: TlsConnector::from(Arc::new(cfg)),
        })
    }

    /// An HTTP/1.1 connection to `dest`, at one of `addrs` (tried in order). The connection is
    /// dropped when `cancel` is.
    pub(crate) async fn connect(
        &self,
        dest: &Dest,
        addrs: &[SocketAddr],
        tls: bool,
        cancel: CancellationToken,
    ) -> Result<SendRequest<ProxyBody>, String> {
        let tcp = connect_any(addrs).await?;
        if !tls {
            return handshake(tcp, cancel).await;
        }
        let name =
            ServerName::try_from(dest.host.clone()).map_err(|e| format!("{}: {e}", dest.host))?;
        let stream = self
            .tls
            .connect(name, tcp)
            .await
            .map_err(|e| format!("TLS with {dest}: {e}"))?;
        handshake(stream, cancel).await
    }
}

async fn connect_any(addrs: &[SocketAddr]) -> Result<TcpStream, String> {
    let mut last = "no addresses".to_string();
    for a in addrs {
        match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(a)).await {
            Ok(Ok(s)) => {
                let _ = s.set_nodelay(true);
                return Ok(s);
            }
            Ok(Err(e)) => last = format!("{a}: {e}"),
            Err(_) => last = format!("{a}: no answer in time"),
        }
    }
    Err(last)
}

async fn handshake<IO>(io: IO, cancel: CancellationToken) -> Result<SendRequest<ProxyBody>, String>
where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (sender, conn) = http1::Builder::new()
        // Headers go out as they came in, in their own case.
        .preserve_header_case(true)
        .handshake(TokioIo::new(io))
        .await
        .map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        tokio::select! {
            r = conn.with_upgrades() => if let Err(e) = r { tracing::debug!(error = %e, "guard: upstream connection") },
            () = cancel.cancelled() => {}
        }
    });
    Ok(sender)
}
