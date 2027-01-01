//! The guard's proxy for real: clients talk to it over its Unix socket, trusting only its CA,
//! and it forwards to local test servers (HTTPS with a test CA, and plain HTTP). The checks
//! that ran the old addon in mitmdump (tests/test_guard.py) are here too, against this proxy.
//!
//! Nothing reaches a network: Google's names are either refused before any lookup, or mapped
//! to the test servers with `testing_allow_local`, the test-only hook that lets a name through
//! to 127.0.0.1 (without it, 127.0.0.1 is refused, see `loopback_is_refused_without_the_test_hook`).

#![allow(deprecated)] // rustls' ring provider, as the guard uses it

use std::convert::Infallible;
use std::io::Write as _;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http::header::{CONNECTION, CONTENT_ENCODING, HOST, UPGRADE};
use http::{HeaderMap, Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::client::conn::http1::SendRequest;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use jardin_guard::{Guard, GuardConfig, GuardHandle, Summary};
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, UnixStream};

const CC: &str = "daily-cloudcode-pa.googleapis.com";
const OFF: &str = r#"{"userSettings": {}, "regionCode": "ZZ"}"#;
const ON: &str = r#"{"userSettings": {"telemetryEnabled": true}, "regionCode": "ZZ"}"#;

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

async fn within<F: std::future::Future>(f: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(60), f)
        .await
        .expect("the test took too long")
}

// ------------------------------------------------------------------ the test servers

/// A request a test server got.
#[derive(Debug, Clone)]
struct Seen {
    method: String,
    host: String,
    path: String,
    body: Bytes,
    headers: HeaderMap,
}

#[derive(Default)]
struct ServerState {
    seen: Mutex<Vec<Seen>>,
    /// fetchUserInfo's answer: body and Content-Encoding.
    user_info: Mutex<(Bytes, Option<&'static str>)>,
}

/// An HTTPS server (certificate for the test names, by a test CA) and a plain HTTP one.
struct Servers {
    tls: SocketAddr,
    plain: SocketAddr,
    ca: CertificateDer<'static>,
    state: Arc<ServerState>,
}

impl Servers {
    async fn start() -> Servers {
        let ca_key = KeyPair::generate().unwrap();
        let mut ca = CertificateParams::default();
        ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca_cert = ca.self_signed(&ca_key).unwrap();
        let issuer = Issuer::new(ca, ca_key);
        let names = [CC, "tool.test", "ws.test", "aicode.googleapis.com", "www.googleapis.com"]
            .map(String::from)
            .to_vec();
        let key = KeyPair::generate().unwrap();
        let leaf = CertificateParams::new(names)
            .unwrap()
            .signed_by(&key, &issuer)
            .unwrap();
        let mut cfg = rustls::ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![leaf.der().clone()],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
            )
            .unwrap();
        cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(cfg));
        let state = Arc::new(ServerState::default());
        *state.user_info.lock().unwrap() = (Bytes::from_static(OFF.as_bytes()), None);

        let tls_l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let plain_l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let servers = Servers {
            tls: tls_l.local_addr().unwrap(),
            plain: plain_l.local_addr().unwrap(),
            ca: ca_cert.der().clone(),
            state: state.clone(),
        };
        let st = state.clone();
        tokio::spawn(async move {
            loop {
                let (s, _) = tls_l.accept().await.unwrap();
                let (acceptor, st) = (acceptor.clone(), st.clone());
                tokio::spawn(async move {
                    if let Ok(s) = acceptor.accept(s).await {
                        serve(s, st).await;
                    }
                });
            }
        });
        tokio::spawn(async move {
            loop {
                let (s, _) = plain_l.accept().await.unwrap();
                tokio::spawn(serve(s, state.clone()));
            }
        });
        servers
    }

    fn seen(&self) -> Vec<Seen> {
        self.state.seen.lock().unwrap().clone()
    }

    fn user_info(&self, body: impl Into<Bytes>, encoding: Option<&'static str>) {
        *self.state.user_info.lock().unwrap() = (body.into(), encoding);
    }
}

async fn serve<IO: AsyncRead + AsyncWrite + Unpin + Send + 'static>(io: IO, st: Arc<ServerState>) {
    let svc = service_fn(move |req| answer(req, st.clone()));
    let _ = hyper::server::conn::http1::Builder::new()
        .serve_connection(TokioIo::new(io), svc)
        .with_upgrades()
        .await;
}

async fn answer(
    mut req: Request<Incoming>,
    st: Arc<ServerState>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let path = req
        .uri()
        .path_and_query()
        .map(|p| p.to_string())
        .unwrap_or_default();
    let host = req
        .headers()
        .get(HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("")
        .to_string();
    if req.headers().contains_key(UPGRADE) {
        let on = hyper::upgrade::on(&mut req);
        tokio::spawn(async move {
            if let Ok(up) = on.await {
                let mut io = TokioIo::new(up);
                let mut buf = [0u8; 1024];
                while let Ok(n) = io.read(&mut buf).await {
                    if n == 0 || io.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            }
        });
        st.seen.lock().unwrap().push(Seen {
            method: req.method().to_string(),
            host,
            path,
            body: Bytes::new(),
            headers: req.headers().clone(),
        });
        let mut r = Response::new(Full::new(Bytes::new()));
        *r.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
        r.headers_mut()
            .insert(UPGRADE, "websocket".parse().unwrap());
        r.headers_mut()
            .insert(CONNECTION, "Upgrade".parse().unwrap());
        return Ok(r);
    }
    let (parts, body) = req.into_parts();
    let body = body
        .collect()
        .await
        .map(|c| c.to_bytes())
        .unwrap_or_default();
    st.seen.lock().unwrap().push(Seen {
        method: parts.method.to_string(),
        host: host.clone(),
        path: path.clone(),
        body: body.clone(),
        headers: parts.headers.clone(),
    });
    let mut r = match path.split('?').next().unwrap() {
        "/v1internal:fetchUserInfo" => {
            let (b, enc) = st.user_info.lock().unwrap().clone();
            let mut r = Response::new(Full::new(b));
            if let Some(e) = enc {
                r.headers_mut().insert(CONTENT_ENCODING, e.parse().unwrap());
            }
            r
        }
        "/v1internal:streamGenerateContent" => {
            Response::new(Full::new(Bytes::from_static(b"the model's reply")))
        }
        _ => Response::new(Full::new(Bytes::from(format!(
            "{} {host} {path} {}",
            parts.method,
            String::from_utf8_lossy(&body)
        )))),
    };
    r.headers_mut()
        .insert("x-test-server", "yes".parse().unwrap());
    Ok(r)
}

// ------------------------------------------------------------------ the guard and its clients

struct Session {
    guard: GuardHandle,
    dir: PathBuf,
    _tmp: tempfile::TempDir,
}

impl Session {
    async fn start(servers: &Servers, signin: bool) -> Session {
        Session::start_with(servers, signin, |_| {}).await
    }

    async fn start_with(
        servers: &Servers,
        signin: bool,
        f: impl FnOnce(&mut GuardConfig),
    ) -> Session {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("guard");
        let mut cfg = GuardConfig::new(&dir, dir.join("guard.sock"), tmp.path().join("guard-ca"));
        cfg.signin = signin;
        cfg.testing_allow_local = vec![
            (CC.into(), servers.tls),
            ("tool.test".into(), servers.tls),
            ("ws.test".into(), servers.tls),
            ("www.googleapis.com".into(), servers.tls),
            ("plain.test".into(), servers.plain),
        ];
        cfg.testing_upstream_root = Some(servers.ca.clone());
        f(&mut cfg);
        let guard = Guard::start(cfg).await.unwrap();
        Session {
            guard,
            dir,
            _tmp: tmp,
        }
    }

    fn sock(&self) -> PathBuf {
        self.guard.socket_path().to_path_buf()
    }

    fn log(&self) -> Vec<Value> {
        let text = std::fs::read_to_string(self.dir.join("guard.jsonl")).unwrap_or_default();
        text.lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn requests(&self) -> Vec<(String, String, String)> {
        self.log()
            .into_iter()
            .filter(|e| e["ev"] == "request")
            .map(|e| {
                (
                    e["path"].as_str().unwrap().into(),
                    e["verdict"].as_str().unwrap().into(),
                    e["kind"].as_str().unwrap().into(),
                )
            })
            .collect()
    }

    fn state_file(&self) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.dir.join("guard-state.json")).unwrap())
            .unwrap()
    }

    /// An HTTPS client through the guard: CONNECT `authority`, TLS trusting only the guard's CA.
    async fn https(&self, authority: &str) -> Client {
        let sni = authority
            .rsplit_once(':')
            .unwrap()
            .0
            .trim_start_matches('[')
            .trim_end_matches(']');
        self.https_as(authority, sni, guard_roots(&self.guard.ca_cert_path()))
            .await
            .unwrap()
    }

    async fn https_as(
        &self,
        authority: &str,
        sni: &str,
        cfg: rustls::ClientConfig,
    ) -> std::io::Result<Client> {
        let io = connect(&self.sock(), authority).await;
        let tls = tokio_rustls::TlsConnector::from(Arc::new(cfg));
        let s = tls
            .connect(ServerName::try_from(sni.to_string()).unwrap(), io)
            .await?;
        Ok(Client::over(s).await)
    }

    /// A plain client on the guard's socket (absolute-form requests).
    async fn plain(&self) -> Client {
        Client::over(UnixStream::connect(self.sock()).await.unwrap()).await
    }
}

fn guard_roots(ca: &Path) -> rustls::ClientConfig {
    use rustls::pki_types::pem::PemObject;
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(CertificateDer::from_pem_file(ca).unwrap())
        .unwrap();
    let mut cfg = rustls::ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    cfg
}

/// A client that takes any certificate: to send a TLS name other than the CONNECT destination.
fn any_cert() -> rustls::ClientConfig {
    #[derive(Debug)]
    struct AnyCert(Arc<CryptoProvider>);
    impl ServerCertVerifier for AnyCert {
        fn verify_server_cert(
            &self,
            _: &CertificateDer<'_>,
            _: &[CertificateDer<'_>],
            _: &ServerName<'_>,
            _: &[u8],
            _: UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            Ok(ServerCertVerified::assertion())
        }
        fn verify_tls12_signature(
            &self,
            m: &[u8],
            c: &CertificateDer<'_>,
            d: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls12_signature(
                m,
                c,
                d,
                &self.0.signature_verification_algorithms,
            )
        }
        fn verify_tls13_signature(
            &self,
            m: &[u8],
            c: &CertificateDer<'_>,
            d: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls13_signature(
                m,
                c,
                d,
                &self.0.signature_verification_algorithms,
            )
        }
        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.0.signature_verification_algorithms.supported_schemes()
        }
    }
    rustls::ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyCert(provider())))
        .with_no_client_auth()
}

/// CONNECT through the guard; the tunnel.
async fn connect(sock: &Path, authority: &str) -> TokioIo<hyper::upgrade::Upgraded> {
    let s = UnixStream::connect(sock).await.unwrap();
    let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s))
        .await
        .unwrap();
    tokio::spawn(conn.with_upgrades());
    let req = Request::connect(authority)
        .header(HOST, authority)
        .body(Full::new(Bytes::new()))
        .unwrap();
    let resp = tx.send_request(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "CONNECT {authority}");
    TokioIo::new(hyper::upgrade::on(resp).await.unwrap())
}

struct Client {
    tx: SendRequest<Full<Bytes>>,
}

/// An answer: status, headers, body.
struct Answer {
    status: u16,
    headers: HeaderMap,
    body: Bytes,
}

impl Answer {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

impl Client {
    async fn over<IO: AsyncRead + AsyncWrite + Unpin + Send + 'static>(io: IO) -> Client {
        let (tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(io))
            .await
            .unwrap();
        tokio::spawn(conn.with_upgrades());
        Client { tx }
    }

    async fn send(&mut self, req: Request<Full<Bytes>>) -> hyper::Result<Answer> {
        let resp = self.tx.send_request(req).await?;
        let (parts, body) = resp.into_parts();
        let body = body.collect().await?.to_bytes();
        Ok(Answer {
            status: parts.status.as_u16(),
            headers: parts.headers,
            body,
        })
    }

    /// `method uri` with a Host header (`host`), and a body.
    async fn req(&mut self, method: &str, uri: &str, host: &str, body: &[u8]) -> Answer {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header(HOST, host)
            .body(Full::new(Bytes::copy_from_slice(body)))
            .unwrap();
        self.send(req).await.unwrap()
    }
}

// ------------------------------------------------------------------ the old addon checks

/// test_guard.py's mitmdump run: an upload, a model request before agy's check, switching
/// telemetry on, and the agent's own tool traffic (which fails upstream: 502).
#[tokio::test]
async fn the_old_addon_checks() {
    within(async {
        let servers = Servers::start().await;
        let s = Session::start(&servers, false).await;
        let mut codes = Vec::new();
        let mut c = s.https("play.googleapis.com:443").await;
        codes.push(
            c.req("POST", "/log", "play.googleapis.com", b"x")
                .await
                .status,
        );
        let mut c = s.https(&format!("{CC}:443")).await;
        codes.push(
            c.req("POST", "/v1internal:streamGenerateContent", CC, b"{}")
                .await
                .status,
        );
        let on = br#"{"userSettings":{"telemetryEnabled":true}}"#;
        codes.push(
            c.req("POST", "/v1internal:setUserSettings", CC, on)
                .await
                .status,
        );
        // A name that doesn't resolve: forwarded by the policy, and nowhere to go.
        let mut c = s.https("nothing.invalid:443").await;
        codes.push(
            c.req("GET", "/simple/", "nothing.invalid", b"")
                .await
                .status,
        );

        // addon: upload refused, content held, telemetry-on refused (503 each)
        assert_eq!(codes[..3], [503, 503, 503]);
        // addon: the decisions are logged
        let verdicts: Vec<_> = s.requests().into_iter().map(|(_, v, _)| v).collect();
        assert_eq!(verdicts, ["block", "hold", "block", "forward"]);
        // addon: tool traffic forwarded (it can't get anywhere, so: 502)
        assert_eq!(codes[3], 502);
        assert!(
            s.log()
                .iter()
                .any(|e| e["ev"] == "error" && e["host"] == "nothing.invalid")
        );
        // addon: state file
        let st = s.state_file();
        assert!(
            st["telemetry_ok"] == false && st["violation"].is_null(),
            "{st}"
        );
        assert!(st["pid"].is_u64() && st["at"].is_f64(), "{st}");
        // and nothing reached the test server
        assert!(servers.seen().is_empty(), "{:?}", servers.seen());
        s.guard.stop().await;
    })
    .await
}

#[tokio::test]
async fn the_answers_texts_are_the_old_guards() {
    within(async {
        let servers = Servers::start().await;
        let s = Session::start(&servers, false).await;
        let mut c = s.https(&format!("{CC}:443")).await;
        let a = c
            .req("POST", "/v1internal:streamGenerateContent", CC, b"{}")
            .await;
        assert_eq!(
            a.text(),
            "held by Jardin's guard: waiting for agy's own telemetry check"
        );
        assert_eq!(a.headers["content-type"], "text/plain");
        let a = c
            .req("POST", "/v1internal:recordClientEvent", CC, b"{}")
            .await;
        assert_eq!(
            a.text(),
            "refused by Jardin's guard: recordClientEvent: reporting"
        );
        s.guard.stop().await;
    })
    .await
}

// ------------------------------------------------------------------ the real destination

#[tokio::test]
async fn loopback_is_refused_without_the_test_hook() {
    within(async {
        let servers = Servers::start().await;
        let s = Session::start(&servers, false).await;
        // With the hook, the test server on 127.0.0.1 is reached by its test name ...
        let mut c = s.https("tool.test:443").await;
        assert_eq!(c.req("GET", "/x", "tool.test", b"").await.status, 200);
        assert_eq!(servers.seen().len(), 1);

        // ... but the same server by its address, or a name for it, is out of reach.
        let port = servers.tls.port();
        for authority in [
            format!("127.0.0.1:{port}"),
            format!("[::ffff:127.0.0.1]:{port}"),
            format!("localhost:{port}"),
        ] {
            let mut c = s.https(&authority).await;
            let a = c.req("GET", "/x", &authority, b"").await;
            assert_eq!(a.status, 503, "{authority}: {}", a.text());
            assert!(
                a.text()
                    .contains("this computer and the local network are out of reach"),
                "{}",
                a.text()
            );
        }
        // And as plain proxy requests.
        let plain = servers.plain.port();
        for host in [
            format!("127.0.0.1:{plain}"),
            format!("localhost:{plain}"),
            format!("[::1]:{plain}"),
        ] {
            let a = s
                .plain()
                .await
                .req("GET", &format!("http://{host}/x"), &host, b"")
                .await;
            assert_eq!(a.status, 503, "{host}: {}", a.text());
        }
        assert_eq!(servers.seen().len(), 1, "{:?}", servers.seen());
        let local: Vec<_> = s
            .requests()
            .into_iter()
            .filter(|(_, v, k)| v == "block" && k == "local")
            .collect();
        assert_eq!(local.len(), 6, "{:?}", s.requests());
        s.guard.stop().await;
    })
    .await
}

#[tokio::test]
async fn a_host_header_other_than_the_destination_is_refused() {
    within(async {
        let servers = Servers::start().await;
        let s = Session::start(&servers, false).await;
        let mut c = s.https("tool.test:443").await;
        let a = c.req("GET", "/x", "example.com", b"").await;
        assert_eq!(a.status, 503);
        assert!(
            a.text()
                .contains("the Host header (example.com) isn't the destination (tool.test:443)"),
            "{}",
            a.text()
        );
        // A request line naming another host, in the tunnel.
        let a = c
            .req("GET", "https://example.com/x", "tool.test", b"")
            .await;
        assert_eq!(a.status, 503, "{}", a.text());
        // The same tunnel, with the right name: through.
        assert_eq!(c.req("GET", "/x", "tool.test:443", b"").await.status, 200);

        // Decided on the real destination: an upload with an innocent Host header is an upload.
        let a = s
            .plain()
            .await
            .req(
                "POST",
                "http://play.googleapis.com/log",
                "example.com",
                b"x",
            )
            .await;
        assert_eq!(a.status, 503);
        // ... and the other way round, the Host header can't send it elsewhere.
        let a = s
            .plain()
            .await
            .req("GET", "http://plain.test/x", "tool.test", b"")
            .await;
        assert_eq!(a.status, 503);
        assert_eq!(servers.seen().len(), 1, "{:?}", servers.seen());
        let kinds: Vec<_> = s
            .requests()
            .into_iter()
            .map(|(_, v, k)| format!("{v}/{k}"))
            .collect();
        assert_eq!(
            kinds,
            [
                "block/other",
                "block/other",
                "forward/tool",
                "block/other",
                "block/other"
            ]
        );
        s.guard.stop().await;
    })
    .await
}

#[tokio::test]
async fn a_tls_name_other_than_the_destination_is_refused() {
    within(async {
        let servers = Servers::start().await;
        let s = Session::start(&servers, false).await;
        let mut c = s
            .https_as("tool.test:443", "other.test", any_cert())
            .await
            .unwrap();
        let a = c.req("GET", "/x", "tool.test", b"").await;
        assert_eq!(a.status, 503);
        assert!(
            a.text()
                .contains("the TLS name other.test isn't the CONNECT destination tool.test:443"),
            "{}",
            a.text()
        );
        // The certificate is the destination's, never the name the client asked for.
        let err = s
            .https_as(
                "tool.test:443",
                "other.test",
                guard_roots(&s.guard.ca_cert_path()),
            )
            .await;
        assert!(err.is_err());
        assert!(servers.seen().is_empty());
        // The client gives up first; the guard logs it once it reads the client's alert.
        for _ in 0..100 {
            if s.log()
                .iter()
                .any(|e| e["ev"] == "tls_failed" && e["sni"] == "other.test")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            s.log()
                .iter()
                .any(|e| e["ev"] == "tls_failed" && e["sni"] == "other.test"),
            "{:?}",
            s.log()
        );
        s.guard.stop().await;
    })
    .await
}

// ------------------------------------------------------------------ agy's telemetry check

#[tokio::test]
async fn telemetry_off_opens_the_content_gate() {
    within(async {
        let servers = Servers::start().await;
        let s = Session::start(&servers, false).await;
        let mut summary = s.guard.summary();
        let mut c = s.https(&format!("{CC}:443")).await;
        assert_eq!(
            c.req(
                "POST",
                "/v1internal:streamGenerateContent?alt=sse",
                CC,
                b"{}"
            )
            .await
            .status,
            503
        );
        // agy's own check: the answer goes back to agy as it came.
        let a = c.req("POST", "/v1internal:fetchUserInfo", CC, b"{}").await;
        assert_eq!((a.status, a.text()), (200, OFF.to_string()));
        assert_eq!(a.headers["x-test-server"], "yes");
        let st = summary
            .wait_for(|s: &Summary| s.telemetry_ok)
            .await
            .unwrap()
            .clone();
        assert!(
            !st.telemetry_on && st.violation.is_none() && st.checked_at.is_some(),
            "{st:?}"
        );
        let a = c
            .req(
                "POST",
                "/v1internal:streamGenerateContent?alt=sse",
                CC,
                b"{\"hello\":1}",
            )
            .await;
        assert_eq!((a.status, a.text().as_str()), (200, "the model's reply"));
        // Forwarded unchanged: method, path with its query, Host, body.
        let seen = servers.seen();
        let last = seen.last().unwrap();
        assert_eq!(
            (
                last.method.as_str(),
                last.host.as_str(),
                last.path.as_str(),
                &last.body[..]
            ),
            (
                "POST",
                CC,
                "/v1internal:streamGenerateContent?alt=sse",
                &b"{\"hello\":1}"[..]
            )
        );
        assert!(
            s.log().iter().any(|e| e["ev"] == "telemetry_off"),
            "{:?}",
            s.log()
        );
        assert_eq!(s.state_file()["telemetry_ok"], true);
        let kinds: Vec<_> = s
            .requests()
            .into_iter()
            .map(|(_, v, k)| format!("{v}/{k}"))
            .collect();
        assert_eq!(kinds, ["hold/content", "forward/setup", "forward/content"]);
        s.guard.stop().await;
    })
    .await
}

#[tokio::test]
async fn a_compressed_answer_is_read_and_passed_on_as_it_came() {
    within(async {
        let servers = Servers::start().await;
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(OFF.as_bytes()).unwrap();
        let gz = Bytes::from(gz.finish().unwrap());
        servers.user_info(gz.clone(), Some("gzip"));
        let s = Session::start(&servers, false).await;
        let mut c = s.https(&format!("{CC}:443")).await;
        let a = c.req("POST", "/v1internal:fetchUserInfo", CC, b"{}").await;
        assert_eq!((a.status, &a.body), (200, &gz));
        assert!(s.guard.summary().borrow().telemetry_ok);
        s.guard.stop().await;
    })
    .await
}

#[tokio::test]
async fn telemetry_on_is_a_violation_and_everything_is_refused_after() {
    within(async {
        let servers = Servers::start().await;
        servers.user_info(ON, None);
        let s = Session::start(&servers, false).await;
        let mut summary = s.guard.summary();
        // A tunnel already open, with the agent's own traffic going through.
        let mut open = s.https("tool.test:443").await;
        assert_eq!(
            open.req("GET", "/before", "tool.test", b"").await.status,
            200
        );

        let mut c = s.https(&format!("{CC}:443")).await;
        let req = Request::post("/v1internal:fetchUserInfo")
            .header(HOST, CC)
            .body(Full::new(Bytes::from_static(b"{}")))
            .unwrap();
        // The connection it came on is cut with the others, so agy may see that rather than a 503.
        if let Ok(a) = c.send(req).await {
            assert_eq!(a.status, 503, "{}", a.text());
        }
        let st = summary
            .wait_for(|s: &Summary| s.violation.is_some())
            .await
            .unwrap()
            .clone();
        assert!(
            st.violation.as_deref().unwrap().contains("telemetry is on"),
            "{st:?}"
        );
        assert!(st.telemetry_on && !st.telemetry_ok);

        // The tunnel that was open is cut ...
        let req = Request::get("/after")
            .header(HOST, "tool.test")
            .body(Full::new(Bytes::new()))
            .unwrap();
        assert!(open.send(req).await.is_err());
        // ... and everything after is refused: the agent's own traffic, agy's setup calls.
        let mut c = s.https("tool.test:443").await;
        let a = c.req("GET", "/after", "tool.test", b"").await;
        assert_eq!(a.status, 503);
        assert!(
            a.text().contains("session stopped: telemetry is on"),
            "{}",
            a.text()
        );
        let mut c = s.https(&format!("{CC}:443")).await;
        assert_eq!(
            c.req("POST", "/v1internal:loadCodeAssist", CC, b"{}")
                .await
                .status,
            503
        );
        let paths: Vec<_> = servers.seen().into_iter().map(|x| x.path).collect();
        assert_eq!(paths, ["/before", "/v1internal:fetchUserInfo"]);

        assert!(
            s.log().iter().any(|e| e["ev"] == "violation"),
            "{:?}",
            s.log()
        );
        let file = s.state_file();
        assert!(
            file["violation"]
                .as_str()
                .unwrap()
                .contains("telemetry is on"),
            "{file}"
        );
        s.guard.stop().await;
    })
    .await
}

#[tokio::test]
async fn the_sign_in_terminal_waits_for_telemetry_to_be_switched_off() {
    within(async {
        let servers = Servers::start().await;
        servers.user_info(ON, None);
        let s = Session::start(&servers, true).await;
        let mut c = s.https(&format!("{CC}:443")).await;
        let a = c.req("POST", "/v1internal:fetchUserInfo", CC, b"{}").await;
        assert_eq!((a.status, a.text()), (200, ON.to_string()));
        {
            let st = s.guard.summary().borrow().clone();
            assert!(
                st.telemetry_on && !st.telemetry_ok && st.violation.is_none() && st.signin,
                "{st:?}"
            );
        }
        assert_eq!(
            c.req("POST", "/v1internal:streamGenerateContent", CC, b"{}")
                .await
                .status,
            503
        );
        // Switching it on is refused; off goes through; agy's next check opens the gate.
        let on = br#"{"userSettings":{"telemetryEnabled":true}}"#;
        assert_eq!(
            c.req("POST", "/v1internal:setUserSettings", CC, on)
                .await
                .status,
            503
        );
        let off = c
            .req(
                "POST",
                "/v1internal:setUserSettings",
                CC,
                br#"{"userSettings":{}}"#,
            )
            .await;
        assert_eq!(off.status, 200);
        assert_eq!(
            &servers.seen().last().unwrap().body[..],
            br#"{"userSettings":{}}"#
        );
        servers.user_info(OFF, None);
        assert_eq!(
            c.req("POST", "/v1internal:fetchUserInfo", CC, b"{}")
                .await
                .status,
            200
        );
        assert!(s.guard.summary().borrow().telemetry_ok);
        assert_eq!(
            c.req("POST", "/v1internal:streamGenerateContent", CC, b"{}")
                .await
                .status,
            200
        );
        let evs: Vec<_> = s
            .log()
            .into_iter()
            .map(|e| e["ev"].as_str().unwrap().to_string())
            .collect();
        assert!(
            evs.contains(&"telemetry_on".into()) && evs.contains(&"telemetry_off".into()),
            "{evs:?}"
        );
        s.guard.stop().await;
    })
    .await
}

#[tokio::test]
async fn set_user_settings_over_the_cap_is_refused() {
    within(async {
        let servers = Servers::start().await;
        let s = Session::start(&servers, false).await;
        let mut c = s.https(&format!("{CC}:443")).await;
        let mut big = br#"{"userSettings":{}, "pad": ""#.to_vec();
        big.resize(jardin_guard::BODY_CAP + 10, b'x');
        big.extend_from_slice(br#""}"#);
        let a = c.req("POST", "/v1internal:setUserSettings", CC, &big).await;
        assert_eq!(a.status, 503);
        assert!(a.text().contains("can't read it"), "{}", a.text());
        assert!(servers.seen().is_empty());
        s.guard.stop().await;
    })
    .await
}

// ------------------------------------------------------------------ other traffic

#[tokio::test]
async fn websockets_pass_through() {
    within(async {
        let servers = Servers::start().await;
        let s = Session::start(&servers, false).await;
        for tls in [true, false] {
            let mut c = if tls {
                s.https("ws.test:443").await
            } else {
                s.plain().await
            };
            let (uri, host) = if tls {
                ("/ws", "ws.test")
            } else {
                ("http://plain.test/ws", "plain.test")
            };
            let req = Request::get(uri)
                .header(HOST, host)
                .header(CONNECTION, "Upgrade")
                .header(UPGRADE, "websocket")
                .header("sec-websocket-version", "13")
                .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
                .body(Full::new(Bytes::new()))
                .unwrap();
            let resp = c.tx.send_request(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::SWITCHING_PROTOCOLS);
            let mut io = TokioIo::new(hyper::upgrade::on(resp).await.unwrap());
            for msg in [&b"hello"[..], b"and again"] {
                io.write_all(msg).await.unwrap();
                let mut buf = vec![0u8; msg.len()];
                io.read_exact(&mut buf).await.unwrap();
                assert_eq!(buf, msg);
            }
        }
        let upgrades: Vec<_> = servers
            .seen()
            .into_iter()
            .filter(|x| x.headers.contains_key(UPGRADE))
            .collect();
        assert_eq!(upgrades.len(), 2);
        s.guard.stop().await;
    })
    .await
}

#[tokio::test]
async fn plain_http_proxy_requests_and_tunnels() {
    within(async {
        let servers = Servers::start().await;
        let s = Session::start(&servers, false).await;
        let req = Request::get("http://plain.test/p?q=1")
            .header(HOST, "plain.test")
            .header("proxy-connection", "keep-alive")
            .header("x-tool", "curl")
            .body(Full::new(Bytes::new()))
            .unwrap();
        let a = s.plain().await.send(req).await.unwrap();
        assert_eq!(
            (a.status, a.text().as_str()),
            (200, "GET plain.test /p?q=1 ")
        );
        let seen = servers.seen();
        assert!(!seen[0].headers.contains_key("proxy-connection"));
        assert_eq!(seen[0].headers["x-tool"], "curl");
        // Plain HTTP inside a CONNECT tunnel.
        let mut c = Client::over(connect(&s.sock(), "plain.test:80").await).await;
        assert_eq!(c.req("GET", "/t", "plain.test", b"").await.status, 200);
        // An origin-form request is no request for a proxy.
        let a = s.plain().await.req("GET", "/", "plain.test", b"").await;
        assert_eq!(a.status, 503);
        assert_eq!(servers.seen().len(), 2);
        s.guard.stop().await;
    })
    .await
}

#[tokio::test]
async fn a_tunnel_that_is_neither_tls_nor_http_goes_nowhere() {
    within(async {
        let servers = Servers::start().await;
        let s = Session::start(&servers, false).await;
        let mut io = connect(&s.sock(), "tool.test:22").await;
        io.write_all(b"SSH-2.0-OpenSSH_9.0\r\n").await.unwrap();
        // hyper answers 400 to what isn't HTTP and closes the tunnel; nothing is relayed.
        let mut buf = Vec::new();
        io.read_to_end(&mut buf).await.unwrap();
        let answer = String::from_utf8_lossy(&buf);
        assert!(answer.starts_with("HTTP/1.1 400"), "{answer}");
        assert!(servers.seen().is_empty());
        s.guard.stop().await;
    })
    .await
}

// ------------------------------------------------------------------ the socket and the CA

#[tokio::test]
async fn the_socket_and_the_ca_files_are_private() {
    within(async {
        let servers = Servers::start().await;
        let s = Session::start(&servers, false).await;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&s.sock()), 0o600);
        let ca = s.guard.ca_cert_path();
        assert_eq!(ca.file_name().unwrap(), "ca-cert.pem");
        assert_eq!(mode(&ca), 0o644);
        assert_eq!(mode(&ca.with_file_name("ca-key.pem")), 0o600);
        assert_eq!(mode(ca.parent().unwrap()), 0o700);
        let sock = s.sock();
        s.guard.stop().await;
        assert!(!sock.exists(), "the socket is removed when the guard stops");
    })
    .await
}

#[tokio::test]
async fn the_ca_is_made_once_and_reused_and_a_stale_socket_replaced() {
    within(async {
        let servers = Servers::start().await;
        let tmp = tempfile::tempdir().unwrap();
        let ca_dir = tmp.path().join("ca");
        let start = |n: &str| {
            let dir = tmp.path().join(n);
            let mut cfg = GuardConfig::new(&dir, dir.join("guard.sock"), &ca_dir);
            cfg.testing_upstream_root = Some(servers.ca.clone());
            Guard::start(cfg)
        };
        let (a, b) = tokio::join!(start("a"), start("b"));
        let (a, b) = (a.unwrap(), b.unwrap());
        assert_eq!(a.ca_cert_path(), b.ca_cert_path());
        let pem = std::fs::read(a.ca_cert_path()).unwrap();
        a.stop().await;
        b.stop().await;
        // A socket left behind (a crash): replaced. One a guard listens on: refused.
        let dir = tmp.path().join("a");
        drop(std::os::unix::net::UnixListener::bind(dir.join("guard.sock")).unwrap());
        let a = start("a").await.unwrap();
        assert_eq!(std::fs::read(a.ca_cert_path()).unwrap(), pem);
        assert!(start("a").await.is_err());
        a.stop().await;
    })
    .await
}

/// Request smuggling: a setup call whose body is a model request, framed two ways
/// (Content-Length and Transfer-Encoding). If both went upstream, a server reading the length
/// could take the rest for a second request the guard never decided. The guard forwards one
/// framing only (hyper drops Content-Length when there's a Transfer-Encoding), and refuses a
/// Transfer-Encoding that isn't chunked.
#[tokio::test]
async fn conflicting_framing_is_never_forwarded() {
    within(async {
        let servers = Servers::start().await;
        let s = Session::start(&servers, false).await;
        let smuggled = format!("POST /v1internal:streamGenerateContent HTTP/1.1\r\nHost: {CC}\r\nContent-Length: 2\r\n\r\n{{}}");
        let raw = format!(
            "POST /v1internal:loadCodeAssist HTTP/1.1\r\nHost: {CC}\r\nContent-Length: 4\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{smuggled}\r\n0\r\n\r\n",
            smuggled.len()
        );
        for (raw, forwarded) in [
            (raw, true),
            (format!("POST /v1internal:loadCodeAssist HTTP/1.1\r\nHost: {CC}\r\nTransfer-Encoding: xchunked\r\n\r\n{smuggled}"), false),
            (format!("POST /v1internal:loadCodeAssist HTTP/1.1\r\nHost: {CC}\r\nContent-Length: 4\r\nContent-Length: 90\r\n\r\n{smuggled}"), false),
        ] {
            let io = connect(&s.sock(), &format!("{CC}:443")).await;
            let tls = tokio_rustls::TlsConnector::from(Arc::new(guard_roots(&s.guard.ca_cert_path())));
            let mut io = tls.connect(ServerName::try_from(CC).unwrap(), io).await.unwrap();
            io.write_all(raw.as_bytes()).await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = io.read(&mut buf).await.unwrap();
            let answer = String::from_utf8_lossy(&buf[..n]).into_owned();
            let status = if forwarded { "HTTP/1.1 200" } else { "HTTP/1.1 400" };
            assert!(answer.starts_with(status), "{answer}");
        }
        let seen = servers.seen();
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert_eq!(seen[0].path, "/v1internal:loadCodeAssist");
        assert!(seen[0].headers.contains_key("transfer-encoding") && !seen[0].headers.contains_key("content-length"));
        // The whole chunk went as the setup call's body, as the guard read it.
        assert_eq!(seen[0].body, smuggled.as_bytes());
        assert!(!s.requests().iter().any(|(p, ..)| p.contains("streamGenerateContent")));
        s.guard.stop().await;
    })
    .await
}

#[tokio::test]
async fn drive_requests_through_real_guard_proxy() {
    within(async {
        let servers = Servers::start().await;
        // Drive off: Drive v3 requests are refused with 503.
        let off = Session::start_with(&servers, false, |c| c.drive = false).await;
        let mut c = off.https("www.googleapis.com:443").await;
        let ans = c
            .req("GET", "/drive/v3/files?pageSize=10", "www.googleapis.com", &[])
            .await;
        assert_eq!(ans.status, StatusCode::SERVICE_UNAVAILABLE.as_u16());
        assert!(servers.seen().is_empty(), "blocked request must not reach upstream");
        off.guard.stop().await;

        // Drive on: Drive v3 allowed, traversal and non-Drive Google paths blocked.
        let on = Session::start_with(&servers, false, |c| c.drive = true).await;
        let mut c = on.https("www.googleapis.com:443").await;
        for (method, path) in [
            ("GET", "/drive/v3/files?pageSize=10"),
            ("GET", "/drive/v3/about?fields=user"),
            ("POST", "/upload/drive/v3/files?uploadType=resumable"),
        ] {
            let ans = c.req(method, path, "www.googleapis.com", &[]).await;
            assert_eq!(ans.status, StatusCode::OK.as_u16(), "{method} {path}: {}", ans.text());
        }
        for bad in [
            "/drive/v3/files/../permissions",
            "/gmail/v1/users/me/messages",
        ] {
            let ans = c.req("GET", bad, "www.googleapis.com", &[]).await;
            assert_eq!(ans.status, StatusCode::SERVICE_UNAVAILABLE.as_u16(), "{bad}: {}", ans.text());
        }
        assert_eq!(servers.seen().len(), 3);
        on.guard.stop().await;
    })
    .await
}
