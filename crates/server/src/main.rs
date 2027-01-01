//! `jardin`: the server. Everything on this computer: chats, tools, the GitHub connection and
//! code sessions, the web UI on http://127.0.0.1:8787, and the Firefox extension's connection.
//!
//! ```text
//! jardin [--port N] [--host ADDR]      (PORT also sets the port)
//! ```
//!
//! It prints a sign-in link when it starts (and writes it to `<data>/signin-url`, readable by
//! you only): open it once in your browser to sign that browser in.

mod auth;
mod term_ws;
mod web;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use axum::Router;
use jardin_core::events::UiHub;
use jardin_core::functions::FunctionHost;
use jardin_core::paths::Paths;
use jardin_provenance::IntentMinter;
use serde_json::Value;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // The process's one minter of human input, before anything else runs: it goes to the
    // terminal WebSocket and nowhere else.
    let minter =
        IntentMinter::take().context("the input minter was taken before the server started")?;

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let (host, port) = args()?;
    let paths = Paths::from_env();
    std::fs::create_dir_all(&paths.data)
        .with_context(|| format!("making {}", paths.data.display()))?;
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&paths.data, std::fs::Permissions::from_mode(0o700))?;
    }
    let db = jardin_store::Db::open(&paths.data.join("state.db"))?;
    let keys = auth::Keys::load(&paths.data)?;
    let ui = UiHub::new();
    let bridge = jardin_bridge::Bridge::new();

    // The chat side's file store and runner settings come first: the tools need them, and the
    // chat side needs the tools.
    let files = jardin_chat::file_sink(db.clone(), &paths)?;
    let config = jardin_chat::runner_config(db.clone(), &paths)?;
    let tools = jardin_tools::Tools::new(&paths, files)?;
    tools.connect(ui.clone(), config.clone());
    let chat = jardin_chat::ChatApp::new(
        db.clone(),
        paths.clone(),
        ui.clone(),
        bridge.clone(),
        tools.clone() as Arc<dyn FunctionHost>,
    )?;

    let github = jardin_github::Github::new(db.clone(), ui.clone())?;
    let repos: Arc<dyn jardin_code::repos::Repos> =
        Arc::new(jardin_code::repos::GithubRepos::new(github.clone()));
    let mut code_opts = jardin_code::CodeOptions::from_env(&paths.data);
    if std::env::var_os("JARDIN_PI_LIVE_EXT").is_none() {
        code_opts.pi_live_ext = repo_path("agents/pi_live.ts");
    }
    if std::env::var_os("JARDIN_PI_GOOGLE_EXT").is_none() {
        code_opts.pi_google_ext = repo_path("agents/pi_google.ts");
    }
    if std::env::var_os("JARDIN_PI_SESSIONS_EXT").is_none() {
        code_opts.pi_sessions_ext = repo_path("agents/pi_sessions.ts");
    }
    if std::env::var_os("JARDIN_PI_EXA_EXT").is_none() {
        code_opts.pi_exa_ext = repo_path("agents/pi_exa.ts");
    }
    if std::env::var_os("JARDIN_PI_BACKGROUND_EXT").is_none() {
        code_opts.pi_background_ext = repo_path("agents/pi_background.ts");
    }
    if std::env::var_os("JARDIN_AGY_MCP").is_none() {
        code_opts.agy_mcp = repo_path("agents/agy_jardin_mcp.py");
    }
    let code = jardin_code::Code::new(
        db.clone(),
        ui.clone(),
        config.clone(),
        repos,
        code_opts,
    )?;
    code.link_github(github.clone());
    // Google sign-ins (Settings › Accounts › Google): access tokens for you, and for pi sessions
    // with Drive or Colab on, through their own token sockets.
    let google = jardin_google::Google::with_endpoints(db.clone(), ui.clone(), google_endpoints())?;
    code.link_google(google.clone());

    let colab_url = std::env::var("JARDIN_COLAB_URL")
        .or_else(|_| std::env::var("AS_PLUGIN_COLAB_URL"))
        .unwrap_or_else(|_| jardin_colab::DEFAULT_URL.to_string());
    let window = {
        let chat = chat.clone();
        Arc::new(move || chat.window_id()) as jardin_colab::WindowFn
    };
    let colab = jardin_colab::Colab::new(
        db.clone(),
        config.clone(),
        ui.clone(),
        Arc::new(bridge.clone()),
        window,
        colab_url,
    );

    let ui_dir = std::env::var_os("JARDIN_UI")
        .map(PathBuf::from)
        .unwrap_or_else(|| repo_path("ui"));
    let status = {
        let chat = chat.clone();
        Arc::new(move || {
            chat.status_message()
                .get("status")
                .cloned()
                .unwrap_or(Value::Null)
        }) as Arc<dyn Fn() -> Value + Send + Sync>
    };
    let web = web::Web {
        keys: keys.clone(),
        ui_dir,
        ui: ui.clone(),
        bridge: bridge.clone(),
        term: term_ws::TermWs::new(code.clone(), minter),
        status,
    };

    let app = Router::new()
        .merge(web::routes(web.clone()))
        .merge(jardin_chat::routes(chat.clone()))
        .merge(jardin_tools::routes(tools.clone()))
        .merge(jardin_github::routes(github.clone()))
        .merge(jardin_colab::routes(colab.clone()))
        .merge(jardin_google::routes(google.clone()))
        .merge(jardin_code::routes::routes(code.clone()))
        // Compress static assets and JSON API responses (skips WebSocket upgrades & images).
        .layer(tower_http::compression::CompressionLayer::new())
        // Uploads (files, batches, bundles) can be large; nothing is unlimited.
        .layer(axum::extract::DefaultBodyLimit::max(1 << 30))
        .layer(axum::middleware::from_fn_with_state(
            web.clone(),
            web::guard,
        ));

    // Background work: the chat queue and the extension's events, Colab's schedule, and telling
    // Colab when the extension connects or its account setting changes.
    let mut tasks = tokio::task::JoinSet::new();
    tasks.spawn(chat.clone().run());
    {
        let colab = colab.clone();
        tasks.spawn(async move { colab.run_forever().await });
    }
    {
        let colab = colab.clone();
        let mut connected = bridge.watch_connected();
        tasks.spawn(async move {
            while connected.changed().await.is_ok() {
                if *connected.borrow() {
                    colab.poke_connected();
                }
            }
        });
    }
    {
        let colab = colab.clone();
        let mut cfg = chat.subscribe_config();
        tasks.spawn(async move {
            let mut account = cfg.borrow().get("colab_account").cloned();
            while cfg.changed().await.is_ok() {
                let now = cfg.borrow().get("colab_account").cloned();
                if now != account {
                    account = now;
                    colab.poke();
                }
            }
        });
    }

    let addr = SocketAddr::new(host, port);
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("listening on {addr}"))?;
    let shown = if host.is_loopback() {
        format!("127.0.0.1:{port}")
    } else {
        addr.to_string()
    };
    let link = format!("http://{shown}/?key={}", keys.login);
    write_private(&paths.data.join("signin-url"), &link)?;
    tracing::info!(data = %paths.data.display(), "Jardin is running");
    println!("\n  Jardin: open this link once in your browser to sign it in:\n\n    {link}\n");

    axum::serve(listener, app)
        .with_graceful_shutdown(stopped())
        .await?;
    tracing::info!("stopping: code sessions, tools");
    tasks.abort_all();
    code.shutdown().await;
    tools.shutdown().await;
    Ok(())
}

/// `--host` and `--port` (or `PORT`). The default host is this computer only.
fn args() -> anyhow::Result<(std::net::IpAddr, u16)> {
    let mut host: std::net::IpAddr = [127, 0, 0, 1].into();
    let mut port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(8787);
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--port" => {
                port = it
                    .next()
                    .context("--port needs a number")?
                    .parse()
                    .context("--port needs a number")?
            }
            "--host" => {
                host = it
                    .next()
                    .context("--host needs an address")?
                    .parse()
                    .context("--host needs an address")?
            }
            "--help" | "-h" => {
                println!(
                    "jardin [--port N] [--host ADDR]   (default 127.0.0.1:8787; PORT sets the port)"
                );
                std::process::exit(0);
            }
            other => anyhow::bail!("unknown argument {other} (try --help)"),
        }
    }
    if !host.is_loopback() {
        tracing::warn!(%host, "listening beyond this computer: only browsers that open the sign-in link get in");
    }
    Ok((host, port))
}

/// Google's token endpoint and Drive's `about`; tests point them at stand-ins
/// (`JARDIN_GOOGLE_TOKEN_URL`, `JARDIN_GOOGLE_DRIVE_ABOUT_URL`), as `JARDIN_COLAB_URL` does Colab.
fn google_endpoints() -> jardin_google::Endpoints {
    let mut e = jardin_google::Endpoints::default();
    for (var, slot) in [
        ("JARDIN_GOOGLE_TOKEN_URL", &mut e.token),
        ("JARDIN_GOOGLE_DRIVE_ABOUT_URL", &mut e.drive_about),
    ] {
        if let Some(v) = std::env::var(var).ok().filter(|v| !v.is_empty()) {
            tracing::warn!("{var} is set: Google sign-ins are sent to {v}");
            *slot = v;
        }
    }
    e
}

/// A folder of this checkout, for running from it, or of the installed package (`share/jardin`
/// next to `bin/`). The Nix wrapper sets JARDIN_UI and friends; a binary started directly finds
/// its files this way.
fn repo_path(rel: &str) -> PathBuf {
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel);
    if source.exists() {
        return source;
    }
    if let Ok(exe) = std::env::current_exe() {
        let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
        if let Some(root) = exe.parent().and_then(|bin| bin.parent()) {
            let installed = root.join("share/jardin").join(rel);
            if installed.exists() {
                return installed;
            }
        }
    }
    source
}

fn write_private(path: &std::path::Path, text: &str) -> anyhow::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(text.as_bytes())?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

async fn stopped() {
    let mut term =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("signals");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
}
