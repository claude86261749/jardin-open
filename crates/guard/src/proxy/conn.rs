//! One client connection on the guard's socket: proxy requests (CONNECT and absolute-form),
//! the tunnels CONNECT opens (TLS, or plain HTTP), and every request in them: decided,
//! then refused or forwarded unchanged.
//!
//! Only HTTP/1.1 goes through, and WebSocket (or any other Upgrade) once its request was
//! forwarded. A tunnel that isn't TLS or HTTP is closed: the old guard relayed such tunnels as
//! raw TCP, unseen, so a tool could have spoken anything to anywhere through it.

use std::convert::Infallible;
use std::sync::{Arc, Mutex, MutexGuard};

use bytes::Bytes;
use http::header::{CONNECTION, CONTENT_TYPE, HOST, UPGRADE};
use http::uri::PathAndQuery;
use http::{HeaderMap, Method, Request, Response, StatusCode, Uri};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use hyper::client::conn::http1::SendRequest;
use hyper::server::conn::http1 as server;
use hyper::service::service_fn;
use hyper::upgrade::OnUpgrade;
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::net::UnixStream;
use tokio::sync::watch;
use tokio_rustls::LazyConfigAcceptor;
use tokio_util::sync::CancellationToken;

use super::body::{
    BoxError, Capped, Prefixed, ProxyBody, declared_len, decoded, empty, full, has_body,
    read_capped,
};
use super::ca::Ca;
use super::dest::{Dest, Vetted, vet};
use super::journal::{Event, Journal, clip, now};
use super::upstream::Upstream;
use crate::policy::{Body, Decision, GuardState, Kind, Summary, Verdict, normalize_host};

/// Who answers when the guard answers (the texts are the old guard's).
const GUARD: &str = "AI Studio Local's guard";

/// What every connection of a guard shares.
pub(crate) struct Shared {
    pub(crate) state: Mutex<GuardState>,
    pub(crate) summary: watch::Sender<Summary>,
    pub(crate) journal: Journal,
    pub(crate) ca: Ca,
    pub(crate) upstream: Upstream,
    pub(crate) testing_allow_local: Vec<(String, std::net::SocketAddr)>,
    /// Cancelled when the guard stops.
    pub(crate) root: CancellationToken,
    /// The connections open now: cancelled (and replaced) on a violation.
    pub(crate) generation: Mutex<CancellationToken>,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, GuardState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn connection_token(&self) -> CancellationToken {
        self.generation
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Cuts every connection open now (streams in flight, tunnels, WebSockets), as the old
    /// guard did by shutting mitmproxy down. New ones are still answered (refused).
    fn cut_connections(&self) {
        let mut g = self.generation.lock().unwrap_or_else(|e| e.into_inner());
        g.cancel();
        *g = self.root.child_token();
    }

    fn publish(&self, st: &GuardState) {
        self.summary.send_replace(st.summary());
    }

    /// Records a decision made without the policy (a request the guard can't route).
    async fn refuse_unrouted(
        &self,
        method: &str,
        host: &str,
        path: &str,
        reason: String,
    ) -> Response<ProxyBody> {
        let d = Decision::block(reason, Kind::Other);
        {
            let mut st = self.state();
            st.count(&d);
            self.publish(&st);
            self.log_request(&d, method, host, path, 0);
            self.journal.save(st.summary());
        }
        self.journal.sync().await;
        refusal(&d)
    }

    fn log_request(&self, d: &Decision, method: &str, host: &str, path: &str, bytes: u64) {
        self.journal.log(&Event::Request {
            verdict: d.verdict.as_str(),
            kind: d.kind.as_str(),
            reason: &d.reason,
            method,
            host,
            path: clip(path.split('?').next().unwrap_or(""), 200),
            bytes,
        });
    }

    fn log_error(&self, host: &str, path: &str, error: &str) {
        self.journal.log(&Event::Error {
            host,
            path: clip(path.split('?').next().unwrap_or(""), 200),
            error: clip(error, 200),
        });
    }
}

fn server_builder() -> server::Builder {
    let mut b = server::Builder::new();
    // Answers go back as they came: in their own header case, and without a Date added.
    b.preserve_header_case(true).auto_date_header(false);
    b
}

fn text(status: StatusCode, msg: String) -> Response<ProxyBody> {
    let mut r = Response::new(full(msg));
    *r.status_mut() = status;
    r.headers_mut()
        .insert(CONTENT_TYPE, http::HeaderValue::from_static("text/plain"));
    r
}

/// The guard's own answer to a request it doesn't forward.
fn refusal(d: &Decision) -> Response<ProxyBody> {
    let msg = match d.verdict {
        Verdict::Hold => format!("held by {GUARD}: waiting for agy's own telemetry check"),
        Verdict::Block => format!("refused by {GUARD}: {}", d.reason),
        Verdict::Stop | Verdict::Forward => d.reason.clone(),
    };
    text(StatusCode::SERVICE_UNAVAILABLE, msg)
}

fn bad_gateway(dest: &Dest, error: &str) -> Response<ProxyBody> {
    text(
        StatusCode::BAD_GATEWAY,
        format!("{GUARD} couldn't reach {dest}: {error}"),
    )
}

fn boxed(r: Response<Incoming>) -> Response<ProxyBody> {
    r.map(|b| b.map_err(BoxError::from).boxed())
}

// ------------------------------------------------------------------ the proxy's own requests

/// Serves one connection on the guard's socket.
pub(crate) async fn serve_client(shared: Arc<Shared>, stream: UnixStream) {
    let cancel = shared.connection_token();
    let svc = {
        let (shared, cancel) = (shared.clone(), cancel.clone());
        service_fn(move |req| {
            let (shared, cancel) = (shared.clone(), cancel.clone());
            async move { Ok::<_, Infallible>(proxy_request(shared, req, cancel).await) }
        })
    };
    let conn = server_builder()
        .serve_connection(TokioIo::new(stream), svc)
        .with_upgrades();
    tokio::select! {
        r = conn => if let Err(e) = r { tracing::debug!(error = %e, "guard: client connection") },
        () = cancel.cancelled() => {}
    }
}

async fn proxy_request(
    shared: Arc<Shared>,
    req: Request<Incoming>,
    cancel: CancellationToken,
) -> Response<ProxyBody> {
    let method = req.method().as_str().to_owned();
    let path = req
        .uri()
        .path_and_query()
        .map_or("/", PathAndQuery::as_str)
        .to_owned();
    let host_header = req
        .headers()
        .get(HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("")
        .to_owned();
    if req.method() == Method::CONNECT {
        let dest = match req.uri().authority().map(|a| Dest::from_authority(a, None)) {
            Some(Ok(d)) => d,
            Some(Err(e)) => {
                return shared
                    .refuse_unrouted(&method, &host_header, &path, format!("CONNECT {e}"))
                    .await;
            }
            None => {
                return shared
                    .refuse_unrouted(
                        &method,
                        &host_header,
                        &path,
                        "CONNECT without a destination".into(),
                    )
                    .await;
            }
        };
        tokio::spawn(async move {
            match hyper::upgrade::on(req).await {
                Ok(up) => tunnel(shared, dest, TokioIo::new(up), cancel).await,
                Err(e) => tracing::debug!(error = %e, "guard: CONNECT"),
            }
        });
        return Response::new(empty());
    }
    let tls = match req.uri().scheme_str() {
        Some("http") => false,
        Some("https") => true,
        _ => {
            let reason = "not a request for a proxy (no http:// destination in it)".to_string();
            return shared
                .refuse_unrouted(&method, &host_header, &path, reason)
                .await;
        }
    };
    match req
        .uri()
        .authority()
        .map(|a| Dest::from_authority(a, Some(if tls { 443 } else { 80 })))
    {
        Some(Ok(dest)) => {
            let route = Arc::new(Route::new(dest, tls, false, None));
            let mismatch = route.mismatch(&req);
            handle(shared, route, req, mismatch, cancel).await
        }
        Some(Err(e)) => {
            shared
                .refuse_unrouted(&method, &host_header, &path, e)
                .await
        }
        None => {
            shared
                .refuse_unrouted(&method, &host_header, &path, "no destination in it".into())
                .await
        }
    }
}

// ------------------------------------------------------------------ tunnels

async fn tunnel<IO>(shared: Arc<Shared>, dest: Dest, mut io: IO, cancel: CancellationToken)
where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    // The first byte says what the client speaks in it: a TLS handshake starts with 0x16. The
    // whole first read is put back, not just that byte: hyper hangs on a request line that
    // turns out invalid after it had only part of it, so it should get the client's first write
    // whole (a request line that isn't HTTP is then answered 400 and the tunnel closed).
    let mut first = vec![0u8; 16 * 1024];
    let n = tokio::select! {
        r = io.read(&mut first) => r,
        () = cancel.cancelled() => return,
    };
    let n = match n {
        Ok(0) | Err(_) => return,
        Ok(n) => n,
    };
    first.truncate(n);
    let tls = first[0] == 0x16;
    let io = Prefixed::new(first, io);
    if !tls {
        let route = Arc::new(Route::new(dest, false, true, None));
        return serve_tunnel(shared, route, io, cancel).await;
    }
    let start = tokio::select! {
        r = LazyConfigAcceptor::new(rustls::server::Acceptor::default(), io) => r,
        () = cancel.cancelled() => return,
    };
    let start = match start {
        Ok(s) => s,
        Err(e) => return tls_failed(&shared, None, &e.to_string()),
    };
    let sni = start.client_hello().server_name().map(normalize_host);
    // The certificate is always for the CONNECT destination, whatever name the client gave:
    // the guard never makes one for a host it doesn't connect to.
    let problem = match sni.as_deref() {
        Some(s) if s == dest.host => None,
        Some(s) => Some(format!(
            "the TLS name {s} isn't the CONNECT destination {dest}"
        )),
        None if dest.ip().is_some() => None, // no name is sent for an address
        None => Some(format!("no TLS name (SNI) for {dest}")),
    };
    let config = match shared.ca.server_config(&dest.host) {
        Ok(c) => c,
        Err(e) => return tls_failed(&shared, sni.as_deref(), &format!("{e:#}")),
    };
    let tls = tokio::select! {
        r = start.into_stream(config) => r,
        () = cancel.cancelled() => return,
    };
    match tls {
        Ok(tls) => {
            serve_tunnel(
                shared,
                Arc::new(Route::new(dest, true, true, problem)),
                tls,
                cancel,
            )
            .await
        }
        Err(e) => tls_failed(&shared, sni.as_deref(), &e.to_string()),
    }
}

fn tls_failed(shared: &Shared, sni: Option<&str>, error: &str) {
    shared.journal.log(&Event::TlsFailed {
        sni,
        error: clip(error, 200),
    });
}

async fn serve_tunnel<IO>(shared: Arc<Shared>, route: Arc<Route>, io: IO, cancel: CancellationToken)
where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let svc = {
        let cancel = cancel.clone();
        service_fn(move |req: Request<Incoming>| {
            let (shared, route, cancel) = (shared.clone(), route.clone(), cancel.clone());
            async move {
                let mismatch = route.mismatch(&req);
                Ok::<_, Infallible>(handle(shared, route, req, mismatch, cancel).await)
            }
        })
    };
    let conn = server_builder()
        .serve_connection(TokioIo::new(io), svc)
        .with_upgrades();
    tokio::select! {
        r = conn => if let Err(e) = r { tracing::debug!(error = %e, "guard: tunnel") },
        () = cancel.cancelled() => {}
    }
}

/// Where a request goes: its destination, and (in a tunnel) the vetted addresses and the
/// connection out, reused for the tunnel's next requests.
struct Route {
    dest: Dest,
    tls: bool,
    in_tunnel: bool,
    /// Why every request in this tunnel is refused (its TLS name isn't the destination).
    problem: Option<String>,
    up: tokio::sync::Mutex<RouteUp>,
}

#[derive(Default)]
struct RouteUp {
    vetted: Option<Vetted>,
    sender: Option<SendRequest<ProxyBody>>,
}

impl Route {
    fn new(dest: Dest, tls: bool, in_tunnel: bool, problem: Option<String>) -> Self {
        Self {
            dest,
            tls,
            in_tunnel,
            problem,
            up: Default::default(),
        }
    }

    /// Why a request doesn't go where its route does, if it doesn't.
    fn mismatch<B>(&self, req: &Request<B>) -> Option<String> {
        if let Some(p) = &self.problem {
            return Some(p.clone());
        }
        let dest = &self.dest;
        if self.in_tunnel {
            if let Some(a) = req.uri().authority() {
                if !dest.matches(a.as_str()) {
                    return Some(format!(
                        "the request is for {a}, not the CONNECT destination {dest}"
                    ));
                }
            }
            if let Some(s) = req.uri().scheme_str() {
                if (s == "https") != self.tls {
                    return Some(format!("an {s} request in a tunnel that isn't"));
                }
            }
        }
        let mut hosts = req.headers().get_all(HOST).iter();
        match (hosts.next(), hosts.next()) {
            (None, _) => Some(format!("no Host header (the destination is {dest})")),
            (Some(_), Some(_)) => Some("two Host headers".into()),
            (Some(h), None) => match h.to_str() {
                Ok(h) if dest.matches(h) => None,
                Ok(h) => Some(format!(
                    "the Host header ({}) isn't the destination ({dest})",
                    clip(h, 100)
                )),
                Err(_) => Some("an unreadable Host header".into()),
            },
        }
    }

    async fn vetted(&self) -> Option<Vetted> {
        self.up.lock().await.vetted.clone()
    }

    async fn vet(&self, shared: &Shared) -> Vetted {
        let mut up = self.up.lock().await;
        if let Some(v) = &up.vetted {
            return v.clone();
        }
        let v = vet(&self.dest, &shared.testing_allow_local).await;
        up.vetted = Some(v.clone());
        v
    }

    /// The tunnel's connection out if it's still open, else a new one.
    async fn sender(
        &self,
        shared: &Shared,
        addrs: &[std::net::SocketAddr],
        cancel: &CancellationToken,
    ) -> Result<SendRequest<ProxyBody>, String> {
        let old = self.up.lock().await.sender.take();
        if let Some(mut s) = old {
            if !s.is_closed() && s.ready().await.is_ok() {
                return Ok(s);
            }
        }
        shared
            .upstream
            .connect(&self.dest, addrs, self.tls, cancel.clone())
            .await
    }

    async fn keep(&self, sender: SendRequest<ProxyBody>) {
        if self.in_tunnel {
            self.up.lock().await.sender = Some(sender);
        }
    }
}

fn wants_upgrade(h: &HeaderMap) -> bool {
    h.contains_key(UPGRADE)
        && h.get_all(CONNECTION)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .any(|v| {
                v.split(',')
                    .any(|t| t.trim().eq_ignore_ascii_case("upgrade"))
            })
}

// ------------------------------------------------------------------ one request

async fn handle(
    shared: Arc<Shared>,
    route: Arc<Route>,
    mut req: Request<Incoming>,
    mismatch: Option<String>,
    cancel: CancellationToken,
) -> Response<ProxyBody> {
    let client_upgrade: Option<OnUpgrade> =
        wants_upgrade(req.headers()).then(|| hyper::upgrade::on(&mut req));
    let (mut parts, body) = req.into_parts();
    let method = parts.method.as_str().to_owned();
    let host = route.dest.host.clone();
    let path = parts
        .uri
        .path_and_query()
        .map_or("/", PathAndQuery::as_str)
        .to_owned();
    let mut bytes = declared_len(&parts.headers).unwrap_or(0);

    // The body, only if the decision needs it: read to the cap, decoded on a copy.
    let needs = mismatch.is_none() && shared.state().needs_body(&host, &path);
    let mut body = Some(body);
    let mut raw: Option<Bytes> = None;
    let mut content: Option<Bytes> = None;
    if needs {
        if let Some(b) = body.take() {
            if let Capped::Whole(b) = read_capped(b).await {
                bytes = b.len() as u64;
                content = decoded(&parts.headers, &b).ok();
                raw = Some(b);
            }
        }
    }
    let policy_body = match &content {
        Some(c) => Body::Read(c),
        None if needs || has_body(&parts.headers) => Body::Unread,
        None => Body::None,
    };

    // Decide. A forward needs the destination vetted first (resolved once, refused if local);
    // that takes a moment, so it's decided again after, with the state as it is then, and only
    // that last decision counts.
    let mut vetted = route.vetted().await;
    let d = loop {
        {
            let mut st = shared.state();
            let mut d = match &mismatch {
                Some(why) if st.violation().is_none() => Decision::block(why.clone(), Kind::Other),
                _ => st.evaluate(&method, &host, &path, policy_body),
            };
            if let (true, Some(Vetted::Local(ip))) = (d.is_forward(), &vetted) {
                d = Decision::block(Vetted::local_reason(&host, *ip), Kind::Local);
            }
            if !d.is_forward() || vetted.is_some() {
                st.count(&d);
                shared.publish(&st);
                shared.log_request(&d, &method, &host, &path, bytes);
                if !d.is_forward() {
                    shared.journal.save(st.summary());
                }
                break d;
            }
        }
        vetted = Some(route.vet(&shared).await);
    };
    shared.journal.sync().await;
    if !d.is_forward() {
        return refusal(&d);
    }
    let addrs = match vetted {
        Some(Vetted::Public(a)) => a,
        Some(Vetted::Unresolvable(e)) => {
            shared.log_error(&host, &path, &e);
            shared.journal.sync().await;
            return bad_gateway(&route.dest, &e);
        }
        // The loop above never forwards these; refused all the same, should that change.
        Some(Vetted::Local(_)) | None => {
            return refusal(&Decision::block(
                "the destination wasn't checked",
                Kind::Other,
            ));
        }
    };

    // Forward it as it came. Only the request line's target is origin-form, as it is in a
    // tunnel; a proxy request's Proxy-* headers were for the guard.
    parts.uri =
        Uri::from_maybe_shared(Bytes::from(path.clone())).unwrap_or_else(|_| Uri::from_static("/"));
    if !route.in_tunnel {
        parts.headers.remove("proxy-connection");
        parts.headers.remove("proxy-authorization");
    }
    let out_body = match (raw, body) {
        (Some(b), _) => full(b),
        (None, Some(b)) => b.map_err(BoxError::from).boxed(),
        (None, None) => empty(),
    };
    let mut sender = match route.sender(&shared, &addrs, &cancel).await {
        Ok(s) => s,
        Err(e) => {
            shared.log_error(&host, &path, &e);
            shared.journal.sync().await;
            return bad_gateway(&route.dest, &e);
        }
    };
    let mut resp = match sender
        .send_request(Request::from_parts(parts, out_body))
        .await
    {
        Ok(r) => r,
        Err(e) => {
            let e = e.to_string();
            shared.log_error(&host, &path, &e);
            shared.journal.sync().await;
            return bad_gateway(&route.dest, &e);
        }
    };
    if resp.status() == StatusCode::SWITCHING_PROTOCOLS {
        // The connection out is the upgraded stream now: not kept for another request.
        if let Some(client) = client_upgrade {
            let server = hyper::upgrade::on(&mut resp);
            tokio::spawn(splice(client, server, cancel));
        }
        return boxed(resp);
    }
    route.keep(sender).await;
    if resp.status() != StatusCode::OK || !shared.state().watches_response(&host, &path) {
        return boxed(resp);
    }
    watched_answer(&shared, &route.dest, &path, resp).await
}

/// agy's own telemetry check: its answer is read before agy gets it.
async fn watched_answer(
    shared: &Shared,
    dest: &Dest,
    path: &str,
    resp: Response<Incoming>,
) -> Response<ProxyBody> {
    let host = dest.host.as_str();
    let (parts, body) = resp.into_parts();
    let (raw, content) = match read_capped(body).await {
        Capped::Whole(b) => {
            let c = decoded(&parts.headers, &b).ok();
            (Some(b), c)
        }
        Capped::TooLarge => (None, None),
        Capped::Failed(e) => {
            // Not an answer about the setting: the gate stays as it is.
            shared.log_error(host, path, &e);
            shared.journal.sync().await;
            return bad_gateway(dest, &e);
        }
    };
    let violation = {
        let mut st = shared.state();
        let before = st.summary();
        let v = st.saw_response(host, path, 200, content.as_deref(), now());
        shared.publish(&st);
        if let Some(v) = &v {
            shared.journal.log(&Event::Violation { reason: v });
        } else if (st.telemetry_ok(), st.telemetry_on())
            != (before.telemetry_ok, before.telemetry_on)
        {
            if st.telemetry_ok() {
                shared.journal.log(&Event::TelemetryOff {
                    detail: "agy's own fetchUserInfo: telemetry is off",
                });
            } else if st.telemetry_on() {
                shared.journal.log(&Event::TelemetryOn {
                    detail: "agy's own fetchUserInfo: telemetry is on; switch it off in /config (sign-in terminal)",
                });
            }
        }
        if st.summary() != before {
            shared.journal.save(st.summary());
        }
        v
    };
    shared.journal.sync().await;
    if let Some(v) = violation {
        // Nothing more goes through; the server stops the session.
        shared.cut_connections();
        return refusal(&Decision::block(
            format!("session stopped: {v}"),
            Kind::Telemetry,
        ));
    }
    match raw {
        Some(b) => Response::from_parts(parts, full(b)),
        // The sign-in terminal, with an answer too large to read: the gate stays shut.
        None => refusal(&Decision::block(
            "agy's telemetry check: its answer is too large to read",
            Kind::Telemetry,
        )),
    }
}

/// An upgraded connection (a WebSocket): bytes both ways until either side closes.
async fn splice(client: OnUpgrade, server: OnUpgrade, cancel: CancellationToken) {
    let (client, server) = match tokio::try_join!(client, server) {
        Ok(x) => x,
        Err(e) => return tracing::debug!(error = %e, "guard: upgrade"),
    };
    let (mut a, mut b) = (TokioIo::new(client), TokioIo::new(server));
    tokio::select! {
        r = tokio::io::copy_bidirectional(&mut a, &mut b) => if let Err(e) = r { tracing::debug!(error = %e, "guard: upgraded connection") },
        () = cancel.cancelled() => {}
    }
}
