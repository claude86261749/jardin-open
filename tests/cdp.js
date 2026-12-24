// Minimal Chromium DevTools Protocol driver (zero npm dependencies; uses Node's built-in WebSocket
// and the Chromium from PATH / JARDIN_CHROMIUM, as tests/test_code_ui.js does).
"use strict";
const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawn, execFileSync } = require("child_process");

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const NET = {
  lan: null,
  "fast-3g": { latency: 150, downloadThroughput: 1.6e6 / 8, uploadThroughput: 750e3 / 8 },
  "slow-3g": { latency: 400, downloadThroughput: 400e3 / 8, uploadThroughput: 400e3 / 8 },
  "2g": { latency: 300, downloadThroughput: 250e3 / 8, uploadThroughput: 50e3 / 8 },
};

function findChromium() {
  if (process.env.JARDIN_CHROMIUM && fs.existsSync(process.env.JARDIN_CHROMIUM)) {
    return process.env.JARDIN_CHROMIUM;
  }
  return execFileSync("sh", ["-c", "command -v chromium || command -v chromium-browser || command -v google-chrome"], { encoding: "utf8" }).trim();
}

async function launch(opts = {}) {
  const {
    viewport = { width: 1280, height: 800 },
    mobile = false,
    touch = false,
    colorScheme = null,
    reducedMotion = null,
    network = null,
    initScripts = [],
    initialUrl = "about:blank",
  } = opts;
  const bin = findChromium();
  const profileDir = fs.mkdtempSync(path.join(os.tmpdir(), "jardin-cdp-"));
  const proc = spawn(bin, [
    "--headless=new",
    "--disable-gpu",
    "--no-sandbox",
    "--no-first-run",
    "--disable-dev-shm-usage",
    "--remote-debugging-port=0",
    `--user-data-dir=${profileDir}`,
    `--window-size=${viewport.width},${viewport.height}`,
    initialUrl,
  ], { stdio: ["ignore", "ignore", "pipe"] });

  let stderrBuf = "";
  const wsUrl = await new Promise((ok, fail) => {
    const t = setTimeout(() => fail(new Error(`Chromium didn't start: ${stderrBuf.slice(-1000)}`)), 30_000);
    proc.stderr.on("data", (c) => {
      const s = c.toString();
      if (stderrBuf.length < 4096) stderrBuf += s;
      const m = s.match(/DevTools listening on (ws:\/\/\S+)/);
      if (m) { clearTimeout(t); ok(m[1]); }
    });
    proc.on("exit", (code) => { clearTimeout(t); fail(new Error(`Chromium exited ${code}: ${stderrBuf.slice(-1000)}`)); });
  });

  const ws = new WebSocket(wsUrl);
  await new Promise((ok, fail) => {
    ws.addEventListener("open", ok, { once: true });
    ws.addEventListener("error", (e) => fail(new Error(`CDP ws error: ${e.message || e}`)), { once: true });
  });

  let seq = 0;
  const pending = new Map();
  const listeners = new Map();
  const errors = [];
  const consoleErrors = [];
  const requests = new Map();

  ws.addEventListener("message", (ev) => {
    const m = JSON.parse(ev.data);
    if (m.id && pending.has(m.id)) {
      const p = pending.get(m.id);
      pending.delete(m.id);
      m.error ? p.fail(new Error(`${p.method}: ${m.error.message}`)) : p.ok(m.result);
      return;
    }
    if (m.method === "Runtime.exceptionThrown") {
      errors.push(m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text);
    } else if (m.method === "Runtime.consoleAPICalled" && m.params.type === "error") {
      const txt = (m.params.args || []).map((a) => a.description || a.value || "").join(" ");
      consoleErrors.push(txt);
    } else if (m.method === "Network.requestWillBeSent") {
      requests.set(m.params.requestId, {
        url: m.params.request.url,
        method: m.params.request.method,
        encodedBytes: 0,
        status: null,
        headers: {},
      });
    } else if (m.method === "Network.responseReceived") {
      const r = requests.get(m.params.requestId);
      if (r) {
        r.status = m.params.response.status;
        r.mimeType = m.params.response.mimeType;
        r.headers = Object.fromEntries(Object.entries(m.params.response.headers || {}).map(([k, v]) => [k.toLowerCase(), v]));
      }
    } else if (m.method === "Network.dataReceived") {
      const r = requests.get(m.params.requestId);
      if (r) r.encodedBytes += m.params.encodedDataLength || 0;
    } else if (m.method === "Network.loadingFinished") {
      const r = requests.get(m.params.requestId);
      if (r && m.params.encodedDataLength != null && m.params.encodedDataLength > r.encodedBytes) {
        r.encodedBytes = m.params.encodedDataLength;
      }
    }
    const fns = listeners.get(m.method);
    if (fns) for (const fn of [...fns]) fn(m.params);
  });

  const send = (method, params = {}, sid = sessionId, ms = 60_000) => {
    const stack = new Error().stack;
    return new Promise((ok, fail) => {
      const id = ++seq;
      const t = setTimeout(() => {
        pending.delete(id);
        const err = new Error(`${method}: timed out after ${ms} ms`);
        err.stack = `${err.message}\n${stack.split("\n").slice(2).join("\n")}`;
        fail(err);
      }, ms);
      pending.set(id, { method, ok: (v) => { clearTimeout(t); ok(v); }, fail: (e) => { clearTimeout(t); fail(e); } });
      ws.send(JSON.stringify({ id, method, params, ...(sid ? { sessionId: sid } : {}) }));
    });
  };

  let sessionId = null;
  for (let i = 0; i < 100 && !sessionId; i++) {
    const { targetInfos } = await send("Target.getTargets", {}, null);
    const tab = targetInfos.find((t) => t.type === "page");
    if (tab) {
      sessionId = (await send("Target.attachToTarget", { targetId: tab.targetId, flatten: true }, null)).sessionId;
    } else {
      await sleep(100);
    }
  }
  if (!sessionId) throw new Error("Chromium opened no page target");

  await send("Runtime.enable");
  await send("Page.enable");
  await send("Network.enable");
  // Let the initial navigation settle before sending Runtime.evaluate probes (Chromium 158
  // headless can stall its CDP eval queue if polled immediately during initial document load).
  await sleep(250);
  const features = [];
  if (colorScheme) features.push({ name: "prefers-color-scheme", value: colorScheme });
  if (reducedMotion) features.push({ name: "prefers-reduced-motion", value: reducedMotion });
  if (features.length) await send("Emulation.setEmulatedMedia", { features });

  const netCfg = typeof network === "string" ? NET[network] : network;
  if (netCfg) {
    await send("Network.emulateNetworkConditions", { offline: false, ...netCfg });
  }
  for (const sc of initScripts) {
    const src = typeof sc === "function" ? `(${sc.toString()})();` : sc;
    await send("Page.addScriptToEvaluateOnNewDocument", { source: src });
  }

  const page = {
    errors,
    consoleErrors,
    requests,
    send,
    on(method, fn) {
      if (!listeners.has(method)) listeners.set(method, new Set());
      listeners.get(method).add(fn);
      return () => listeners.get(method)?.delete(fn);
    },
    async setNetwork(profile) {
      const cfg = typeof profile === "string" ? NET[profile] : profile;
      await send("Network.emulateNetworkConditions", cfg ? { offline: false, ...cfg } : { offline: false, latency: 0, downloadThroughput: -1, uploadThroughput: -1 });
    },
    async clearCache() {
      await send("Network.clearBrowserCache");
    },
    resetRequests() {
      requests.clear();
    },
    bytesFor(re) {
      let sum = 0;
      for (const r of requests.values()) if (re.test(r.url)) sum += r.encodedBytes || 0;
      return sum;
    },
    async addInitScript(fn, arg) {
      const src = typeof fn === "function"
        ? `(${fn.toString()})(${arg === undefined ? "" : JSON.stringify(arg)});`
        : fn;
      await send("Page.addScriptToEvaluateOnNewDocument", { source: src });
    },
    async goto(url, ms = 15_000) {
      await send("Runtime.evaluate", { expression: `setTimeout(() => { location.href = ${JSON.stringify(url)}; }, 0); true` }, sessionId, ms);
    },
    async eval(fnOrExpr, arg, ms = 15_000) {
      const expression = typeof fnOrExpr === "function"
        ? `(${fnOrExpr.toString()})(${arg === undefined ? "" : JSON.stringify(arg)})`
        : fnOrExpr;
      const r = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true }, sessionId, ms);
      if (r.exceptionDetails) {
        throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text);
      }
      if (r.result.unserializableValue === "-0") return 0;
      return r.result.value;
    },
    async until(fnOrExpr, arg, what = "condition", ms = 60_000) {
      const end = Date.now() + ms;
      for (;;) {
        try {
          const v = await page.eval(fnOrExpr, arg, Math.min(5_000, Math.max(1_000, end - Date.now())));
          if (v) return v;
        } catch { /* navigating or not ready */ }
        if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
        await sleep(200);
      }
    },
    async waitForSelector(sel, ms = 60_000) {
      return page.until((s) => !!document.querySelector(s), sel, `selector ${sel}`, ms);
    },
    async frames(n = 2) {
      await page.eval((count) => new Promise((r) => {
        const step = (k) => (k > 0 ? requestAnimationFrame(() => step(k - 1)) : r(true));
        step(count);
      }), n);
    },
    async fill(sel, text) {
      await page.eval(({ s, t }) => {
        const el = document.querySelector(s);
        if (!el) throw new Error(`fill: no element ${s}`);
        el.focus();
        el.value = t;
        el.dispatchEvent(new Event("input", { bubbles: true }));
        el.dispatchEvent(new Event("change", { bubbles: true }));
        return true;
      }, { s: sel, t: text });
    },
    async click(sel) {
      await page.eval((s) => {
        const el = document.querySelector(s);
        if (!el) throw new Error(`click: no element ${s}`);
        el.click();
        return true;
      }, sel);
    },
    async pressKey(key) {
      const map = {
        Tab: { key: "Tab", code: "Tab", windowsVirtualKeyCode: 9 },
        Enter: { key: "Enter", code: "Enter", windowsVirtualKeyCode: 13 },
        Escape: { key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 },
      };
      const k = map[key] || { key };
      await send("Input.dispatchKeyEvent", { type: "keyDown", ...k });
      await send("Input.dispatchKeyEvent", { type: "keyUp", ...k });
    },
    async screenshot(filePath) {
      const r = await send("Page.captureScreenshot", { format: "png" });
      fs.mkdirSync(path.dirname(filePath), { recursive: true });
      fs.writeFileSync(filePath, Buffer.from(r.data, "base64"));
    },
    async close() {
      try { ws.close(); } catch {}
      try { proc.kill("SIGTERM"); } catch {}
      await sleep(100);
      try { proc.kill("SIGKILL"); } catch {}
      try { fs.rmSync(profileDir, { recursive: true, force: true }); } catch {}
    },
  };
  return page;
}

module.exports = { launch, NET, sleep };
