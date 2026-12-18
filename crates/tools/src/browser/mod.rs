//! The browser toolset: a Chromium the model drives, one private browser session per chat.
//!
//! Chromium runs headless, or headed inside a private virtual display (Xvfb) for sites that
//! behave differently without one; never on your screen. Each chat has its own browser
//! context (cookies, storage, tabs), closed after it sits idle. The model sees pages as text
//! after every step: the address, the interactive elements numbered (`[12] button "Search"`),
//! the visible text and where it is scrolled. It acts on elements by number. Screenshots are
//! stored and shown to you next to the call; the model can't see them, and is told so.
//!
//! With "Block this computer and the local network" on (the default), every request goes
//! through [`guard`]'s filtering proxy. Only `http(s)` addresses can be opened; downloads are
//! off; service workers are refused.
//!
//! Modules: [`cdp`] (the DevTools pipe), [`chromium`] (starting it), [`session`] (sessions and
//! tabs), [`page`] (acting in a tab), [`snapshot`] (pages as text), [`keys`], [`guard`].

pub mod cdp;
pub mod chromium;
pub mod guard;
pub mod keys;
pub mod page;
pub mod session;
pub mod snapshot;

use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::pyfmt;
use crate::toolset::{
    BuiltinSpec, FunctionSpec, Settings, Status, ToolCtx, ToolError, Toolset, parse_args,
};
use page::Page;
use session::{Browsers, Session};

/// The limit of a step that loads or waits for a page, and of reading or evaluating.
const STEP_TIMEOUT: Duration = Duration::from_secs(120);
const READ_TIMEOUT: Duration = Duration::from_secs(60);

pub struct Browser {
    spec: BuiltinSpec,
    browsers: Arc<Browsers>,
}

/// The address the model gave, as one to open: `example.com` is `https://example.com`.
/// Only http and https (and `about:blank`) can be opened.
fn target_url(url: &str) -> Result<String, ToolError> {
    let url = url.trim();
    if url == "about:blank" {
        return Ok(url.into());
    }
    let url = if url.contains("://") {
        url.to_string()
    } else {
        format!("https://{url}")
    };
    let scheme = url.split("://").next().unwrap_or("").to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(ToolError::value(
            "only http and https addresses can be opened",
        ));
    }
    Ok(url)
}

fn no_tab() -> ToolError {
    ToolError::runtime("No tab is open")
}

fn no_tab_yet() -> ToolError {
    ToolError::runtime("No tab is open. Use browser_navigate first.")
}

fn default_true() -> bool {
    true
}

impl Browser {
    pub fn new(data: &Path) -> Self {
        Self::with_chromium(data, None)
    }

    /// With a given Chromium instead of the one found in the environment.
    pub fn with_chromium(data: &Path, exe: Option<std::path::PathBuf>) -> Self {
        Self {
            spec: BuiltinSpec::parse(include_str!("toolset.json")),
            browsers: Browsers::new(session::dir(data), exe),
        }
    }

    #[cfg(test)]
    pub(crate) fn browsers(&self) -> &Arc<Browsers> {
        &self.browsers
    }

    /// Refuses, before opening it, an address the guard would refuse (so that the model gets a
    /// clear error instead of the proxy's page).
    async fn check_allowed(&self, url: &str, s: &Settings) -> Result<(), ToolError> {
        if !s.flag("block_private") || url == "about:blank" {
            return Ok(());
        }
        let Ok(uri) = url.parse::<http::Uri>() else {
            return Ok(());
        };
        let Some(host) = uri.host() else {
            return Ok(());
        };
        let port = uri
            .port_u16()
            .unwrap_or(if uri.scheme_str() == Some("http") {
                80
            } else {
                443
            });
        match self.browsers.guard.vet(host, port).await {
            Ok(_) => Ok(()),
            Err(why) => Err(ToolError::error(format!(
                "Page.goto: net::ERR_BLOCKED_BY_CLIENT at {url}\n({}; this browser may not reach this computer or the local network)",
                why.0
            ))),
        }
    }

    async fn session(&self, ctx: &ToolCtx) -> Result<Arc<Session>, ToolError> {
        self.browsers.session(&ctx.chat_id, &ctx.settings).await
    }

    /// Runs one action in the chat's browser and returns the page afterwards.
    async fn step<F, Fut>(&self, ctx: &ToolCtx, action: F) -> Result<Value, ToolError>
    where
        F: FnOnce(Arc<Session>) -> Fut,
        Fut: Future<Output = Result<String, ToolError>>,
    {
        let sess = self.session(ctx).await?;
        let _one_step_at_a_time = sess.lock.lock().await;
        sess.touch();
        let done = action(sess.clone()).await?;
        self.observe(&sess, ctx, &done).await
    }

    /// What the model gets back after every step: where it is and what it can do there.
    async fn observe(&self, sess: &Session, ctx: &ToolCtx, done: &str) -> Result<Value, ToolError> {
        let s = &ctx.settings;
        let Some(page) = sess.current() else {
            return Ok(
                json!({"done": done, "note": "No tab is open. Use browser_navigate to open a page."}),
            );
        };
        page.settle().await;
        let mut out = Map::new();
        if !done.is_empty() {
            out.insert("done".into(), json!(done));
        }
        let events = sess.take_events();
        if !events.is_empty() {
            out.insert("events".into(), json!(events));
        }
        out.insert("url".into(), json!(page.url()));
        let max = json!(s.num("max_elements") as i64);
        let first = async {
            let title = page.title().await?;
            out.insert("title".into(), json!(title));
            let snap = page
                .call_js(snapshot::SNAPSHOT_JS, std::slice::from_ref(&max))
                .await?;
            let text = page.call_js(snapshot::VISIBLE_TEXT_JS, &[]).await?;
            Ok::<_, ToolError>((snap, text))
        }
        .await;
        let (snap, text) = match first {
            Ok(x) => x,
            Err(e) => {
                // Navigating right now: try once more.
                tokio::time::sleep(Duration::from_secs(1)).await;
                let again = async {
                    let snap = page
                        .call_js(snapshot::SNAPSHOT_JS, std::slice::from_ref(&max))
                        .await?;
                    let text = page.call_js(snapshot::VISIBLE_TEXT_JS, &[]).await?;
                    Ok::<_, ToolError>((snap, text))
                };
                match again.await {
                    Ok(x) => x,
                    Err(_) => {
                        let why = e.message.lines().next().unwrap_or("");
                        let why = pyfmt::take_chars(why, 150);
                        out.insert(
                            "note".into(),
                            json!(format!(
                                "The page couldn't be read ({why}); try browser_snapshot."
                            )),
                        );
                        return Ok(Value::Object(out));
                    }
                }
            }
        };
        let pages = sess.pages();
        if pages.len() > 1 {
            if let Some(i) = pages.iter().position(|p| p.target_id == page.target_id) {
                out.insert("tab".into(), json!(format!("{} of {}", i + 1, pages.len())));
            }
        }
        let n = |k: &str| snap.get(k).and_then(Value::as_i64).unwrap_or(0);
        let (height, scroll_y, vh) = (n("height"), n("scrollY"), n("viewport"));
        let below = (height - scroll_y - vh).max(0);
        out.insert(
            "scroll".into(),
            json!(if height > vh {
                format!("{scroll_y} px from the top, {below} px more below")
            } else {
                "the whole page fits on screen".to_string()
            }),
        );
        let items = snap
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let more = n("total") - items.len() as i64;
        let mut elements = items
            .iter()
            .map(snapshot::line)
            .collect::<Vec<_>>()
            .join("\n");
        if more > 0 {
            elements.push_str(&format!(
                "\n… {more} more elements; scroll or use browser_find"
            ));
        }
        out.insert("elements".into(), json!(elements));
        let text = text.as_str().unwrap_or("").to_string();
        let limit = s.num("text_chars").max(0.0) as usize;
        let count = text.chars().count();
        let mut visible = pyfmt::take_chars(&text, limit).to_string();
        if count > limit {
            visible.push_str(&format!(
                "\n…[{} more characters; use browser_read]",
                count - limit
            ));
        }
        out.insert("visible_text".into(), json!(visible));
        if s.flag("step_screenshots") {
            if let Err(e) = self.shot(&page, ctx, false, None).await {
                tracing::debug!("a step screenshot failed: {e}");
            }
        }
        Ok(Value::Object(out))
    }

    /// A screenshot, stored and shown to the user.
    async fn shot(
        &self,
        page: &Page,
        ctx: &ToolCtx,
        full_page: bool,
        clip: Option<(f64, f64, f64, f64)>,
    ) -> Result<Value, ToolError> {
        let data = page.screenshot(full_page, clip).await?;
        let name = chrono::Local::now()
            .format("screenshot-%H%M%S.jpg")
            .to_string();
        ctx.attach(&name, "image/jpeg", &data)
    }

    fn current(sess: &Session) -> Result<Arc<Page>, ToolError> {
        sess.current().ok_or_else(no_tab_yet)
    }

    async fn needed(sess: &Session, r: i64) -> Result<Arc<Page>, ToolError> {
        let page = Self::current(sess)?;
        page.has(r).await?;
        Ok(page)
    }

    async fn navigate(&self, args: Map<String, Value>, ctx: &ToolCtx) -> Result<Value, ToolError> {
        #[derive(Deserialize)]
        struct A {
            url: String,
        }
        let a: A = parse_args("browser_navigate", args)?;
        let target = target_url(&a.url)?;
        self.step(ctx, |sess| async move {
            if sess.current().is_none() {
                self.browsers.new_page(&sess).await?;
            }
            self.check_allowed(&target, &ctx.settings).await?;
            let page = sess.current().ok_or_else(no_tab)?;
            // Wait only for the answer to start; observing then waits for the page as long as
            // it sensibly can. Some documents (large XML, say) never fire their load events.
            let status = page.navigate(&target).await?;
            Ok(match status {
                Some(code) if code >= 400 => format!("opened {target} (HTTP {code})"),
                _ => format!("opened {target}"),
            })
        })
        .await
    }

    async fn history(&self, args: Map<String, Value>, ctx: &ToolCtx) -> Result<Value, ToolError> {
        #[derive(Deserialize)]
        struct A {
            action: String,
        }
        let a: A = parse_args("browser_history", args)?;
        if !["back", "forward", "reload"].contains(&a.action.as_str()) {
            return Err(ToolError::value(format!(
                "action must be back, forward or reload, not {}",
                pyfmt::repr_str(&a.action)
            )));
        }
        self.step(ctx, |sess| async move {
            let page = sess.current().ok_or_else(no_tab)?;
            if a.action == "reload" {
                page.reload().await?;
                return Ok("reload".into());
            }
            let went = page.history(a.action == "back").await?;
            Ok(if went {
                a.action.clone()
            } else {
                format!("{0}: nothing to go {0} to", a.action)
            })
        })
        .await
    }

    async fn click(&self, args: Map<String, Value>, ctx: &ToolCtx) -> Result<Value, ToolError> {
        #[derive(Deserialize)]
        struct A {
            #[serde(rename = "ref")]
            r: i64,
            #[serde(default)]
            double: bool,
            #[serde(default)]
            button: Option<String>,
        }
        let a: A = parse_args("browser_click", args)?;
        self.step(ctx, |sess| async move {
            let page = Self::needed(&sess, a.r).await?;
            let before = sess.pages().len();
            page.click(a.r, a.button.as_deref().unwrap_or("left"), a.double)
                .await?;
            // A link may open a tab; give it a moment so the result shows that tab.
            for _ in 0..5 {
                if sess.pages().len() != before {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Ok(format!("clicked [{}]", a.r))
        })
        .await
    }

    async fn type_(&self, args: Map<String, Value>, ctx: &ToolCtx) -> Result<Value, ToolError> {
        #[derive(Deserialize)]
        struct A {
            #[serde(rename = "ref")]
            r: i64,
            text: String,
            #[serde(default = "default_true")]
            clear: bool,
            #[serde(default)]
            submit: bool,
        }
        let a: A = parse_args("browser_type", args)?;
        self.step(ctx, |sess| async move {
            let page = Self::needed(&sess, a.r).await?;
            if a.clear {
                page.fill(a.r, &a.text).await?;
            } else {
                page.click(a.r, "left", false).await?;
                page.press("End").await?;
                page.type_text(&a.text, Duration::from_millis(10)).await?;
            }
            if a.submit {
                page.focus(a.r).await?;
                page.press("Enter").await?;
            }
            Ok(format!(
                "typed into [{}]{}",
                a.r,
                if a.submit { " and pressed Enter" } else { "" }
            ))
        })
        .await
    }

    async fn press(&self, args: Map<String, Value>, ctx: &ToolCtx) -> Result<Value, ToolError> {
        #[derive(Deserialize)]
        struct A {
            key: String,
            #[serde(default, rename = "ref")]
            r: i64,
        }
        let a: A = parse_args("browser_press", args)?;
        self.step(ctx, |sess| async move {
            let page = if a.r != 0 {
                Self::needed(&sess, a.r).await?
            } else {
                sess.current().ok_or_else(no_tab)?
            };
            if a.r != 0 {
                page.focus(a.r).await?;
            }
            page.press(&a.key).await?;
            Ok(format!("pressed {}", a.key))
        })
        .await
    }

    async fn select(&self, args: Map<String, Value>, ctx: &ToolCtx) -> Result<Value, ToolError> {
        #[derive(Deserialize)]
        struct A {
            #[serde(rename = "ref")]
            r: i64,
            option: String,
        }
        let a: A = parse_args("browser_select", args)?;
        self.step(ctx, |sess| async move {
            let page = Self::needed(&sess, a.r).await?;
            page.select(a.r, &a.option).await?;
            Ok(format!("chose {} in [{}]", pyfmt::repr_str(&a.option), a.r))
        })
        .await
    }

    async fn check(&self, args: Map<String, Value>, ctx: &ToolCtx) -> Result<Value, ToolError> {
        #[derive(Deserialize)]
        struct A {
            #[serde(rename = "ref")]
            r: i64,
            #[serde(default = "default_true")]
            checked: bool,
        }
        let a: A = parse_args("browser_check", args)?;
        self.step(ctx, |sess| async move {
            let page = Self::needed(&sess, a.r).await?;
            page.set_checked(a.r, a.checked).await?;
            Ok(format!(
                "{} [{}]",
                if a.checked { "ticked" } else { "unticked" },
                a.r
            ))
        })
        .await
    }

    async fn hover(&self, args: Map<String, Value>, ctx: &ToolCtx) -> Result<Value, ToolError> {
        #[derive(Deserialize)]
        struct A {
            #[serde(rename = "ref")]
            r: i64,
        }
        let a: A = parse_args("browser_hover", args)?;
        self.step(ctx, |sess| async move {
            Self::needed(&sess, a.r).await?.hover(a.r).await?;
            Ok(format!("hovering over [{}]", a.r))
        })
        .await
    }

    async fn scroll(&self, args: Map<String, Value>, ctx: &ToolCtx) -> Result<Value, ToolError> {
        #[derive(Deserialize)]
        struct A {
            #[serde(default)]
            direction: Option<String>,
            #[serde(default)]
            screens: Option<f64>,
            #[serde(default, rename = "ref")]
            r: i64,
        }
        let a: A = parse_args("browser_scroll", args)?;
        let direction = a.direction.unwrap_or_else(|| "down".into());
        let screens = a.screens.unwrap_or(1.0);
        self.step(ctx, |sess| async move {
            if a.r != 0 {
                Self::needed(&sess, a.r)
                    .await?
                    .scroll_into_view(a.r)
                    .await?;
                return Ok(format!("scrolled [{}] into view", a.r));
            }
            let page = sess.current().ok_or_else(no_tab)?;
            if direction == "top" || direction == "bottom" {
                let js =
                    "(d) => scrollTo(0, d === 'top' ? 0 : document.documentElement.scrollHeight)";
                page.call_js(js, &[json!(direction)]).await?;
            } else {
                let (vw, vh) = (page.viewport.0 as f64, page.viewport.1 as f64);
                let dx = match direction.as_str() {
                    "left" => -1.0,
                    "right" => 1.0,
                    _ => 0.0,
                } * vw
                    * screens;
                let dy = match direction.as_str() {
                    "up" => -1.0,
                    "down" => 1.0,
                    _ => 0.0,
                } * vh
                    * screens
                    * 0.9;
                page.wheel(vw / 2.0, vh / 2.0, dx, dy).await?;
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
            Ok(format!("scrolled {direction}"))
        })
        .await
    }

    async fn read(&self, args: Map<String, Value>, ctx: &ToolCtx) -> Result<Value, ToolError> {
        #[derive(Deserialize)]
        struct A {
            #[serde(default, rename = "ref")]
            r: i64,
            #[serde(default)]
            offset: i64,
            #[serde(default)]
            max_chars: Option<i64>,
        }
        let a: A = parse_args("browser_read", args)?;
        let sess = self.session(ctx).await?;
        let _one_step_at_a_time = sess.lock.lock().await;
        let page = sess.current().ok_or_else(no_tab)?;
        let text = if a.r != 0 {
            Self::needed(&sess, a.r).await?.inner_text(a.r).await?
        } else {
            let v = page
                .eval(
                    "(document.body || document.documentElement).innerText",
                    "Page.evaluate",
                    None,
                )
                .await?;
            v.as_str().unwrap_or("").to_string()
        };
        let n = a.max_chars.unwrap_or(20000).clamp(100, 100000) as usize;
        let offset = a.offset.max(0) as usize;
        let total = text.chars().count();
        let mut out = json!({"url": page.url(), "text": pyfmt::slice_chars(&text, offset, n), "characters": total});
        if offset + n < total {
            out["next_offset"] = json!(offset + n);
        }
        Ok(out)
    }

    async fn find(&self, args: Map<String, Value>, ctx: &ToolCtx) -> Result<Value, ToolError> {
        #[derive(Deserialize)]
        struct A {
            text: String,
        }
        let a: A = parse_args("browser_find", args)?;
        self.step(ctx, |sess| async move {
            let page = sess.current().ok_or_else(no_tab)?;
            let found = page.call_js(snapshot::FIND_JS, &[json!(a.text)]).await?;
            let found: Vec<String> = found
                .as_array()
                .map(|f| {
                    f.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let q = pyfmt::repr_str(&a.text);
            if found.is_empty() {
                return Ok(format!("{q} isn't on this page"));
            }
            let plus = if found.len() == 20 { "+" } else { "" };
            let shown: Vec<&str> = found.iter().take(10).map(String::as_str).collect();
            Ok(format!(
                "found {q} {}{plus} times (scrolled to the first): {}",
                found.len(),
                shown.join(" | ")
            ))
        })
        .await
    }

    async fn screenshot(
        &self,
        args: Map<String, Value>,
        ctx: &ToolCtx,
    ) -> Result<Value, ToolError> {
        #[derive(Deserialize)]
        struct A {
            #[serde(default)]
            full_page: bool,
            #[serde(default, rename = "ref")]
            r: i64,
        }
        let a: A = parse_args("browser_screenshot", args)?;
        let sess = self.session(ctx).await?;
        let _one_step_at_a_time = sess.lock.lock().await;
        let page = sess.current().ok_or_else(no_tab)?;
        let clip = if a.r != 0 {
            Some(Self::needed(&sess, a.r).await?.rect(a.r).await?)
        } else {
            None
        };
        let f = self
            .shot(&page, ctx, a.full_page && clip.is_none(), clip)
            .await?;
        let name = f
            .get("name")
            .and_then(Value::as_str)
            .filter(|n| !n.is_empty())
            .unwrap_or("a screenshot");
        Ok(
            json!({"screenshot": format!("shown to the user as {name}"), "url": page.url(),
                  "note": "You can't see the image; use browser_snapshot or browser_read to read the page."}),
        )
    }

    async fn tabs(&self, args: Map<String, Value>, ctx: &ToolCtx) -> Result<Value, ToolError> {
        #[derive(Deserialize)]
        struct A {
            #[serde(default)]
            action: Option<String>,
            #[serde(default)]
            index: i64,
            #[serde(default)]
            url: String,
        }
        let a: A = parse_args("browser_tabs", args)?;
        let action = a.action.unwrap_or_else(|| "list".into());
        self.step(ctx, |sess| async move {
            match action.as_str() {
                "new" => {
                    let page = self.browsers.new_page(&sess).await?;
                    sess.clear_events();
                    sess.set_current(page.clone());
                    if !a.url.is_empty() {
                        let target = target_url(&a.url)?;
                        self.check_allowed(&target, &ctx.settings).await?;
                        page.navigate(&target).await?;
                    }
                    Ok("opened a new tab".into())
                }
                "switch" | "close" => {
                    let pages = sess.pages();
                    let cur = sess
                        .current()
                        .and_then(|c| pages.iter().position(|p| p.target_id == c.target_id));
                    let i = if a.index != 0 {
                        a.index
                    } else {
                        cur.map(|c| c as i64 + 1).unwrap_or(0)
                    } - 1;
                    if i < 0 || i as usize >= pages.len() {
                        return Err(ToolError::value(format!(
                            "there is no tab {}; there are {}",
                            a.index,
                            pages.len()
                        )));
                    }
                    let page = pages[i as usize].clone();
                    if action == "switch" {
                        sess.set_current(page.clone());
                        page.bring_to_front().await?;
                        return Ok(format!("switched to tab {}", i + 1));
                    }
                    page.close().await?;
                    sess.remove_page(&page.target_id);
                    Ok(format!("closed tab {}", i + 1))
                }
                _ => {
                    let current = sess.current().map(|p| p.target_id.clone());
                    let mut lines = Vec::new();
                    for (n, p) in sess.pages().iter().enumerate() {
                        let t = p.title().await.unwrap_or_default();
                        let star = if current.as_deref() == Some(p.target_id.as_str()) {
                            "*"
                        } else {
                            ""
                        };
                        lines.push(format!(
                            "{}{star}: {} — {}",
                            n + 1,
                            pyfmt::take_chars(&t, 80),
                            p.url()
                        ));
                    }
                    Ok(format!(
                        "tabs (* is the current one):\n{}",
                        lines.join("\n")
                    ))
                }
            }
        })
        .await
    }

    async fn wait(&self, args: Map<String, Value>, ctx: &ToolCtx) -> Result<Value, ToolError> {
        #[derive(Deserialize)]
        struct A {
            #[serde(default)]
            seconds: Option<f64>,
            #[serde(default)]
            text: String,
        }
        let a: A = parse_args("browser_wait", args)?;
        let seconds = a.seconds.filter(|s| *s != 0.0).unwrap_or(2.0);
        let limit = seconds.clamp(0.1, 60.0);
        self.step(ctx, |sess| async move {
            if !a.text.is_empty() {
                let page = sess.current().ok_or_else(no_tab)?;
                let q = pyfmt::repr_str(&a.text);
                let deadline = tokio::time::Instant::now() + Duration::from_secs_f64(limit);
                loop {
                    if page
                        .call_js(snapshot::HAS_TEXT_JS, &[json!(a.text)])
                        .await
                        .ok()
                        .and_then(|v| v.as_bool())
                        == Some(true)
                    {
                        return Ok(format!("{q} appeared"));
                    }
                    if tokio::time::Instant::now() >= deadline {
                        return Ok(format!("{q} didn't appear within {} s", pyfmt::g(limit)));
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
            tokio::time::sleep(Duration::from_secs_f64(limit)).await;
            Ok(format!("waited {} s", pyfmt::g(limit)))
        })
        .await
    }

    async fn evaluate(&self, args: Map<String, Value>, ctx: &ToolCtx) -> Result<Value, ToolError> {
        #[derive(Deserialize)]
        struct A {
            javascript: String,
        }
        let a: A = parse_args("browser_evaluate", args)?;
        let sess = self.session(ctx).await?;
        let _one_step_at_a_time = sess.lock.lock().await;
        let page = sess.current().ok_or_else(no_tab)?;
        let value = page
            .evaluate_user(&a.javascript, READ_TIMEOUT - Duration::from_secs(5))
            .await?;
        Ok(json!({"result": value}))
    }
}

#[async_trait::async_trait]
impl Toolset for Browser {
    fn id(&self) -> &str {
        "browser"
    }
    fn title(&self) -> &str {
        &self.spec.title
    }
    fn description(&self) -> &str {
        &self.spec.description
    }
    fn builtin(&self) -> bool {
        true
    }
    fn settings_spec(&self) -> &[Value] {
        &self.spec.settings
    }
    fn functions(&self) -> &[FunctionSpec] {
        &self.spec.functions
    }

    fn status(&self, settings: &Settings) -> Option<Status> {
        if let Some(why) = self.browsers.chromium_missing() {
            return Some(Status::not_ok(why));
        }
        let virtual_display = settings.text("display") == "virtual";
        if virtual_display && which::which("Xvfb").is_err() {
            return Some(Status::not_ok(
                "Xvfb isn't installed, so only Display: Headless works.",
            ));
        }
        let info = self.browsers.info();
        let mut parts = vec![if virtual_display {
            format!(
                "virtual display {}",
                info.display
                    .as_deref()
                    .unwrap_or("(starts with the first page)")
            )
        } else {
            "headless".into()
        }];
        parts.push(if info.running {
            format!(
                "{} chat{} with an open browser",
                info.sessions,
                if info.sessions != 1 { "s" } else { "" }
            )
        } else {
            "not running".into()
        });
        parts.push(
            if settings.flag("block_private") {
                "local network blocked"
            } else {
                "local network NOT blocked"
            }
            .into(),
        );
        if info.running && !info.note.is_empty() {
            parts.push(info.note);
        }
        Some(Status::ok(parts.join("; ")))
    }

    fn timeout(&self, name: &str, _settings: &Settings) -> Option<Duration> {
        match name {
            "browser_read" | "browser_evaluate" => Some(READ_TIMEOUT),
            "browser_close" => None,
            _ => Some(STEP_TIMEOUT),
        }
    }

    async fn call(
        &self,
        name: &str,
        args: Map<String, Value>,
        ctx: &ToolCtx,
    ) -> Result<Value, ToolError> {
        match name {
            "browser_navigate" => self.navigate(args, ctx).await,
            "browser_snapshot" => self.step(ctx, |_| async { Ok(String::new()) }).await,
            "browser_click" => self.click(args, ctx).await,
            "browser_type" => self.type_(args, ctx).await,
            "browser_press" => self.press(args, ctx).await,
            "browser_select" => self.select(args, ctx).await,
            "browser_check" => self.check(args, ctx).await,
            "browser_hover" => self.hover(args, ctx).await,
            "browser_scroll" => self.scroll(args, ctx).await,
            "browser_find" => self.find(args, ctx).await,
            "browser_read" => self.read(args, ctx).await,
            "browser_history" => self.history(args, ctx).await,
            "browser_tabs" => self.tabs(args, ctx).await,
            "browser_wait" => self.wait(args, ctx).await,
            "browser_screenshot" => self.screenshot(args, ctx).await,
            "browser_evaluate" => self.evaluate(args, ctx).await,
            "browser_close" => {
                Ok(json!({"closed": self.browsers.close_session(&ctx.chat_id).await}))
            }
            other => Err(ToolError::runtime(format!(
                "the browser has no function {other}"
            ))),
        }
    }

    async fn forget(&self, chat_id: &str) {
        self.browsers.close_session(chat_id).await;
    }

    async fn shutdown(&self) {
        self.browsers.shutdown().await;
    }
}

#[cfg(test)]
mod tests;
