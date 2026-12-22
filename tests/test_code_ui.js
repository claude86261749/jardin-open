// A code session's Google access and connected sessions in the UI, in headless Chromium against
// the server with a stand-in for Google's token endpoint:
// - Settings › Accounts › Google: connecting a sign-in through the form leaves no token in the
//   page or the browser's storage, what it allows shows, the access token for you shows once and
//   goes, the services pick their sign-ins, new pi sessions get the defaults, and a session's chips
//   switch Drive and Colab;
// - Connected sessions: you connect two pi sessions from one's panel, see what's between them, and
//   disconnect them.
//
//   nix develop -c cargo build -p jardin-server
//   nix develop -c node tests/test_code_ui.js target/debug/jardin [screenshots-folder]
//
// With JARDIN_UI_UNDER=/studio/, the browser reaches Jardin under that path, through a proxy that
// takes the path off as nixbox's gateway does (WebSockets too), and answers 404 to anything outside
// it: the same checks, and that the page asked for nothing outside its path.
//
// Drives Chromium over the DevTools protocol (no Playwright needed).
"use strict";
const assert = require("assert");
const fs = require("fs");
const http = require("http");
const net = require("net");
const os = require("os");
const path = require("path");
const { spawn, execFileSync } = require("child_process");

const BIN = process.argv[2];
const SHOTS = process.argv[3] || null;
if (!BIN) { console.error("usage: node tests/test_code_ui.js <jardin> [screenshots-folder]"); process.exit(2); }
let PORT = 0; // a free one, below
let BASE = "";
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "jardin-google-ui-"));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const DRIVE_REFRESH = "1//0gUiDriveRefresh";
const COLAB_REFRESH = "1//0gUiColabRefresh";
const COLAB_SECRET = "GOCSPX-ui-colab-secret";
const UNDER = process.env.JARDIN_UI_UNDER || null;
if (UNDER && !/^\/[^/]+(\/[^/]+)*\/$/.test(UNDER)) { console.error("JARDIN_UI_UNDER: a path such as /studio/"); process.exit(2); }

// ------------------------------------------------------------ Jardin under a path (JARDIN_UI_UNDER)
// As nixbox's gateway: the path taken off, the rest passed on (WebSockets too), a redirect to a path
// of Jardin's kept under it; anything outside it is refused, and noted.
const outside = [];
function underPath(port) {
  const strip = (url) => (url.startsWith(UNDER) ? "/" + url.slice(UNDER.length) : null);
  const proxy = http.createServer((req, res) => {
    const target = strip(req.url);
    if (target === null) { outside.push(`${req.method} ${req.url}`); res.writeHead(404); return res.end(); }
    // Each answer read whole from Jardin, then sent whole (small page files; WebSockets stream below).
    const up = http.request({ host: "127.0.0.1", port, method: req.method, path: target, headers: req.headers, agent: false }, (r) => {
      const chunks = [];
      r.on("data", (c) => chunks.push(c));
      r.on("end", () => {
        const body = Buffer.concat(chunks);
        const headers = { ...r.headers, "content-length": String(body.length) };
        delete headers["transfer-encoding"];
        if (headers.location?.startsWith("/")) headers.location = UNDER.slice(0, -1) + headers.location;
        res.writeHead(r.statusCode, headers);
        res.end(body);
      });
      r.on("error", () => res.destroy());
    });
    up.on("error", () => { res.writeHead(502); res.end(); });
    req.pipe(up);
  });
  proxy.on("upgrade", (req, sock, head) => {
    const target = strip(req.url);
    if (target === null) { outside.push(`${req.method} ${req.url}`); return sock.destroy(); }
    const up = net.connect(port, "127.0.0.1", () => {
      let lines = `${req.method} ${target} HTTP/1.1\r\n`;
      for (let i = 0; i < req.rawHeaders.length; i += 2) lines += `${req.rawHeaders[i]}: ${req.rawHeaders[i + 1]}\r\n`;
      up.write(lines + "\r\n");
      up.write(head);
      sock.pipe(up);
      up.pipe(sock);
    });
    up.on("error", () => sock.destroy());
    sock.on("error", () => up.destroy());
  });
  return proxy;
}

// ------------------------------------------------------------ Google's token endpoint
let minted = 0;
const google = http.createServer((req, res) => {
  let body = "";
  req.on("data", (c) => { body += c; });
  req.on("end", () => {
    const json = (code, v) => { res.writeHead(code, { "content-type": "application/json" }); res.end(JSON.stringify(v)); };
    if (req.url === "/about") return json(200, { user: { emailAddress: "you@example.com" } });
    const form = new URLSearchParams(body);
    const scope = { [DRIVE_REFRESH]: "https://www.googleapis.com/auth/drive", [COLAB_REFRESH]: "https://www.googleapis.com/auth/colaboratory" }[form.get("refresh_token")];
    if (!scope) return json(400, { error: "invalid_grant", error_description: "Token has been expired or revoked." });
    minted++;
    json(200, { access_token: `ya29.ui-${minted}`, expires_in: 3599, scope, token_type: "Bearer" });
  });
});

async function api(key, method, p, body) {
  const r = await fetch(BASE + p, { method, headers: { authorization: `Bearer ${key}`, "content-type": "application/json" },
    body: body ? JSON.stringify(body) : undefined });
  const t = await r.text();
  if (!r.ok) throw new Error(`${method} ${p}: ${r.status} ${t}`);
  return t ? JSON.parse(t) : null;
}

// ------------------------------------------------------------ Chromium, over the DevTools protocol
// The page opens at `url` itself: a tab created blank and sent navigating over DevTools sometimes
// never finishes loading in this Chromium.
async function chromium(url) {
  const bin = execFileSync("sh", ["-c", "command -v chromium || command -v chromium-browser"]).toString().trim();
  const proc = spawn(bin, ["--headless=new", "--no-sandbox", "--disable-gpu", "--no-first-run", "--remote-debugging-port=0",
    `--user-data-dir=${path.join(tmp, "chromium")}`, "--window-size=1280,900", url], { stdio: ["ignore", "ignore", "pipe"] });
  const wsUrl = await new Promise((ok, fail) => {
    let buf = "";
    proc.stderr.on("data", (c) => { buf += c; const m = buf.match(/DevTools listening on (ws:\/\/\S+)/); if (m) ok(m[1]); });
    setTimeout(() => fail(new Error(`Chromium didn't start: ${buf}`)), 30_000);
  });
  const ws = new WebSocket(wsUrl);
  await new Promise((ok) => ws.addEventListener("open", ok));
  let seq = 0;
  const pending = new Map();
  const errors = [];
  const waiting = []; // [method, resolve]: the next event of that kind
  const next = (method) => new Promise((ok) => waiting.push([method, ok]));
  ws.addEventListener("message", (ev) => {
    const m = JSON.parse(ev.data);
    if (m.id && pending.has(m.id)) {
      const p = pending.get(m.id); pending.delete(m.id);
      m.error ? p.fail(new Error(m.error.message)) : p.ok(m.result);
    } else if (m.method === "Runtime.exceptionThrown") {
      errors.push(m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text);
    }
    if (m.method) for (let i = waiting.length - 1; i >= 0; i--) if (waiting[i][0] === m.method) waiting.splice(i, 1)[0][1](m.params);
  });
  // Every call answered within 30 s (or what it's given), or it fails.
  const send = (method, params = {}, sessionId, ms = 30_000) => new Promise((ok, fail) => {
    const id = ++seq;
    const t = setTimeout(() => { pending.delete(id); fail(new Error(`${method}: no answer`)); }, ms);
    pending.set(id, { ok: (v) => { clearTimeout(t); ok(v); }, fail: (e) => { clearTimeout(t); fail(e); } });
    ws.send(JSON.stringify({ id, method, params, sessionId }));
  });
  let sessionId;
  for (let i = 0; i < 100 && !sessionId; i++) {
    const { targetInfos } = await send("Target.getTargets");
    const tab = targetInfos.find((t) => t.type === "page");
    if (tab) sessionId = (await send("Target.attachToTarget", { targetId: tab.targetId, flatten: true })).sessionId;
    else await sleep(100);
  }
  if (!sessionId) throw new Error("Chromium opened no page");
  await send("Runtime.enable", {}, sessionId);
  await send("Page.enable", {}, sessionId);
  const page = {
    errors,
    async phone(width, height = 780) {
      await send("Emulation.setTouchEmulationEnabled", { enabled: true }, sessionId);
      await send("Emulation.setDeviceMetricsOverride", { width, height, mobile: true, deviceScaleFactor: 1 }, sessionId);
      await page.eval("new Promise(r => requestAnimationFrame(() => requestAnimationFrame(() => r(true))))");
    },
    async eval(expr, ms = 3_000) {
      const r = await send("Runtime.evaluate", { expression: expr, awaitPromise: true, returnByValue: true }, sessionId, ms);
      if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text);
      return r.result.value;
    },
    // Asks again until it holds; a question not answered in 3 s (asked while the page is going,
    // it may never be) is asked again.
    async until(expr, what, ms = 15_000) {
      const end = Date.now() + ms;
      for (;;) {
        try { const v = await page.eval(expr, 3_000); if (v) return v; } catch { /* not yet */ }
        if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
        await sleep(100);
      }
    },
    // A picture for people (with the screenshots folder), the Google card scrolled into view.
    async shot(name) {
      if (!SHOTS) return;
      // Toasts gone, so the picture shows the page.
      await page.until(`![...document.querySelectorAll(".toast")].some((t) => t.offsetParent)`, "the toasts to go", 8_000).catch(() => {});
      // This headless Chromium lays out the 500/600 weights of the bundled font as zero-width text (no
      // bold text at all); the pictures take weight 400 for everything.
      await page.eval(`(() => { if (document.getElementById("shot-fonts")) return true; const st = document.createElement("style"); st.id = "shot-fonts";
        st.textContent = "* { font-weight: 400 !important; }"; document.head.appendChild(st); return true; })()`);
      await page.eval(`(() => { const g = document.querySelector("#code-google"); if (g) g.scrollIntoView({ block: "start" }); else document.querySelector(".links-card")?.scrollIntoView({ block: "center" }); return true; })()`);
      await page.eval("Promise.race([document.fonts.ready.then(() => true), new Promise((r) => setTimeout(() => r(true), 2000))])");
      await sleep(200);
      const r = await send("Page.captureScreenshot", { format: "png" }, sessionId);
      fs.mkdirSync(SHOTS, { recursive: true });
      fs.writeFileSync(path.join(SHOTS, `${name}.png`), Buffer.from(r.data, "base64"));
    },
  };
  return { page, close: () => { try { ws.close(); } catch { /* gone */ } proc.kill("SIGKILL"); } };
}

// Sets a field's value as typing does, and clicks: in the page.
const SET = `(el, v) => { el.value = v; el.dispatchEvent(new Event("input", { bubbles: true })); el.dispatchEvent(new Event("change", { bubbles: true })); }`;
// The topmost dialog (one opened from another stacks on it).
const TOP = `[...document.querySelectorAll("#modal-root .modal")].at(-1)`;
const topButton = (text) => `[...${TOP}.querySelectorAll("button")].find((b) => b.textContent.trim() === ${JSON.stringify(text)})`;
const button = (scope, text) => `[...document.querySelectorAll(${JSON.stringify(scope + " button")})].find((b) => b.textContent.trim() === ${JSON.stringify(text)})`;
// Every value the page holds that a token could be in: the DOM, field values, the browser's storage.
const PAGE_TEXT = `[document.documentElement.outerHTML, ...[...document.querySelectorAll("input,textarea")].map((e) => e.value),
  JSON.stringify({ ...localStorage }), JSON.stringify({ ...sessionStorage })].join("\\n")`;

(async () => {
  PORT = await new Promise((ok) => { const s = net.createServer(); s.listen(0, "127.0.0.1", () => { const p = s.address().port; s.close(() => ok(p)); }); });
  BASE = `http://127.0.0.1:${PORT}`;
  await new Promise((ok) => google.listen(0, "127.0.0.1", ok));
  const gport = google.address().port;
  const data = path.join(tmp, "data");
  const server = spawn(BIN, [], {
    env: { ...process.env, JARDIN_DATA: data, PORT: String(PORT), JARDIN_UI: path.join(__dirname, "..", "ui"),
      JARDIN_GOOGLE_TOKEN_URL: `http://127.0.0.1:${gport}/token`, JARDIN_GOOGLE_DRIVE_ABOUT_URL: `http://127.0.0.1:${gport}/about` },
    stdio: ["ignore", "ignore", "pipe"],
  });
  let serverLog = "";
  server.stderr.on("data", (c) => { serverLog += c; });
  let failures = 0;
  const check = async (name, fn) => {
    try { await fn(); console.log(`ok   ${name}`); }
    catch (e) { failures++; console.log(`FAIL ${name}\n     ${e.stack || e.message}`); }
  };
  let browser, proxy;
  try {
    let key = null;
    for (let i = 0; i < 160 && !key; i++) {
      try { key = fs.readFileSync(path.join(data, "signin-url"), "utf8").trim().split("key=")[1]; } catch { await sleep(250); }
    }
    assert.ok(key, `the server wrote its sign-in link\n${serverLog.slice(-2000)}`);
    for (let i = 0; i < 60; i++) { try { await api(key, "GET", "/api/google"); break; } catch { await sleep(250); } }

    // Where the browser finds Jardin: at the root, or under JARDIN_UI_UNDER through the proxy.
    let site = BASE;
    if (UNDER) {
      proxy = underPath(PORT);
      await new Promise((ok) => proxy.listen(0, "127.0.0.1", ok));
      site = `http://127.0.0.1:${proxy.address().port}${UNDER.slice(0, -1)}`;
      console.log(`note the browser reaches Jardin under ${UNDER}`);
    }
    browser = await chromium(`${site}/?key=${key}`);
    const page = browser.page;
    await page.until(`typeof Code !== "undefined" && typeof openPrefs === "function" && !!document.querySelector("#app")`, "the app", 30_000);
    await sleep(500);

    await check("Settings › Accounts has the Google card, empty", async () => {
      await page.eval(`openPrefs("accounts")`);
      await page.until(`document.querySelector("#code-google .google-add textarea")`, "the Google card");
      const t = await page.eval(`document.querySelector("#code-google").textContent`);
      assert.match(t, /No Google sign-in yet/);
      assert.match(t, /never shows it again/);
      await page.shot("1-empty");
    });

    await check("a refused token: Google's reason shows, nothing is kept", async () => {
      await page.eval(`(${SET})(document.querySelector("#code-google .google-add textarea"), "1//0gNotKnown")`);
      await page.eval(`${button("#code-google .google-add", "Connect")}.click()`);
      await page.until(`[...document.querySelectorAll(".toast")].some((t) => /expired or revoked/.test(t.textContent))`, "the error");
      assert.deepStrictEqual((await api(key, "GET", "/api/google")).credentials, []);
    });

    await check("connecting rclone's token through the form", async () => {
      const token = JSON.stringify({ access_token: "ya29.pasted-old", token_type: "Bearer", refresh_token: DRIVE_REFRESH, expiry: "2026-12-20T21:00:00Z" });
      await page.eval(`(${SET})(document.querySelector("#code-google .google-add input[type=text]"), "Work Drive")`);
      await page.eval(`(${SET})(document.querySelector("#code-google .google-add textarea"), ${JSON.stringify(token)})`);
      await page.eval(`${button("#code-google .google-add", "Connect")}.click()`);
      await page.until(`/Work Drive/.test(document.querySelector("#code-google table")?.textContent || "")`, "the sign-in in the table");
      const row = await page.eval(`document.querySelector("#code-google table").textContent`);
      assert.match(row, /you@example\.com/);
      assert.match(row, /Drive \(every file: read, change, delete\)/);
      assert.match(row, /rclone's OAuth client/);
      await page.shot("2-drive");
    });

    await check("connecting Colab's credential, with its own client", async () => {
      const cred = JSON.stringify({ type: "authorized_user", client_id: "123-ui.apps.googleusercontent.com", client_secret: COLAB_SECRET, refresh_token: COLAB_REFRESH });
      await page.eval(`(${SET})(document.querySelector("#code-google .google-add input[type=text]"), "Colab")`);
      await page.eval(`(${SET})(document.querySelector("#code-google .google-add textarea"), ${JSON.stringify(cred)})`);
      await page.eval(`${button("#code-google .google-add", "Connect")}.click()`);
      await page.until(`[...document.querySelectorAll("#code-google tbody tr")].length === 2`, "the second sign-in");
      const g = await api(key, "GET", "/api/google");
      assert.strictEqual(g.use.drive, g.credentials[0].id, "Drive uses the first sign-in that allows it");
      assert.strictEqual(g.use.colab, g.credentials[1].id, "Colab too");
      assert.strictEqual(await page.eval(`document.querySelector("#code-google select[aria-label='Google Drive uses']").value`), g.use.drive);
      assert.strictEqual(await page.eval(`document.querySelector("#code-google select[aria-label='Colab uses']").value`), g.use.colab);
    });

    await check("no sign-in left in the page or the browser's storage", async () => {
      const all = await page.eval(PAGE_TEXT);
      for (const s of [DRIVE_REFRESH, COLAB_REFRESH, COLAB_SECRET, "ya29."]) assert.ok(!all.includes(s), `${s} is in the page`);
      const apiText = JSON.stringify(await api(key, "GET", "/api/google"));
      for (const s of [DRIVE_REFRESH, COLAB_REFRESH, COLAB_SECRET]) assert.ok(!apiText.includes(s), `${s} is in /api/google`);
    });

    await check("an access token for you: shown once, gone when closed", async () => {
      await page.eval(`[...document.querySelectorAll("#code-google tbody tr")][0].querySelector("button").click()`);
      await page.until(`document.querySelector("input.google-token")?.value.startsWith("ya29.ui-")`, "the token");
      await page.shot("3-access-token");
      await page.eval(`${topButton("Close")}.click()`);
      await sleep(300);
      assert.ok(!(await page.eval(PAGE_TEXT)).includes("ya29."), "the token stays in the page");
    });

    await check("new pi sessions start with Drive on, once you say so", async () => {
      await page.eval(`document.querySelector("#code-google input[aria-label='Google Drive on for new pi sessions']").click()`);
      await page.until(`document.querySelector("#code-google input[aria-label='Google Drive on for new pi sessions']")?.checked`, "the setting");
      for (let i = 0; i < 40 && !(await api(key, "GET", "/api/google")).use.pi_drive; i++) await sleep(100);
      const g = await api(key, "GET", "/api/google");
      assert.strictEqual(g.use.pi_drive, true);
      assert.strictEqual(g.use.pi_colab, false);
      await page.shot("4-settings");
    });

    // A pi account, a project, and a session made through the API without a Drive/Colab choice:
    // it gets the defaults.
    const piSrc = path.join(tmp, "pi-src/.pi/agent");
    fs.mkdirSync(piSrc, { recursive: true });
    fs.writeFileSync(path.join(piSrc, "auth.json"), JSON.stringify({ anthropic: { type: "api_key", key: "not-a-key" } }));
    await api(key, "POST", "/api/code/accounts/import", { folder: path.dirname(path.dirname(piSrc)), kind: "pi", label: "test" });
    await api(key, "POST", "/api/code/projects", { name: "p", description: "", repos: [] });
    const sess = await api(key, "POST", "/api/code/sessions", { title: "google", repos: [], project: "p", agent: "pi", start: false });

    await check("new sessions don't implicitly share GitHub or Exa credentials", async () => {
      assert.equal(!!sess.github, false);
      assert.equal(!!sess.exa, false);
    });
    await check("a new pi session gets the defaults: Drive on, Colab off", async () => {
      assert.strictEqual(sess.drive, 1);
      assert.strictEqual(sess.colab, 0);
      assert.deepStrictEqual(sess.declared.google, [{ service: "drive", access: "full" }]);
    });

    await check("the session's chips switch Colab on, and say what it runs with", async () => {
      await page.eval(`document.querySelector(".modal.prefs") && ${topButton("Close")}.click()`);
      await page.eval(`store("mode", "code"); Code.setMode("code"); location.hash = "#code/${sess.id}"`);
      await page.until(`[...document.querySelectorAll(".chip.google")].length === 2`, "the chips");
      const chips = await page.eval(`[...document.querySelectorAll(".chip.google")].map((c) => c.textContent.trim())`);
      assert.deepStrictEqual(chips, ["Drive: on", "Colab: off"]);
      assert.match(await page.eval(`document.querySelector(".runs-list").textContent`), /Google Drive: Jardin's tools, with access tokens from Jardin \(every file/);
      await page.eval(`[...document.querySelectorAll(".chip.google")][1].click()`);
      await page.until(`[...document.querySelectorAll(".chip.google")].map((c) => c.textContent.trim()).join() === "Drive: on,Colab: on"`, "Colab on");
      const s = await api(key, "GET", `/api/code/sessions/${sess.id}`);
      assert.strictEqual(s.colab, 1);
      assert.deepStrictEqual(s.declared.mcp, ["colab"]);
      assert.match(await page.eval(`document.querySelector(".runs-list").textContent`), /Colab: Google's MCP server/);
      await page.shot("5-session");
    });

    await check("a removed sign-in: the session's chip warns", async () => {
      const g = await api(key, "GET", "/api/google");
      await api(key, "DELETE", `/api/google/credentials/${g.use.colab}`);
      await page.until(`document.querySelector(".chip.google.warn")?.textContent.includes("Colab: on")`, "the warning");
    });

    await check("connecting two pi sessions from one's panel, and disconnecting them", async () => {
      const other = await api(key, "POST", "/api/code/sessions", { title: "Other", repos: [], project: "p", agent: "pi", start: false });
      await page.until(`[...document.querySelectorAll(".links-card .chip")].some((b) => b.textContent.includes("Connect"))`, "the card");
      assert.match(await page.eval(`document.querySelector(".runs-list").textContent`), /Can message the sessions you connect it to \(none yet\)/);
      await page.eval(`[...document.querySelectorAll(".links-card .chip")].find((b) => b.textContent.includes("Connect")).click()`);
      await page.until(`[...${TOP}.querySelectorAll("option")].some((o) => o.value === ${JSON.stringify(other.id)})`, "the picker");
      await page.eval(`(() => { const s = ${TOP}.querySelector("select"); s.value = ${JSON.stringify(other.id)}; })()`);
      await page.eval(`${topButton("Connect")}.click()`);
      await page.until(`document.querySelector(".links-list")?.textContent.includes("Other")`, "the connection");
      assert.match(await page.eval(`document.querySelector(".runs-list").textContent`), /Can message the sessions you connected it to: “Other”/);
      const s = await api(key, "GET", `/api/code/sessions/${sess.id}`);
      assert.deepStrictEqual(s.links.map((l) => l.id), [other.id]);
      const o = await api(key, "GET", `/api/code/sessions/${other.id}`);
      assert.deepStrictEqual(o.links.map((l) => l.id), [sess.id], "both ways");
      await page.shot("6-connected");
      await page.eval(`${button(".links-list", "Messages")}.click()`);
      await page.until(`${TOP}.textContent.includes("No messages between them yet")`, "the messages");
      await page.eval(`${topButton("Close")}.click()`);
      await page.eval(`${button(".links-list", "Disconnect")}.click()`);
      await page.until(`${TOP}?.textContent.includes("can't message each other any more")`, "the question");
      await page.eval(`${topButton("Disconnect")}.click()`);
      await page.until(`!document.querySelector(".links-list")`, "no connection");
      assert.deepStrictEqual((await api(key, "GET", `/api/code/sessions/${other.id}`)).links, []);
    });

    await check("New session offers Drive and Colab for pi, as the settings say", async () => {
      await page.eval(`Code.newSession()`);
      await page.until(`[...document.querySelectorAll(".modal select")].some((s) => [...s.options].some((o) => o.value === "pi"))`, "the dialog");
      await page.eval(`(() => { const s = [...document.querySelectorAll(".modal select")].find((s) => [...s.options].some((o) => o.value === "pi")); s.value = "pi"; s.dispatchEvent(new Event("change")); })()`);
      const boxes = await page.eval(`[...document.querySelectorAll(".modal label.check")].filter((l) => l.offsetParent && /^(Google Drive|Colab)/.test(l.textContent)).map((l) => [l.textContent.split(/\\s{2,}|Jardin|Google's|no sign/)[0].trim(), l.querySelector("input").checked, l.querySelector("input").disabled])`);
      assert.deepStrictEqual(boxes, [["Google Drive", true, false], ["Colab", false, true]]);
      await page.shot("7-new-session");
    });

    await check("Settings › Code edits the global system instruction", async () => {
      await page.eval(`openPrefs("code")`);
      await page.until(`document.querySelector("#code-system-instruction textarea")`, "the system instruction setting");
      const start = await page.eval(`document.querySelector("#code-system-instruction textarea").value`);
      assert.match(start, /Never merge or close on your own/);
      assert.match(await page.eval(`document.querySelector("#code-system-instruction").textContent`), /Global instructions for every code session/);
      await page.eval(`(${SET})(document.querySelector("#code-system-instruction textarea"), "Keep it brief.")`);
      await page.eval(`${button("#code-system-instruction", "Save")}.click()`);
      await page.until(`[...document.querySelectorAll(".toast")].some((t) => /Saved/.test(t.textContent))`, "the saved toast");
      const saved = await api(key, "GET", "/api/code/system-instruction");
      assert.strictEqual(saved.text, "Keep it brief.");
      assert.strictEqual(saved.warning, false);
      await page.eval(`document.dispatchEvent(new KeyboardEvent('keydown', {key:'Escape'}))`);
    });

    await check("phone: session, project, chat actions, status and run settings fit", async () => {
      const dismiss = `document.dispatchEvent(new KeyboardEvent('keydown', {key:'Escape'}))`;
      await page.eval(dismiss);
      const chat = await api(key, "POST", "/api/chats", { title: "Phone layout with a long title", settings: { provider: "aistudio" } });
      const fits = async (selector) => {
        const layout = await page.eval(`(() => {
          const els = [...document.querySelectorAll(${JSON.stringify(selector)})].filter(e => e.offsetWidth);
          const outside = els.filter(e => { const r = e.getBoundingClientRect(); return r.left < -1 || r.right > innerWidth + 1; });
          return [els.length, document.documentElement.scrollWidth - innerWidth, outside.map(e => e.className)];
        })()`);
        assert.ok(layout[0], selector);
        assert.deepStrictEqual(layout.slice(1), [0, []], `${selector} ${JSON.stringify(layout)}`);
      };
      for (const w of [320, 390, 430]) {
        await page.phone(w);
        await page.eval(`location.hash = '#code/${sess.id}'`);
        await page.until(`document.querySelector('.cc-composer .send-btn')`, "the composer");
        await fits("#topbar button, .cc-composer button");
        await page.eval(`document.querySelector('.pane-seg button[aria-label="Switch to terminal"]').click()`);
        await fits(".term-line button, #topbar button");
        await page.eval(`document.querySelector('.pane-seg button[aria-label="Switch to chat"]').click()`);
        await page.eval(`location.hash = '#project/p'`);
        await page.until(`document.querySelector('.code-page table.stackable')`, "session cards");
        await fits(".code-page table.stackable td");
        await page.eval(`location.hash = '#chat/${chat.id}'`);
        await page.until(`document.querySelector('.chat-more')`, "chat actions");
        await fits("#topbar button");
        await page.eval(`document.querySelector('.chat-more').click()`);
        await fits(".chat-action");
        await page.eval(`${dismiss}; document.querySelector('#status-pill').click()`);
        await fits(".popover.status, .popover.status button");
        await page.eval(`closePopover(); document.querySelector('#topbar button.icon[aria-label="Run settings"]').click()`);
        await page.until(`!document.querySelector('#app').classList.contains('no-settings')`, "settings open");
        await page.eval(`toggleSettings(false); openPrefs('ui')`);
        await fits(".prefs-tabs button, .ui-row .seg button");
        await page.eval(dismiss);
      }
    });
    await check("no errors in the page", async () => assert.deepStrictEqual(page.errors, []));
    if (UNDER) {
      await check(`the page asked for nothing outside ${UNDER}`, async () => {
        assert.match(await page.eval("location.pathname"), new RegExp(`^${UNDER}`));
        assert.deepStrictEqual(outside, []);
      });
    }
  } catch (e) {
    failures++;
    console.log(`FAIL ${e.stack || e.message}\n${serverLog.slice(-3000)}`);
  } finally {
    browser?.close();
    proxy?.close();
    const exited = new Promise((ok) => server.once("exit", ok));
    server.kill("SIGTERM");
    await Promise.race([exited, sleep(5000)]);
    server.kill("SIGKILL");
    google.close();
    await sleep(300);
    fs.rmSync(tmp, { recursive: true, force: true });
  }
  console.log(failures ? `${failures} failed` : "all passed");
  process.exit(failures ? 1 : 0);
})();
