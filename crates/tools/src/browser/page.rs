//! One browser tab and what can be done in it: evaluate, navigate, wait for it to load, click,
//! type, scroll, take screenshots. Elements are found by the number the last snapshot gave
//! them (`data-asref`), and acted on as a person would: scrolled into view, then clicked in
//! the middle once nothing covers them (Playwright's "actionability" checks).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use chromiumoxide_cdp::cdp::browser_protocol::input::{
    DispatchKeyEventParams, DispatchKeyEventType, DispatchMouseEventParams, DispatchMouseEventType,
    InsertTextParams, MouseButton,
};
use chromiumoxide_cdp::cdp::browser_protocol::page::{
    BringToFrontParams, CaptureScreenshotFormat, CaptureScreenshotParams, NavigateParams,
    NavigateToHistoryEntryParams, ReloadParams, Viewport,
};
use chromiumoxide_cdp::cdp::browser_protocol::target::CloseTargetParams;
use chromiumoxide_cdp::cdp::js_protocol::runtime::{EvaluateParams, TimeDelta};
use chromiumoxide_types::Command;
use serde_json::{Value, json};
use tokio::sync::watch;

use super::cdp::{Cdp, CdpError};
use super::keys;
use crate::pyfmt;
use crate::toolset::ToolError;

/// How far the page has loaded since its last navigation started.
#[derive(Debug, Clone)]
pub struct Load {
    /// A navigation is under way (it started, and its load event hasn't come yet).
    pub loading: bool,
    /// DOMContentLoaded since that navigation started.
    pub dcl: bool,
    /// The network went quiet since then (Chromium's `networkIdle`).
    pub idle: bool,
}

impl Default for Load {
    /// A new tab is a loaded `about:blank`.
    fn default() -> Self {
        Self {
            loading: false,
            dcl: true,
            idle: true,
        }
    }
}

#[derive(Default)]
struct PageState {
    url: String,
    closed: bool,
    /// HTTP status of each document by loader id.
    statuses: HashMap<String, i64>,
}

/// A tab.
pub struct Page {
    pub target_id: String,
    pub session_id: String,
    cdp: Arc<Cdp>,
    pub viewport: (u32, u32),
    state: Mutex<PageState>,
    load: watch::Sender<Load>,
}

const CLOSED: &str = "Target page, context or browser has been closed";

/// Finds element `ref` of the last snapshot and does `action` with it.
const ELEMENT_JS: &str = r#"
(ref, action, arg) => {
  const e = document.querySelector('[data-asref="' + ref + '"]');
  if (!e) return { missing: true };
  const visible = () => {
    const r = e.getBoundingClientRect();
    if (r.width < 1 || r.height < 1) return false;
    const s = getComputedStyle(e);
    return s.visibility !== 'hidden' && s.display !== 'none';
  };
  const inView = () => {
    const r = e.getBoundingClientRect();
    return r.top >= 0 && r.left >= 0 && r.bottom <= innerHeight && r.right <= innerWidth;
  };
  const show = () => { if (!inView()) e.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' }); };
  const name = (n) => n ? n.tagName.toLowerCase() + (n.id ? '#' + n.id : '') : 'nothing';
  const disabled = () => e.disabled || e.getAttribute('aria-disabled') === 'true';
  switch (action) {
    case 'point': {
      if (!visible()) return { wait: 'not visible' };
      if (arg && disabled()) return { wait: 'disabled' };
      show();
      const r = e.getBoundingClientRect();
      const x = r.left + r.width / 2, y = r.top + r.height / 2;
      let hit = document.elementFromPoint(x, y);
      while (hit && hit.shadowRoot && hit !== e) { const inner = hit.shadowRoot.elementFromPoint(x, y); if (!inner || inner === hit) break; hit = inner; }
      const ok = hit && (hit === e || e.contains(hit) || (hit.getRootNode && hit.getRootNode().host && e.contains(hit.getRootNode().host)) ||
        (e.labels && [...e.labels].some((l) => l === hit || l.contains(hit))));
      if (!ok) return { wait: 'covered by ' + name(hit) };
      return { x, y };
    }
    case 'fill': {
      if (!visible()) return { wait: 'not visible' };
      if (disabled()) return { wait: 'disabled' };
      if (e.readOnly) return { wait: 'read-only' };
      const tag = e.tagName, type = (e.getAttribute('type') || 'text').toLowerCase();
      if (tag === 'INPUT') {
        if (['checkbox', 'radio', 'file', 'submit', 'button', 'reset', 'image', 'hidden'].includes(type))
          return { error: 'Input of type "' + type + '" cannot be filled' };
        if (['color', 'date', 'time', 'datetime-local', 'month', 'range', 'week'].includes(type)) {
          show(); e.focus(); e.value = arg;
          if (e.value !== arg) return { error: 'Malformed value' };
          e.dispatchEvent(new Event('input', { bubbles: true })); e.dispatchEvent(new Event('change', { bubbles: true }));
          return { done: true };
        }
        if (type === 'number' && arg.trim() !== '' && isNaN(Number(arg))) return { error: 'Cannot type text into input[type=number]' };
      } else if (tag !== 'TEXTAREA' && !e.isContentEditable) {
        return { error: 'Element is not an <input>, <textarea> or [contenteditable] element' };
      }
      show(); e.focus();
      if (tag === 'INPUT' || tag === 'TEXTAREA') { try { e.select(); } catch (x) {} }
      else { const r = document.createRange(); r.selectNodeContents(e); const s = getSelection(); s.removeAllRanges(); s.addRange(r); }
      return { selected: true };
    }
    case 'focus': show(); e.focus(); return {};
    case 'select': {
      if (e.tagName !== 'SELECT') return { error: 'Element is not a <select> element' };
      const opts = [...e.options];
      const o = opts.find((o) => o.label === arg) || opts.find((o) => o.text.trim() === arg.trim()) || opts.find((o) => o.value === arg);
      if (!o) return { wait: 'without the option' };
      if (disabled()) return { wait: 'disabled' };
      for (const x of opts) x.selected = x === o;
      e.dispatchEvent(new Event('input', { bubbles: true })); e.dispatchEvent(new Event('change', { bubbles: true }));
      return { done: true };
    }
    case 'checked': {
      const t = (e.getAttribute('type') || '').toLowerCase();
      if (e.tagName === 'INPUT' && (t === 'checkbox' || t === 'radio')) return { checked: e.checked };
      if (['checkbox', 'radio', 'switch', 'menuitemcheckbox', 'menuitemradio', 'option', 'treeitem'].includes(e.getAttribute('role')))
        return { checked: (e.getAttribute('aria-checked') || e.getAttribute('aria-selected')) === 'true' };
      return { error: 'Not a checkbox or radio button' };
    }
    case 'scroll':
      if (!inView()) e.scrollIntoView({ block: 'center', inline: 'nearest', behavior: 'instant' });
      return {};
    case 'text': return { text: e.innerText === undefined ? e.textContent : e.innerText };
    case 'rect': {
      show();
      const r = e.getBoundingClientRect();
      return { x: r.left + scrollX, y: r.top + scrollY, w: r.width, h: r.height };
    }
  }
  return { error: 'unknown action ' + action };
}
"#;

/// The value of an evaluation's answer, or its exception as an error.
fn by_value(r: &Value, op: &str) -> Result<Value, ToolError> {
    if let Some(ex) = r.get("exceptionDetails") {
        let text = ex
            .get("exception")
            .and_then(|e| e.get("description").or_else(|| e.get("value")))
            .map(|d| {
                d.as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| d.to_string())
            })
            .or_else(|| ex.get("text").and_then(Value::as_str).map(str::to_string))
            .unwrap_or_else(|| "the script failed".into());
        return Err(ToolError::error(format!("{op}: {text}")));
    }
    let result = r.get("result").cloned().unwrap_or(Value::Null);
    if let Some(v) = result.get("value") {
        return Ok(v.clone());
    }
    // NaN, Infinity, -0, bigints: JSON can't hold them; their text can.
    Ok(result
        .get("unserializableValue")
        .cloned()
        .unwrap_or(Value::Null))
}

fn missing(r: i64) -> ToolError {
    ToolError::runtime(format!(
        "Element [{r}] isn't on the page any more; use the numbers from the latest result (or call browser_snapshot)"
    ))
}

impl Page {
    pub fn new(
        target_id: &str,
        session_id: &str,
        cdp: Arc<Cdp>,
        viewport: (u32, u32),
        url: &str,
    ) -> Arc<Self> {
        Arc::new(Self {
            target_id: target_id.into(),
            session_id: session_id.into(),
            cdp,
            viewport,
            state: Mutex::new(PageState {
                url: url.into(),
                ..Default::default()
            }),
            load: watch::Sender::new(Load::default()),
        })
    }

    fn st(&self) -> std::sync::MutexGuard<'_, PageState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn url(&self) -> String {
        self.st().url.clone()
    }

    pub fn is_closed(&self) -> bool {
        self.st().closed
    }

    // ------------------------------------------------------------ what the events tell

    pub(super) fn set_url(&self, url: &str) {
        self.st().url = url.to_string();
    }

    pub(super) fn mark_closed(&self) {
        self.st().closed = true;
    }

    pub(super) fn set_status(&self, loader: &str, status: i64) {
        self.st().statuses.insert(loader.to_string(), status);
    }

    pub(super) fn started_loading(&self) {
        self.load.send_modify(|l| {
            *l = Load {
                loading: true,
                dcl: false,
                idle: false,
            }
        });
    }

    pub(super) fn stopped_loading(&self) {
        self.load.send_modify(|l| l.loading = false);
    }

    /// A lifecycle event of the main frame (`init` is a new document).
    pub(super) fn lifecycle(&self, name: &str) {
        self.load.send_modify(|l| match name {
            "init" => {
                *l = Load {
                    loading: true,
                    dcl: false,
                    idle: false,
                }
            }
            "DOMContentLoaded" => l.dcl = true,
            "load" => l.loading = false,
            "networkIdle" => l.idle = true,
            _ => {}
        });
    }

    // ------------------------------------------------------------ commands

    fn fail(&self, op: &str, e: CdpError) -> ToolError {
        if self.is_closed() || matches!(e, CdpError::Closed) {
            return ToolError::error(format!("{op}: {CLOSED}"));
        }
        ToolError::error(format!("{op}: {e}"))
    }

    async fn send<C: Command>(&self, op: &str, cmd: C) -> Result<Value, ToolError> {
        self.cdp
            .send(Some(&self.session_id), cmd)
            .await
            .map_err(|e| self.fail(op, e))
    }

    /// Evaluates JavaScript in the page and returns its value as JSON (awaiting a promise).
    pub async fn eval(
        &self,
        expression: &str,
        op: &str,
        limit: Option<Duration>,
    ) -> Result<Value, ToolError> {
        let mut p = EvaluateParams::new(expression);
        p.return_by_value = Some(true);
        p.await_promise = Some(true);
        p.user_gesture = Some(true);
        // A script that never ends would leave the tab stuck for every later step.
        p.timeout = limit.map(|d| TimeDelta::new(d.as_millis() as f64));
        let r = self.send(op, p).await?;
        by_value(&r, op)
    }

    /// `browser_evaluate`: an expression, or a function (which is then called), as
    /// Playwright's `page.evaluate` took them. The text is evaluated as it is (not through
    /// `eval()`), so a page's Content Security Policy doesn't stop it.
    pub async fn evaluate_user(&self, js: &str, limit: Duration) -> Result<Value, ToolError> {
        let op = "Page.evaluate";
        let mut expr = js.trim().to_string();
        let is_function_text =
            regex::Regex::new(r"^(async)?\s*function(\s|\()").expect("valid regex");
        if is_function_text.is_match(&expr) {
            expr = format!("({expr})");
        }
        let group = "jardin-evaluate";
        let mut p = EvaluateParams::new(expr);
        p.await_promise = Some(true);
        p.user_gesture = Some(true);
        p.object_group = Some(group.into());
        p.timeout = Some(TimeDelta::new(limit.as_millis() as f64));
        let r = self.send(op, p).await?;
        let object = r
            .get("result")
            .and_then(|o| o.get("objectId"))
            .and_then(Value::as_str);
        let out = match object.filter(|_| r.get("exceptionDetails").is_none()) {
            None => by_value(&r, op),
            Some(id) => {
                let call = if r["result"]["type"] == "function" {
                    "async function() { return await this(); }"
                } else {
                    "function() { return this; }"
                };
                let params = json!({"objectId": id, "functionDeclaration": call, "returnByValue": true, "awaitPromise": true,
                                    "userGesture": true});
                match self
                    .cdp
                    .call(Some(&self.session_id), "Runtime.callFunctionOn", params)
                    .await
                {
                    Ok(r) => by_value(&r, op),
                    Err(e) => Err(self.fail(op, e)),
                }
            }
        };
        let release = json!({"objectGroup": group});
        let _ = self
            .cdp
            .call(
                Some(&self.session_id),
                "Runtime.releaseObjectGroup",
                release,
            )
            .await;
        out
    }

    /// Calls a JavaScript function with JSON arguments.
    pub async fn call_js(&self, function: &str, args: &[Value]) -> Result<Value, ToolError> {
        let args: Vec<String> = args.iter().map(Value::to_string).collect();
        self.eval(
            &format!("({function})({})", args.join(", ")),
            "Page.evaluate",
            None,
        )
        .await
    }

    pub async fn title(&self) -> Result<String, ToolError> {
        Ok(self
            .eval("document.title", "Page.title", None)
            .await?
            .as_str()
            .unwrap_or("")
            .to_string())
    }

    /// Opens `url` and returns once the answer has started arriving (Playwright's
    /// `wait_until="commit"`), with its HTTP status.
    pub async fn navigate(&self, url: &str) -> Result<Option<i64>, ToolError> {
        let go = self.send("Page.goto", NavigateParams::new(url));
        let r = tokio::time::timeout(Duration::from_secs(45), go)
            .await
            .map_err(|_| ToolError::timeout("Page.goto: Timeout 45000ms exceeded."))??;
        if let Some(err) = r
            .get("errorText")
            .and_then(Value::as_str)
            .filter(|e| !e.is_empty())
        {
            return Err(ToolError::error(format!("Page.goto: {err} at {url}")));
        }
        let Some(loader) = r.get("loaderId").and_then(Value::as_str) else {
            return Ok(None);
        };
        // The response's event may still be on its way.
        for _ in 0..20 {
            if let Some(s) = self.st().statuses.get(loader) {
                return Ok(Some(*s));
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok(None)
    }

    /// Waits for the page as long as it sensibly can: up to 15 s for the document of a
    /// navigation under way, then up to 2.5 s for the network to go quiet (as the Python
    /// server's `domcontentloaded` and `networkidle` waits).
    pub async fn settle(&self) {
        // Let the events of what was just done arrive (a click that starts a navigation).
        tokio::time::sleep(Duration::from_millis(50)).await;
        let mut rx = self.load.subscribe();
        let _ = tokio::time::timeout(
            Duration::from_secs(15),
            rx.wait_for(|l| !l.loading || l.dcl),
        )
        .await;
        let _ = tokio::time::timeout(Duration::from_millis(2500), rx.wait_for(|l| l.idle)).await;
    }

    pub async fn screenshot(
        &self,
        full_page: bool,
        clip: Option<(f64, f64, f64, f64)>,
    ) -> Result<Vec<u8>, ToolError> {
        let mut p = CaptureScreenshotParams::builder()
            .format(CaptureScreenshotFormat::Jpeg)
            .quality(80)
            .build();
        let clip = match (clip, full_page) {
            (Some(c), _) => Some(c),
            (None, true) => {
                let m = self
                    .cdp
                    .call(Some(&self.session_id), "Page.getLayoutMetrics", json!({}))
                    .await;
                let m = m.map_err(|e| self.fail("Page.screenshot", e))?;
                let size = m
                    .get("cssContentSize")
                    .or_else(|| m.get("contentSize"))
                    .cloned()
                    .unwrap_or(Value::Null);
                let w = size
                    .get("width")
                    .and_then(Value::as_f64)
                    .unwrap_or(self.viewport.0 as f64);
                let h = size
                    .get("height")
                    .and_then(Value::as_f64)
                    .unwrap_or(self.viewport.1 as f64);
                Some((0.0, 0.0, w.ceil(), h.ceil()))
            }
            (None, false) => None,
        };
        if let Some((x, y, w, h)) = clip {
            p.clip = Some(Viewport {
                x,
                y,
                width: w.max(1.0),
                height: h.max(1.0),
                scale: 1.0,
            });
            p.capture_beyond_viewport = Some(true);
        }
        let shot = tokio::time::timeout(Duration::from_secs(20), self.send("Page.screenshot", p))
            .await
            .map_err(|_| ToolError::timeout("Page.screenshot: Timeout 20000ms exceeded."))??;
        let data = shot.get("data").and_then(Value::as_str).unwrap_or("");
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| {
                ToolError::error(format!("Page.screenshot: the image isn't readable ({e})"))
            })
    }

    // ------------------------------------------------------------ elements

    async fn element(&self, r: i64, action: &str, arg: Value) -> Result<Value, ToolError> {
        let v = self
            .call_js(ELEMENT_JS, &[json!(r), json!(action), arg])
            .await?;
        if v.get("missing").is_some() {
            return Err(missing(r));
        }
        if let Some(e) = v.get("error").and_then(Value::as_str) {
            return Err(ToolError::error(format!("Error: {e}")));
        }
        Ok(v)
    }

    /// Whether element `ref` is on the page.
    pub async fn has(&self, r: i64) -> Result<(), ToolError> {
        self.element(r, "text", Value::Null).await.map(|_| ())
    }

    /// Retries `action` until it stops answering `{"wait": why}`, up to `limit`.
    async fn when_ready(
        &self,
        r: i64,
        op: &str,
        action: &str,
        arg: Value,
        limit: Duration,
    ) -> Result<Value, ToolError> {
        let deadline = Instant::now() + limit;
        loop {
            let v = self.element(r, action, arg.clone()).await;
            let v = match v {
                Err(e) if e.message.contains("Execution context was destroyed") => {
                    json!({"wait": "on a page that is loading"})
                }
                other => other?,
            };
            let Some(why) = v.get("wait").and_then(Value::as_str) else {
                return Ok(v);
            };
            if Instant::now() >= deadline {
                return Err(ToolError::timeout(format!(
                    "Locator.{op}: Timeout {}ms exceeded (element [{r}] is {why})",
                    limit.as_millis()
                )));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn mouse(
        &self,
        kind: DispatchMouseEventType,
        x: f64,
        y: f64,
        button: Option<MouseButton>,
        clicks: i64,
    ) -> Result<(), ToolError> {
        let mut p = DispatchMouseEventParams::new(kind, x, y);
        if let Some(b) = button {
            p.button = Some(b);
            p.click_count = Some(clicks);
        }
        self.send("Input.dispatchMouseEvent", p).await.map(|_| ())
    }

    /// Clicks element `ref` in its middle, once it is visible, enabled and nothing covers it.
    pub async fn click(&self, r: i64, button: &str, double: bool) -> Result<(), ToolError> {
        let op = if double { "dblclick" } else { "click" };
        let p = self
            .when_ready(r, op, "point", json!(true), Duration::from_secs(10))
            .await?;
        let (x, y) = (
            p["x"].as_f64().unwrap_or(0.0),
            p["y"].as_f64().unwrap_or(0.0),
        );
        let b = match button {
            "right" => MouseButton::Right,
            "middle" => MouseButton::Middle,
            _ => MouseButton::Left,
        };
        self.mouse(DispatchMouseEventType::MouseMoved, x, y, None, 0)
            .await?;
        for n in 1..=if double { 2 } else { 1 } {
            self.mouse(
                DispatchMouseEventType::MousePressed,
                x,
                y,
                Some(b.clone()),
                n,
            )
            .await?;
            self.mouse(
                DispatchMouseEventType::MouseReleased,
                x,
                y,
                Some(b.clone()),
                n,
            )
            .await?;
        }
        Ok(())
    }

    pub async fn hover(&self, r: i64) -> Result<(), ToolError> {
        let p = self
            .when_ready(r, "hover", "point", json!(false), Duration::from_secs(10))
            .await?;
        self.mouse(
            DispatchMouseEventType::MouseMoved,
            p["x"].as_f64().unwrap_or(0.0),
            p["y"].as_f64().unwrap_or(0.0),
            None,
            0,
        )
        .await
    }

    /// Replaces the text of a text box (Playwright's `fill`).
    pub async fn fill(&self, r: i64, text: &str) -> Result<(), ToolError> {
        let v = self
            .when_ready(r, "fill", "fill", json!(text), Duration::from_secs(10))
            .await?;
        if v.get("done").is_some() {
            return Ok(());
        }
        if text.is_empty() {
            self.press("Delete").await
        } else {
            self.send("Input.insertText", InsertTextParams::new(text))
                .await
                .map(|_| ())
        }
    }

    pub async fn focus(&self, r: i64) -> Result<(), ToolError> {
        self.element(r, "focus", Value::Null).await.map(|_| ())
    }

    pub async fn select(&self, r: i64, option: &str) -> Result<(), ToolError> {
        match self
            .when_ready(
                r,
                "select_option",
                "select",
                json!(option),
                Duration::from_secs(5),
            )
            .await
        {
            Err(e) if e.kind == "TimeoutError" && e.message.contains("without the option") => {
                Err(ToolError::timeout(format!(
                    "Locator.select_option: Timeout 5000ms exceeded (element [{r}] has no option {})",
                    pyfmt::repr_str(option)
                )))
            }
            other => other.map(|_| ()),
        }
    }

    pub async fn set_checked(&self, r: i64, checked: bool) -> Result<(), ToolError> {
        let now = self.element(r, "checked", Value::Null).await?;
        if now["checked"].as_bool() == Some(checked) {
            return Ok(());
        }
        self.click(r, "left", false).await?;
        let after = self.element(r, "checked", Value::Null).await?;
        if after["checked"].as_bool() != Some(checked) {
            return Err(ToolError::error(
                "Clicking the checkbox did not change its state",
            ));
        }
        Ok(())
    }

    pub async fn scroll_into_view(&self, r: i64) -> Result<(), ToolError> {
        self.element(r, "scroll", Value::Null).await.map(|_| ())
    }

    pub async fn inner_text(&self, r: i64) -> Result<String, ToolError> {
        let v = self.element(r, "text", Value::Null).await?;
        Ok(v["text"].as_str().unwrap_or("").to_string())
    }

    /// The element's box in page coordinates, scrolled into view first.
    pub async fn rect(&self, r: i64) -> Result<(f64, f64, f64, f64), ToolError> {
        let v = self.element(r, "rect", Value::Null).await?;
        let f = |k: &str| v[k].as_f64().unwrap_or(0.0);
        Ok((f("x"), f("y"), f("w"), f("h")))
    }

    // ------------------------------------------------------------ keyboard and mouse

    async fn key_event(
        &self,
        kind: DispatchKeyEventType,
        k: &keys::Key,
        modifiers: i64,
        text: Option<&str>,
    ) -> Result<(), ToolError> {
        let mut p = DispatchKeyEventParams::new(kind);
        p.modifiers = Some(modifiers);
        p.key = Some(k.key.clone());
        p.code = Some(k.code.clone());
        p.windows_virtual_key_code = Some(k.key_code);
        if let Some(t) = text {
            p.text = Some(t.to_string());
            p.unmodified_text = Some(t.to_string());
        }
        self.send("Keyboard.press", p).await.map(|_| ())
    }

    /// Presses a key or a combination (`"Control+a"`).
    pub async fn press(&self, combo: &str) -> Result<(), ToolError> {
        let (mods, key) = keys::combo(combo)?;
        let mut mask = 0;
        for m in &mods {
            mask |= keys::modifier_bit(&m.key).unwrap_or(0);
            self.key_event(DispatchKeyEventType::RawKeyDown, m, mask, None)
                .await?;
        }
        // With Control, Alt or Meta held a key is a command, not text.
        let text = key.text.as_deref().filter(|_| mask & 0b111 == 0);
        let down = if text.is_some() {
            DispatchKeyEventType::KeyDown
        } else {
            DispatchKeyEventType::RawKeyDown
        };
        self.key_event(down, &key, mask, text).await?;
        self.key_event(DispatchKeyEventType::KeyUp, &key, mask, None)
            .await?;
        for m in mods.iter().rev() {
            mask &= !keys::modifier_bit(&m.key).unwrap_or(0);
            self.key_event(DispatchKeyEventType::KeyUp, m, mask, None)
                .await?;
        }
        Ok(())
    }

    /// Types text a character at a time, `delay` apart (Playwright's `press_sequentially`).
    pub async fn type_text(&self, text: &str, delay: Duration) -> Result<(), ToolError> {
        for c in text.chars() {
            match c {
                '\n' | '\r' => self.press("Enter").await?,
                '\t' => self.press("Tab").await?,
                c if c.is_ascii_graphic() || c == ' ' => {
                    let k =
                        keys::key(&c.to_string(), false).expect("a printable character is a key");
                    let s = c.to_string();
                    self.key_event(DispatchKeyEventType::KeyDown, &k, 0, Some(&s))
                        .await?;
                    self.key_event(DispatchKeyEventType::KeyUp, &k, 0, None)
                        .await?;
                }
                c => {
                    self.send("Input.insertText", InsertTextParams::new(c.to_string()))
                        .await?;
                }
            }
            tokio::time::sleep(delay).await;
        }
        Ok(())
    }

    pub async fn wheel(&self, x: f64, y: f64, dx: f64, dy: f64) -> Result<(), ToolError> {
        self.mouse(DispatchMouseEventType::MouseMoved, x, y, None, 0)
            .await?;
        let mut p = DispatchMouseEventParams::new(DispatchMouseEventType::MouseWheel, x, y);
        p.delta_x = Some(dx);
        p.delta_y = Some(dy);
        self.send("Mouse.wheel", p).await.map(|_| ())
    }

    // ------------------------------------------------------------ the tab itself

    /// Back or forward in the tab's history; `false` when there is nowhere to go.
    pub async fn history(&self, back: bool) -> Result<bool, ToolError> {
        let op = if back {
            "Page.go_back"
        } else {
            "Page.go_forward"
        };
        let h = self
            .cdp
            .call(
                Some(&self.session_id),
                "Page.getNavigationHistory",
                json!({}),
            )
            .await;
        let h = h.map_err(|e| self.fail(op, e))?;
        let i = h.get("currentIndex").and_then(Value::as_i64).unwrap_or(0);
        let entries = h
            .get("entries")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let j = if back { i - 1 } else { i + 1 };
        let Some(entry) = (j >= 0).then(|| entries.get(j as usize)).flatten() else {
            return Ok(false);
        };
        let id = entry.get("id").and_then(Value::as_i64).unwrap_or(0);
        self.send(op, NavigateToHistoryEntryParams::new(id)).await?;
        Ok(true)
    }

    pub async fn reload(&self) -> Result<(), ToolError> {
        self.send("Page.reload", ReloadParams::default())
            .await
            .map(|_| ())
    }

    pub async fn bring_to_front(&self) -> Result<(), ToolError> {
        self.send("Page.bring_to_front", BringToFrontParams::default())
            .await
            .map(|_| ())
    }

    pub async fn close(&self) -> Result<(), ToolError> {
        let r = self
            .cdp
            .send(None, CloseTargetParams::new(self.target_id.clone()))
            .await;
        self.mark_closed();
        r.map(|_| ()).map_err(|e| self.fail("Page.close", e))
    }
}
