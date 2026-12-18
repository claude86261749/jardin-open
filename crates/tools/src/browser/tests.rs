//! The guard proxy on its own, and the browser for real when Chromium can start here
//! (otherwise those tests say SKIPPED).
//!
//! Two local test servers: `allowed` (let through with the guard's test-only hook, standing in
//! for a public site) and `secret` (this computer's own service, which must never be reached
//! while blocking is on: it counts every connection).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::Browser;
use super::guard::{Guard, GuardProxy};
use crate::testutil::{args, ctx, settings};
use crate::toolset::{ToolCtx, Toolset};

const SPEC: &str = include_str!("toolset.json");

/// A tiny HTTP server: `route(path)` gives the status line, extra headers and body.
async fn serve(
    route: fn(&str, SocketAddr) -> (String, String, String),
    other: Option<SocketAddr>,
) -> (SocketAddr, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            h.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut b = [0u8; 1024];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&buf).to_string();
                let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                let (status, headers, body) = route(&path, other.unwrap_or(addr));
                let resp = format!(
                    "HTTP/1.1 {status}\r\n{headers}Content-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });
    (addr, hits)
}

fn secret_route(_: &str, _: SocketAddr) -> (String, String, String) {
    (
        "200 OK".into(),
        String::new(),
        "<html><body>SECRET of this computer</body></html>".into(),
    )
}

fn allowed_route(path: &str, secret: SocketAddr) -> (String, String, String) {
    match path {
        "/redirect" => ("302 Found".into(), format!("Location: http://{secret}/\r\n"), String::new()),
        "/ws" => (
            "200 OK".into(),
            String::new(),
            format!(
                "<html><head><title>ws:waiting</title></head><body><script>
                 const w = new WebSocket('ws://{secret}/socket');
                 w.onopen = () => document.title = 'ws:open';
                 w.onerror = () => document.title = 'ws:error';
                 w.onclose = () => {{ if (document.title !== 'ws:open') document.title = 'ws:closed'; }};
                 </script>socket test</body></html>"
            ),
        ),
        "/fetch" => (
            "200 OK".into(),
            String::new(),
            format!(
                "<html><head><title>fetch:waiting</title></head><body><script>
                 fetch('http://{secret}/').then(r => r.text()).then(t => document.title = 'fetch:' + t.slice(0, 20),
                   () => document.title = 'fetch:failed');
                 </script>fetch test</body></html>"
            ),
        ),
        _ => (
            "200 OK".into(),
            String::new(),
            "<html><head><title>Test page</title></head><body>
             <h1>Hello</h1>
             <input id=q placeholder='Query'>
             <button onclick=\"document.getElementById('out').textContent = 'Searched for ' + document.getElementById('q').value\">Search</button>
             <label><input type=checkbox id=c> Agree</label>
             <select id=s><option>One</option><option>Two</option></select>
             <p id=out>Nothing yet</p>
             </body></html>"
                .into(),
        ),
    }
}

/// Sends raw bytes to the proxy and returns what came back.
async fn through(proxy: SocketAddr, request: String) -> String {
    let mut s = TcpStream::connect(proxy).await.unwrap();
    s.write_all(request.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), s.read_to_end(&mut out)).await;
    String::from_utf8_lossy(&out).to_string()
}

#[tokio::test]
async fn the_proxy_refuses_this_computer() {
    let (secret, secret_hits) = serve(secret_route, None).await;
    let (allowed, _) = serve(allowed_route, Some(secret)).await;
    let guard = Arc::new(Guard::new());
    guard.test_only_allow(allowed);
    let proxy = GuardProxy::start(guard, None).await.unwrap();
    let p = proxy.addr();

    // Plain HTTP, as Chromium sends it to a proxy.
    let ok = through(
        p,
        format!("GET http://{allowed}/ HTTP/1.1\r\nHost: {allowed}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert!(
        ok.starts_with("HTTP/1.1 200") && ok.contains("Hello"),
        "{ok}"
    );
    let no = through(
        p,
        format!("GET http://{secret}/ HTTP/1.1\r\nHost: {secret}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert!(
        no.starts_with("HTTP/1.1 403") && no.contains("Blocked") && !no.contains("SECRET"),
        "{no}"
    );
    for host in [
        "localhost",
        "[::1]",
        "printer.local",
        "does-not-exist.invalid",
    ] {
        let port = secret.port();
        let no = through(p, format!("GET http://{host}:{port}/ HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n")).await;
        assert!(no.starts_with("HTTP/1.1 403"), "{host}: {no}");
    }
    // A tunnel (HTTPS, WebSockets).
    let no = through(
        p,
        format!("CONNECT {secret} HTTP/1.1\r\nHost: {secret}\r\n\r\n"),
    )
    .await;
    assert!(no.starts_with("HTTP/1.1 403"), "{no}");
    let mut s = TcpStream::connect(p).await.unwrap();
    s.write_all(format!("CONNECT {allowed} HTTP/1.1\r\nHost: {allowed}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut head = [0u8; 19];
    s.read_exact(&mut head).await.unwrap();
    assert!(
        String::from_utf8_lossy(&head).starts_with("HTTP/1.1 200"),
        "{}",
        String::from_utf8_lossy(&head)
    );
    s.write_all(format!("GET /redirect HTTP/1.1\r\nHost: {allowed}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut rest = Vec::new();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), s.read_to_end(&mut rest)).await;
    assert!(
        String::from_utf8_lossy(&rest).contains("302 Found"),
        "{}",
        String::from_utf8_lossy(&rest)
    );
    // Only absolute http:// requests go through.
    let no = through(
        p,
        "GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n".into(),
    )
    .await;
    assert!(no.starts_with("HTTP/1.1 400"), "{no}");
    assert_eq!(
        secret_hits.load(Ordering::SeqCst),
        0,
        "this computer's service was reached"
    );
}

/// A Chromium to test with: the one the server would find, or the one this machine has.
fn chromium() -> Option<PathBuf> {
    super::chromium::find().or_else(|| {
        let p = PathBuf::from("/opt/pw-browsers/chromium");
        p.exists().then_some(p)
    })
}

struct Rig {
    _dir: tempfile::TempDir,
    browser: Browser,
}

/// The browser, if it can start here.
async fn rig() -> Option<Rig> {
    let Some(exe) = chromium() else {
        eprintln!("SKIPPED: no Chromium here (set PLAYWRIGHT_BROWSERS_PATH or JARDIN_CHROMIUM)");
        return None;
    };
    let dir = tempfile::tempdir().unwrap();
    let browser = Browser::with_chromium(dir.path(), Some(exe));
    let c = with(json!({"step_screenshots": false}));
    match browser
        .call("browser_navigate", args(json!({"url": "about:blank"})), &c)
        .await
    {
        Ok(_) => {
            browser
                .call("browser_close", args(json!({})), &c)
                .await
                .unwrap();
            Some(Rig { _dir: dir, browser })
        }
        Err(e) => {
            eprintln!("SKIPPED: Chromium can't start here: {e}");
            None
        }
    }
}

fn with(changes: Value) -> ToolCtx {
    ctx("chat-b", settings(SPEC, changes)).0
}

#[tokio::test(flavor = "multi_thread")]
async fn blocking_holds_for_redirects_websockets_and_fetches() {
    let Some(rig) = rig().await else { return };
    let (secret, secret_hits) = serve(secret_route, None).await;
    let (allowed, _) = serve(allowed_route, Some(secret)).await;
    rig.browser.browsers().guard.test_only_allow(allowed);
    let b = &rig.browser;
    let c = with(json!({"step_screenshots": false}));

    // Straight to this computer: refused before it is opened.
    let e = b
        .call(
            "browser_navigate",
            args(json!({"url": format!("http://{secret}/")})),
            &c,
        )
        .await
        .unwrap_err();
    assert!(e.to_string().contains("net::ERR_BLOCKED_BY_CLIENT"), "{e}");
    // A public page (the allowed server) that redirects here: the proxy refuses the redirect.
    let r = b
        .call(
            "browser_navigate",
            args(json!({"url": format!("http://{allowed}/redirect")})),
            &c,
        )
        .await
        .unwrap();
    let text = r["visible_text"].as_str().unwrap_or("");
    assert!(text.contains("Blocked") && !text.contains("SECRET"), "{r}");
    assert!(r["done"].as_str().unwrap().contains("(HTTP 403)"), "{r}");
    // A WebSocket and a fetch from a public page.
    for (path, prefix) in [("ws", "ws:"), ("fetch", "fetch:")] {
        b.call(
            "browser_navigate",
            args(json!({"url": format!("http://{allowed}/{path}")})),
            &c,
        )
        .await
        .unwrap();
        let mut title = String::new();
        for _ in 0..50 {
            let r = b
                .call(
                    "browser_evaluate",
                    args(json!({"javascript": "document.title"})),
                    &c,
                )
                .await
                .unwrap();
            title = r["result"].as_str().unwrap_or("").to_string();
            if !title.ends_with("waiting") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(
            title.starts_with(prefix) && !title.contains("open") && !title.contains("SECRET"),
            "{path}: {title}"
        );
    }
    assert_eq!(
        secret_hits.load(Ordering::SeqCst),
        0,
        "this computer's service was reached"
    );
    // file:// and other schemes can't be opened at all.
    let e = b
        .call(
            "browser_navigate",
            args(json!({"url": "file:///etc/passwd"})),
            &c,
        )
        .await
        .unwrap_err();
    assert_eq!(
        e.to_string(),
        "ValueError: only http and https addresses can be opened"
    );

    // With blocking off the same service is reached (so the test above means something).
    let open = with(json!({"step_screenshots": false, "block_private": false}));
    let r = b
        .call(
            "browser_navigate",
            args(json!({"url": format!("http://{secret}/")})),
            &open,
        )
        .await
        .unwrap();
    assert!(
        r["visible_text"].as_str().unwrap().contains("SECRET"),
        "{r}"
    );
    assert!(secret_hits.load(Ordering::SeqCst) > 0);
    let st = b.status(&open.settings).unwrap();
    assert!(
        st.ok && st.detail.contains("local network NOT blocked"),
        "{}",
        st.detail
    );
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn navigate_snapshot_click_and_type() {
    let Some(rig) = rig().await else { return };
    let (allowed, _) = serve(allowed_route, None).await;
    rig.browser.browsers().guard.test_only_allow(allowed);
    let b = &rig.browser;
    let (c, files) = ctx("chat-c", settings(SPEC, json!({})));

    let r = b
        .call(
            "browser_navigate",
            args(json!({"url": format!("http://{allowed}/")})),
            &c,
        )
        .await
        .unwrap();
    assert_eq!(r["title"], "Test page", "{r}");
    assert_eq!(r["url"], format!("http://{allowed}/"));
    assert_eq!(r["scroll"], "the whole page fits on screen");
    let elements = r["elements"].as_str().unwrap();
    assert!(
        elements.contains("[1] textbox \"Query\" value=\"\""),
        "{elements}"
    );
    assert!(elements.contains("[2] button \"Search\""), "{elements}");
    assert!(
        elements.contains("[3] checkbox \"Agree\" unchecked"),
        "{elements}"
    );
    assert!(
        elements.contains("[4] select value=\"One\" options=One|Two"),
        "{elements}"
    );
    assert!(
        r["visible_text"].as_str().unwrap().contains("Nothing yet"),
        "{r}"
    );
    // A step screenshot was stored for the user.
    {
        let f = files.files.lock().unwrap();
        assert!(
            !f.is_empty() && f[0].1 == "image/jpeg" && f[0].2.starts_with(&[0xff, 0xd8]),
            "{:?}",
            f.len()
        );
    }

    let r = b
        .call(
            "browser_type",
            args(json!({"ref": 1, "text": "bubblewrap"})),
            &c,
        )
        .await
        .unwrap();
    assert_eq!(r["done"], "typed into [1]");
    assert!(
        r["elements"]
            .as_str()
            .unwrap()
            .contains("value=\"bubblewrap\""),
        "{r}"
    );
    let r = b
        .call("browser_click", args(json!({"ref": 2})), &c)
        .await
        .unwrap();
    assert_eq!(r["done"], "clicked [2]");
    assert!(
        r["visible_text"]
            .as_str()
            .unwrap()
            .contains("Searched for bubblewrap"),
        "{r}"
    );
    let r = b
        .call("browser_check", args(json!({"ref": 3})), &c)
        .await
        .unwrap();
    assert!(
        r["elements"]
            .as_str()
            .unwrap()
            .contains("[3] checkbox \"Agree\" checked"),
        "{r}"
    );
    let r = b
        .call(
            "browser_select",
            args(json!({"ref": 4, "option": "Two"})),
            &c,
        )
        .await
        .unwrap();
    assert_eq!(r["done"], "chose 'Two' in [4]");
    assert!(
        r["elements"]
            .as_str()
            .unwrap()
            .contains("[4] select value=\"Two\""),
        "{r}"
    );
    let r = b
        .call(
            "browser_type",
            args(json!({"ref": 1, "text": " more", "clear": false, "submit": true})),
            &c,
        )
        .await
        .unwrap();
    assert_eq!(r["done"], "typed into [1] and pressed Enter");
    assert!(
        r["elements"]
            .as_str()
            .unwrap()
            .contains("value=\"bubblewrap more\""),
        "{r}"
    );
    let e = b
        .call("browser_click", args(json!({"ref": 99})), &c)
        .await
        .unwrap_err();
    assert!(
        e.to_string()
            .starts_with("RuntimeError: Element [99] isn't on the page any more"),
        "{e}"
    );
    let r = b
        .call("browser_find", args(json!({"text": "searched"})), &c)
        .await
        .unwrap();
    assert!(
        r["done"]
            .as_str()
            .unwrap()
            .starts_with("found 'searched' 1 times"),
        "{r}"
    );
    let r = b.call("browser_read", args(json!({})), &c).await.unwrap();
    assert!(r["text"].as_str().unwrap().contains("Hello"), "{r}");

    // What the e2e tests check: no automation flag, no "Headless" in the user agent.
    let r = b
        .call(
            "browser_evaluate",
            args(json!({"javascript": "[navigator.webdriver, navigator.userAgent]"})),
            &c,
        )
        .await
        .unwrap();
    assert_eq!(r["result"][0], false, "{r}");
    assert!(
        !r["result"][1].as_str().unwrap().contains("Headless"),
        "{r}"
    );
    let r = b
        .call(
            "browser_evaluate",
            args(json!({"javascript": "() => document.querySelectorAll('input').length"})),
            &c,
        )
        .await
        .unwrap();
    assert_eq!(r["result"], 2);
    let e = b
        .call(
            "browser_evaluate",
            args(json!({"javascript": "nope()"})),
            &c,
        )
        .await
        .unwrap_err();
    assert!(
        e.to_string()
            .starts_with("Error: Page.evaluate: ReferenceError: nope is not defined"),
        "{e}"
    );

    // Tabs, dialogs, screenshots.
    let r = b
        .call(
            "browser_tabs",
            args(json!({"action": "new", "url": format!("http://{allowed}/")})),
            &c,
        )
        .await
        .unwrap();
    assert_eq!(r["tab"], "2 of 2", "{r}");
    let r = b.call("browser_tabs", args(json!({})), &c).await.unwrap();
    assert!(r["done"].as_str().unwrap().contains("2*: Test page"), "{r}");
    let r = b
        .call("browser_tabs", args(json!({"action": "close"})), &c)
        .await
        .unwrap();
    assert_eq!(r["done"], "closed tab 2");
    assert!(r.get("tab").is_none(), "{r}");
    b.call(
        "browser_evaluate",
        args(json!({"javascript": "setTimeout(() => alert('hi there'), 10)"})),
        &c,
    )
    .await
    .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let r = b
        .call("browser_snapshot", args(json!({})), &c)
        .await
        .unwrap();
    assert_eq!(
        r["events"],
        json!(["the page showed a alert dialog: 'hi there' (accepted)"]),
        "{r}"
    );
    let r = b
        .call("browser_screenshot", args(json!({"full_page": true})), &c)
        .await
        .unwrap();
    assert!(
        r["screenshot"]
            .as_str()
            .unwrap()
            .starts_with("shown to the user as screenshot-"),
        "{r}"
    );
    let r = b
        .call("browser_history", args(json!({"action": "back"})), &c)
        .await
        .unwrap();
    assert!(
        r["done"] == "back" || r["done"] == "back: nothing to go back to",
        "{r}"
    );
    let st = b.status(&c.settings).unwrap();
    assert!(
        st.ok && st.detail.contains("1 chat with an open browser"),
        "{}",
        st.detail
    );
    eprintln!("browser status: {}", st.detail);
    assert_eq!(
        b.call("browser_close", args(json!({})), &c).await.unwrap(),
        json!({"closed": true})
    );
    assert!(
        b.status(&c.settings)
            .unwrap()
            .detail
            .contains("not running")
    );
    b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_virtual_display_works_too() {
    if which::which("Xvfb").is_err() {
        eprintln!("SKIPPED: no Xvfb here");
        return;
    }
    let Some(rig) = rig().await else { return };
    let (allowed, _) = serve(allowed_route, None).await;
    rig.browser.browsers().guard.test_only_allow(allowed);
    let c = with(json!({"display": "virtual", "step_screenshots": false}));
    let url = format!("http://{allowed}/");
    let r = rig
        .browser
        .call("browser_navigate", args(json!({"url": url})), &c)
        .await
        .unwrap();
    assert_eq!(r["title"], "Test page", "{r}");
    let st = rig.browser.status(&c.settings).unwrap();
    assert!(st.detail.starts_with("virtual display :"), "{}", st.detail);
    let display = rig.browser.browsers().info().display.unwrap();
    let r = rig
        .browser
        .call(
            "browser_evaluate",
            args(json!({"javascript": "innerWidth"})),
            &c,
        )
        .await
        .unwrap();
    assert_eq!(r["result"], 1280, "{r}");
    rig.browser.shutdown().await;
    // Stopped with SIGTERM, Xvfb removes its socket.
    for _ in 0..30 {
        if !std::path::Path::new(&format!("/tmp/.X11-unix/X{}", &display[1..])).exists() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("the virtual display {display} is still there");
}
