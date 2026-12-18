//! Keeping the browser away from this computer and the local network.
//!
//! With "Block this computer and the local network" on, Chromium sends every request through
//! [`GuardProxy`], a forward proxy inside the server on `127.0.0.1:<random port>`
//! (`--proxy-server`, with `--proxy-bypass-list=<-loopback>` so that loopback goes through it
//! too). For each request the proxy resolves the name itself, refuses it unless every address
//! is public ([`is_public`], and not one of this computer's own), and then connects to the
//! address it vetted, so a name can't resolve differently between the check and the
//! connection. A name that doesn't resolve is refused. Plain HTTP and CONNECT are both
//! handled, so redirects, WebSockets, service workers and every other request Chromium makes
//! pass the same check. (The Python server filtered with a Playwright route, which saw none of
//! those and let names it couldn't resolve through.)
//!
//! QUIC is off and WebRTC may only use the proxy, so nothing goes around it over UDP.

use std::convert::Infallible;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

type Body = BoxBody<Bytes, hyper::Error>;

/// Whether an address is on the public internet: not loopback, private, link-local, CGNAT,
/// unique-local, multicast, unspecified, documentation or otherwise reserved, also when an
/// IPv4 address hides inside an IPv6 one (mapped, compatible, NAT64, 6to4).
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => is_public_v6(v6),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    let reserved = a == 0                               // "this network"
        || a == 10                                       // private
        || a == 127                                      // loopback
        || (a == 100 && (64..128).contains(&b))          // CGNAT
        || (a == 169 && b == 254)                        // link-local
        || (a == 172 && (16..32).contains(&b))           // private
        || (a == 192 && b == 0 && c == 0)                // IETF protocol assignments
        || (a == 192 && b == 0 && c == 2)                // documentation
        || (a == 192 && b == 88 && c == 99)              // 6to4 relay
        || (a == 192 && b == 168)                        // private
        || (a == 198 && (b == 18 || b == 19))            // benchmarking
        || (a == 198 && b == 51 && c == 100)             // documentation
        || (a == 203 && b == 0 && c == 113)              // documentation
        || a >= 224; // multicast, reserved, broadcast
    !reserved
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_v4(v4);
    }
    // ::a.b.c.d (deprecated "compatible") and :: and ::1.
    if s[..6] == [0; 6] {
        return s[6] != 0
            && is_public_v4(Ipv4Addr::new(
                (s[6] >> 8) as u8,
                s[6] as u8,
                (s[7] >> 8) as u8,
                s[7] as u8,
            ));
    }
    // NAT64: 64:ff9b::a.b.c.d is that IPv4 address.
    if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        return is_public_v4(Ipv4Addr::new(
            (s[6] >> 8) as u8,
            s[6] as u8,
            (s[7] >> 8) as u8,
            s[7] as u8,
        ));
    }
    // 6to4: 2002:AABB:CCDD::/48 carries the IPv4 address AA.BB.CC.DD.
    if s[0] == 0x2002 {
        return is_public_v4(Ipv4Addr::new(
            (s[1] >> 8) as u8,
            s[1] as u8,
            (s[2] >> 8) as u8,
            s[2] as u8,
        ));
    }
    // Only global unicast (2000::/3), less what is reserved inside it.
    if s[0] & 0xe000 != 0x2000 {
        return false; // ULA fc00::/7, link-local fe80::/10, multicast ff00::/8, 64:ff9b:1::/48, 100::/64, ...
    }
    let reserved = s[0] == 0x2001 && s[1] < 0x0200  // IETF protocol assignments, Teredo
        || (s[0] == 0x2001 && s[1] == 0x0db8)       // documentation
        || (s[0] == 0x3fff && s[1] < 0x1000); // documentation
    !reserved
}

/// Why a request was refused.
#[derive(Debug, Clone, PartialEq)]
pub struct Refused(pub String);

/// The check itself, shared by the proxy and by `browser_navigate`, which refuses an address
/// before opening it so that the model gets a clear error.
#[derive(Default)]
pub struct Guard {
    own: Mutex<Option<(Instant, Vec<IpAddr>)>>,
    #[cfg(test)]
    allowed_for_tests: Mutex<Vec<SocketAddr>>,
}

impl Guard {
    pub fn new() -> Self {
        Self::default()
    }

    /// Lets one test server through. Exists only in test builds.
    #[cfg(test)]
    pub fn test_only_allow(&self, addr: SocketAddr) {
        self.allowed_for_tests.lock().unwrap().push(addr);
    }

    /// The addresses of this computer's own interfaces (public ones too: a service listening
    /// on all addresses is reachable through them). Read again every few seconds.
    fn own_addresses(&self) -> Vec<IpAddr> {
        let mut own = self.own.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((at, addrs)) = own.as_ref() {
            if at.elapsed() < Duration::from_secs(5) {
                return addrs.clone();
            }
        }
        let addrs: Vec<IpAddr> = nix::ifaddrs::getifaddrs()
            .map(|it| {
                it.filter_map(|i| {
                    let a = i.address?;
                    a.as_sockaddr_in()
                        .map(|s| IpAddr::V4(s.ip()))
                        .or_else(|| a.as_sockaddr_in6().map(|s| IpAddr::V6(s.ip())))
                })
                .collect()
            })
            .unwrap_or_default();
        *own = Some((Instant::now(), addrs.clone()));
        addrs
    }

    fn allowed(&self, ip: IpAddr) -> bool {
        is_public(ip) && !self.own_addresses().contains(&ip)
    }

    /// The addresses to connect to for `host:port`, or why not.
    pub async fn vet(&self, host: &str, port: u16) -> Result<Vec<SocketAddr>, Refused> {
        let host = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .trim_end_matches('.')
            .to_ascii_lowercase();
        let local = |what: &str| Refused(format!("{what} is this computer or the local network"));
        #[cfg(test)]
        if let Ok(ip) = host.parse::<IpAddr>() {
            let addr = SocketAddr::new(ip, port);
            if self.allowed_for_tests.lock().unwrap().contains(&addr) {
                return Ok(vec![addr]);
            }
        }
        let local_name = [".localhost", ".local", ".internal", ".lan", ".home.arpa"]
            .iter()
            .any(|s| host.ends_with(s));
        if host.is_empty() || host == "localhost" || local_name {
            return Err(local(&host));
        }
        if let Ok(ip) = host.parse::<IpAddr>() {
            return if self.allowed(ip) {
                Ok(vec![SocketAddr::new(ip, port)])
            } else {
                Err(local(&host))
            };
        }
        let addrs: Vec<SocketAddr> = match tokio::net::lookup_host((host.as_str(), port)).await {
            Ok(a) => a.collect(),
            Err(_) => vec![],
        };
        if addrs.is_empty() {
            return Err(Refused(format!("{host} doesn't resolve")));
        }
        if let Some(bad) = addrs.iter().find(|a| !self.allowed(a.ip())) {
            return Err(local(&format!("{host} ({})", bad.ip())));
        }
        Ok(addrs)
    }
}

/// An upstream proxy (the browser's "Proxy" setting), which vetted requests go through.
#[derive(Debug, Clone)]
pub struct Upstream {
    pub host: String,
    pub port: u16,
}

impl Upstream {
    /// `http://host:port`; with blocking on, only HTTP proxies can be chained.
    pub fn parse(proxy: &str) -> Result<Self, String> {
        let rest = proxy.trim().strip_prefix("http://").ok_or_else(|| {
            "with 'Block this computer and the local network' on, the proxy must be an http:// proxy".to_string()
        })?;
        let hostport = rest.trim_end_matches('/');
        let (host, port) = match hostport.rsplit_once(':') {
            Some((h, p)) if !h.ends_with(']') || h.starts_with('[') => (
                h.to_string(),
                p.parse::<u16>()
                    .map_err(|_| format!("{proxy} has no valid port"))?,
            ),
            _ => (hostport.to_string(), 80),
        };
        Ok(Self {
            host: host
                .trim_start_matches('[')
                .trim_end_matches(']')
                .to_string(),
            port,
        })
    }
}

/// The filtering proxy. Stops when dropped.
pub struct GuardProxy {
    addr: SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for GuardProxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl GuardProxy {
    pub async fn start(guard: Arc<Guard>, upstream: Option<Upstream>) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let addr = listener.local_addr()?;
        let upstream = Arc::new(upstream);
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    continue;
                };
                let (guard, upstream) = (guard.clone(), upstream.clone());
                tokio::spawn(async move {
                    let service = hyper::service::service_fn(move |req| {
                        let (guard, upstream) = (guard.clone(), upstream.clone());
                        async move {
                            Ok::<_, Infallible>(
                                handle(req, &guard, upstream.as_ref().as_ref()).await,
                            )
                        }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .with_upgrades()
                        .await;
                });
            }
        });
        Ok(Self { addr, task })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
}

fn text(status: StatusCode, body: String) -> Response<Body> {
    let mut r = Response::new(
        Full::new(Bytes::from(body))
            .map_err(|never| match never {})
            .boxed(),
    );
    *r.status_mut() = status;
    r.headers_mut().insert(
        hyper::header::CONTENT_TYPE,
        "text/plain; charset=utf-8".parse().expect("valid header"),
    );
    r.headers_mut()
        .insert("x-jardin-guard", "refused".parse().expect("valid header"));
    r
}

fn refused(host: &str, why: &Refused) -> Response<Body> {
    tracing::info!(target: "jardin_tools::browser", "guard refused {host}: {}", why.0);
    text(
        StatusCode::FORBIDDEN,
        format!(
            "Blocked: {}. This browser may not reach this computer or the local network \
             (Settings › Tools › Browser: \"Block this computer and the local network\").\n",
            why.0
        ),
    )
}

/// Connects to the first vetted address that answers, or through the upstream proxy.
async fn connect(addrs: &[SocketAddr], via: Option<&Upstream>) -> std::io::Result<TcpStream> {
    if let Some(up) = via {
        return TcpStream::connect((up.host.as_str(), up.port)).await;
    }
    let mut last = std::io::Error::other("no address");
    for a in addrs {
        match tokio::time::timeout(Duration::from_secs(15), TcpStream::connect(a)).await {
            Ok(Ok(s)) => return Ok(s),
            Ok(Err(e)) => last = e,
            Err(_) => {
                last = std::io::Error::new(std::io::ErrorKind::TimedOut, "connecting timed out")
            }
        }
    }
    Err(last)
}

/// Asks the upstream proxy for a tunnel to `host:port`.
async fn upstream_tunnel(stream: &mut TcpStream, host: &str, port: u16) -> std::io::Result<()> {
    let target = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    stream
        .write_all(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n").as_bytes())
        .await?;
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 16384 || stream.read(&mut byte).await? == 0 {
            return Err(std::io::Error::other("the upstream proxy didn't answer"));
        }
        head.push(byte[0]);
    }
    let line = String::from_utf8_lossy(&head);
    if line.split_whitespace().nth(1) != Some("200") {
        return Err(std::io::Error::other(format!(
            "the upstream proxy said {}",
            line.lines().next().unwrap_or("")
        )));
    }
    Ok(())
}

const HOP_BY_HOP: &[&str] = &[
    "connection",
    "proxy-connection",
    "keep-alive",
    "proxy-authorization",
    "proxy-authenticate",
    "te",
    "trailer",
    "upgrade",
];

async fn handle(
    req: Request<Incoming>,
    guard: &Guard,
    upstream: Option<&Upstream>,
) -> Response<Body> {
    if req.method() == Method::CONNECT {
        let Some(auth) = req.uri().authority().cloned() else {
            return text(StatusCode::BAD_REQUEST, "CONNECT needs host:port\n".into());
        };
        let (host, port) = (auth.host().to_string(), auth.port_u16().unwrap_or(443));
        let addrs = match guard.vet(&host, port).await {
            Ok(a) => a,
            Err(why) => return refused(&host, &why),
        };
        let mut remote = match connect(&addrs, upstream).await {
            Ok(s) => s,
            Err(e) => {
                return text(
                    StatusCode::BAD_GATEWAY,
                    format!("couldn't connect to {host}: {e}\n"),
                );
            }
        };
        if upstream.is_some() {
            let bare = host
                .trim_start_matches('[')
                .trim_end_matches(']')
                .to_string();
            if let Err(e) = upstream_tunnel(&mut remote, &bare, port).await {
                return text(StatusCode::BAD_GATEWAY, format!("{e}\n"));
            }
        }
        tokio::spawn(async move {
            if let Ok(up) = hyper::upgrade::on(req).await {
                let mut client = TokioIo::new(up);
                let _ = tokio::io::copy_bidirectional(&mut client, &mut remote).await;
            }
        });
        return Response::new(
            Full::new(Bytes::new())
                .map_err(|never| match never {})
                .boxed(),
        );
    }

    // A plain HTTP request in absolute form: http://host[:port]/path.
    let uri = req.uri().clone();
    if uri.scheme_str() != Some("http") {
        return text(
            StatusCode::BAD_REQUEST,
            "only http:// requests and CONNECT tunnels go through this proxy\n".into(),
        );
    }
    let Some(auth) = uri.authority().cloned() else {
        return text(StatusCode::BAD_REQUEST, "the request has no host\n".into());
    };
    let (host, port) = (auth.host().to_string(), auth.port_u16().unwrap_or(80));
    let addrs = match guard.vet(&host, port).await {
        Ok(a) => a,
        Err(why) => return refused(&host, &why),
    };
    let stream = match connect(&addrs, upstream).await {
        Ok(s) => s,
        Err(e) => {
            return text(
                StatusCode::BAD_GATEWAY,
                format!("couldn't connect to {host}: {e}\n"),
            );
        }
    };
    let (mut sender, conn) = match hyper::client::conn::http1::handshake(TokioIo::new(stream)).await
    {
        Ok(x) => x,
        Err(e) => return text(StatusCode::BAD_GATEWAY, format!("{e}\n")),
    };
    tokio::spawn(conn);
    let (mut parts, body) = req.into_parts();
    if upstream.is_none() {
        // To the origin: origin-form, as a server expects it.
        parts.uri = uri
            .path_and_query()
            .map(|p| p.as_str())
            .unwrap_or("/")
            .parse()
            .unwrap_or_default();
    }
    for h in HOP_BY_HOP {
        parts.headers.remove(*h);
    }
    match sender.send_request(Request::from_parts(parts, body)).await {
        Ok(resp) => {
            let (mut parts, body) = resp.into_parts();
            for h in HOP_BY_HOP {
                parts.headers.remove(*h);
            }
            Response::from_parts(parts, body.boxed())
        }
        Err(e) => text(StatusCode::BAD_GATEWAY, format!("{e}\n")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_and_not() {
        for ip in [
            "8.8.8.8",
            "1.1.1.1",
            "2606:4700:4700::1111",
            "::ffff:8.8.8.8",
            "64:ff9b::808:808",
        ] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "127.0.0.1",
            "127.9.9.9",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "100.127.255.255",
            "0.0.0.0",
            "0.1.2.3",
            "224.0.0.1",
            "239.1.1.1",
            "255.255.255.255",
            "240.0.0.1",
            "192.0.2.1",
            "198.18.0.1",
            "198.51.100.1",
            "203.0.113.1",
            "::",
            "::1",
            "fe80::1",
            "fc00::1",
            "fd12:3456::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::127.0.0.1",
            "64:ff9b::7f00:1",
            "2002:7f00:1::1",
            "2002:c0a8:101::1",
            "2001:db8::1",
            "2001::1",
            "fec0::1",
            "100::1",
            "64:ff9b:1::1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[tokio::test]
    async fn names_are_vetted() {
        let g = Guard::new();
        for host in [
            "localhost",
            "LOCALHOST.",
            "x.localhost",
            "printer.local",
            "db.internal",
            "nas.lan",
            "r.home.arpa",
            "",
        ] {
            assert!(g.vet(host, 80).await.is_err(), "{host}");
        }
        for host in ["127.0.0.1", "[::1]", "10.0.0.1", "2130706433", "0x7f.1"] {
            assert!(g.vet(host, 80).await.is_err(), "{host}");
        }
        let e = g.vet("does-not-exist.invalid", 80).await.unwrap_err();
        assert!(e.0.contains("doesn't resolve"), "{e:?}");
        assert_eq!(
            g.vet("8.8.8.8", 53).await.unwrap(),
            vec!["8.8.8.8:53".parse().unwrap()]
        );
        // This computer's own addresses are refused, whatever they are.
        if let Some(own) = g.own_addresses().into_iter().find(|ip| is_public(*ip)) {
            assert!(g.vet(&own.to_string(), 80).await.is_err());
        }
    }

    #[test]
    fn upstreams() {
        let u = Upstream::parse("http://proxy.example:3128").unwrap();
        assert_eq!((u.host.as_str(), u.port), ("proxy.example", 3128));
        assert_eq!(Upstream::parse("http://p/").unwrap().port, 80);
        assert!(Upstream::parse("socks5://p:1080").is_err());
    }
}
