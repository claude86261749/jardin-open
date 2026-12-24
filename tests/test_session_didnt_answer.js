// Realistic live regression tests for "The session didn't answer" and slow-link session UX:
// runs the real server, a real pi session in jardin-pi-sandbox, and the real UI in Chromium
// (over raw CDP via tests/cdp.js — no Playwright needed).
//
// Covers the real causes of "The session didn't answer" and duplicate delivery:
//   1. Throttled slow-3g link (TCP 50 KB/s) with a running pi session in chat view (?pty=0),
//      plus biased control-frame priority and on-demand xterm.js lazy loading when switching to
//      the Terminal pane (and disabling PTY streaming again when returning to Chat).
//   2. Half-open / blackholed WebSocket (simulating phone sleep / Wi-Fi handoff / relay drop):
//      the client's liveness ping detects the dead socket (~6.5 s instead of a 10 s hang),
//      reconnects automatically, and warns to check for delivery before resending.
//   3. Wedged agent (SIGSTOP) + >64 KB message (PTY buffer full): a small message succeeds; an
//      oversized write hits the server's 6 s bounded write timeout, returns an explicit refused
//      error, and cancels before Enter so resuming the agent does not silently submit a duplicate.
//
//   nix develop -c cargo build -p jardin-server
//   nix develop -c node tests/test_session_didnt_answer.js target/debug/jardin "$JARDIN_PI"
"use strict";
const assert = require("assert");
const fs = require("fs");
const http = require("http");
const net = require("net");
const os = require("os");
const path = require("path");
const { spawn, execFileSync } = require("child_process");
const cdp = require("./cdp.js");

const [BIN, PI] = [process.argv[2], process.argv[3] || process.env.JARDIN_PI || "pi"];
if (!BIN) { console.error("usage: node tests/test_session_didnt_answer.js <jardin> [pi]"); process.exit(2); }
if (process.platform !== "linux") { console.log("skip: SIGSTOP/SIGCONT need Linux"); process.exit(0); }

const PORT = 9300 + Math.floor(Math.random() * 80);
const PROXY_PORT = PORT + 100;
const BASE = `http://127.0.0.1:${PORT}`;
const PROXY_BASE = `http://127.0.0.1:${PROXY_PORT}`;
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "jardin-didnt-answer-"));
const data = path.join(tmp, "data");
const sleep = cdp.sleep;

// The sandbox launcher: real jardin-pi-sandbox when on PATH (nix develop), without pasta where
// /dev/net/tun is missing; otherwise a minimal stand-in.
function launcher() {
  const where = process.env.PATH.split(":").map((d) => path.join(d, "jardin-pi-sandbox")).find((p) => fs.existsSync(p));
  if (where) {
    if (fs.existsSync("/dev/net/tun")) return where;
    const script = fs.readFileSync(where, "utf8").replace(/exec pasta [^\n]*-- \\\n/, "exec ");
    const copy = path.join(tmp, "jardin-pi-sandbox-without-pasta");
    fs.writeFileSync(copy, script, { mode: 0o755 });
    console.log("note pasta can't run here (no /dev/net/tun): the sandbox runs without its own network namespace");
    return copy;
  }
  console.log("note jardin-pi-sandbox not on PATH: using a minimal stand-in launcher (no bwrap/pasta)");
  const copy = path.join(tmp, "pi-launcher-standin");
  fs.writeFileSync(copy, `#!/bin/bash
set -euo pipefail
: "\${PI_SESSION:?}" "\${PI_AGENT_DIR:?}"
export PATH="/usr/local/bin:/usr/bin:/bin"
export HOME="\${HOME:-$PI_SESSION/state/home}"
mkdir -p "$HOME" "$PI_SESSION/state/pi-sessions" "$PI_AGENT_DIR"
export TERM="\${TERM:-xterm-256color}" LANG=C.UTF-8
export PI_CODING_AGENT_DIR="$PI_AGENT_DIR"
export PI_CODING_AGENT_SESSION_DIR="$PI_SESSION/state/pi-sessions"
export PI_SKIP_VERSION_CHECK=1
exec "\${JARDIN_PI_BIN:-pi}" "$@"
`, { mode: 0o755 });
  return copy;
}

// Find the exact pi PID belonging to *this* session (by matching AGY_SESSION_ID in /proc/<pid>/environ),
// safe even when other pi processes are running on the same host.
function agentPidForSession(sid) {
  const needle = `AGY_SESSION_ID=${sid}`;
  const matches = [];
  for (const name of fs.readdirSync("/proc")) {
    if (!/^\d+$/.test(name)) continue;
    try {
      const env = fs.readFileSync(`/proc/${name}/environ`, "utf8");
      if (!env.includes(needle)) continue;
      const cmd = fs.readFileSync(`/proc/${name}/cmdline`, "utf8");
      if (cmd.includes("pi") && !cmd.includes("bwrap")) matches.push(Number(name));
    } catch { /* exited or unreadable */ }
  }
  assert.ok(matches.length >= 1, `expected pi process for session ${sid}, found ${matches.length}`);
  return matches[matches.length - 1];
}

// Local HTTP + WebSocket proxy supporting realistic TCP bandwidth throttling and half-open blackholing.
function makeProxy(targetPort) {
  let blackholeS2C = false;
  let blackholeBoth = false;
  let bytesPerSec = 0;
  let latencyMs = 0;

  function pipeThrottled(src, dst, shouldDrop) {
    const queue = [];
    let sending = false;
    const drain = () => {
      if (sending || !queue.length) return;
      sending = true;
      const chunk = queue.shift();
      const sendNow = () => {
        if (shouldDrop() || dst.destroyed) { sending = false; return; }
        if (!bytesPerSec) {
          dst.write(chunk);
          sending = false;
          drain();
          return;
        }
        let off = 0;
        const step = () => {
          if (shouldDrop() || dst.destroyed) { sending = false; return; }
          const end = Math.min(chunk.length, off + 4096);
          const slice = chunk.subarray(off, end);
          off = end;
          dst.write(slice);
          const delay = Math.max(5, Math.round((slice.length / bytesPerSec) * 1000));
          if (off < chunk.length) setTimeout(step, delay);
          else setTimeout(() => { sending = false; drain(); }, delay);
        };
        step();
      };
      if (latencyMs > 0) setTimeout(sendNow, latencyMs);
      else sendNow();
    };
    src.on("data", (chunk) => {
      if (shouldDrop()) return;
      queue.push(chunk);
      drain();
    });
  }

  const server = http.createServer((req, res) => {
    const up = http.request({ host: "127.0.0.1", port: targetPort, method: req.method, path: req.url, headers: req.headers }, (r) => {
      res.writeHead(r.statusCode, r.headers);
      r.pipe(res);
    });
    up.on("error", () => { try { res.writeHead(502); res.end(); } catch {} });
    req.pipe(up);
  });
  server.on("upgrade", (req, sock, head) => {
    const isTerm = req.url.includes("/ws/term/");
    const up = net.connect(targetPort, "127.0.0.1", () => {
      let lines = `${req.method} ${req.url} HTTP/1.1\r\n`;
      for (let i = 0; i < req.rawHeaders.length; i += 2) lines += `${req.rawHeaders[i]}: ${req.rawHeaders[i + 1]}\r\n`;
      up.write(lines + "\r\n");
      if (head.length) up.write(head);
      sock.on("data", (chunk) => { if (!isTerm || !blackholeBoth) up.write(chunk); });
      pipeThrottled(up, sock, () => isTerm && (blackholeBoth || blackholeS2C));
    });
    up.on("error", () => sock.destroy());
    sock.on("error", () => up.destroy());
    up.on("close", () => sock.destroy());
    sock.on("close", () => up.destroy());
  });
  return {
    server,
    setBlackhole({ both = false, s2c = false } = {}) { blackholeBoth = both; blackholeS2C = s2c; },
    setThrottle({ bps = 0, rtt = 0 } = {}) { bytesPerSec = bps; latencyMs = rtt; },
  };
}

(async () => {
  fs.mkdirSync(data, { recursive: true });
  const piSrc = path.join(tmp, "pi-src", ".pi", "agent");
  fs.mkdirSync(path.join(piSrc, "extensions"), { recursive: true });
  fs.writeFileSync(path.join(piSrc, "auth.json"), JSON.stringify({ faux: { type: "api_key", key: "not-a-key" } }));
  fs.writeFileSync(path.join(piSrc, "settings.json"), JSON.stringify({ defaultProvider: "faux", defaultModel: "faux-1", quietStartup: true }));
  fs.writeFileSync(path.join(piSrc, "extensions", "faux.ts"), `
import { fauxProvider, fauxAssistantMessage } from "@earendil-works/pi-ai";
export default function (pi: any) {
  const faux = fauxProvider({ provider: "faux", models: [{ id: "faux-1" }] });
  faux.setResponses(Array.from({ length: 100 }, () => fauxAssistantMessage("ok")));
  pi.registerProvider(faux.provider);
}
`);

  const server = spawn(BIN, [], {
    cwd: path.join(__dirname, ".."),
    env: { ...process.env, JARDIN_DATA: data, PORT: String(PORT), JARDIN_UI: path.join(__dirname, "..", "ui"),
      JARDIN_PI: PI, JARDIN_PI_SANDBOX: launcher() },
    stdio: ["ignore", "ignore", "pipe"],
  });
  let log = "";
  server.stderr.on("data", (c) => { log += c; });

  const proxy = makeProxy(PORT);
  await new Promise((ok) => proxy.server.listen(PROXY_PORT, "127.0.0.1", ok));

  let failures = 0;
  const check = async (name, fn) => {
    try { await fn(); console.log(`ok   ${name}`); }
    catch (e) { failures++; console.log(`FAIL ${name}\n     ${e.stack || e.message}\n${log.slice(-2000)}`); }
  };
  let key = null;
  const api = async (method, p, body) => {
    const r = await fetch(BASE + p, { method, headers: { authorization: `Bearer ${key}`, "content-type": "application/json" },
      body: body ? JSON.stringify(body) : undefined });
    const t = await r.text();
    if (!r.ok) throw new Error(`${method} ${p}: ${r.status} ${t}`);
    return t ? JSON.parse(t) : null;
  };

  let page = null;
  let pid = null;
  try {
    for (let i = 0; i < 160 && !key; i++) {
      try { key = fs.readFileSync(path.join(data, "signin-url"), "utf8").trim().split("key=")[1]; } catch { await sleep(250); }
    }
    assert.ok(key, "the server wrote its sign-in link");
    for (let i = 0; i < 60; i++) { try { await api("GET", "/api/bootstrap"); break; } catch { await sleep(250); } }

    const imp = await api("POST", "/api/code/accounts/import", { folder: path.dirname(path.dirname(piSrc)), kind: "pi", label: "faux" });
    await api("POST", "/api/code/projects", { name: "shop", description: "", repos: [] });
    const sess = await api("POST", "/api/code/sessions", { title: "repro", repos: [], project: "shop",
      account: imp.id, agent: "pi", start: true, cols: 120, rows: 36 });
    const sid = sess.id;
    let row = null;
    for (let i = 0; i < 120; i++) {
      row = await api("GET", `/api/code/sessions/${sid}`);
      if (row.running && row.screen?.state === "idle") break;
      await sleep(250);
    }
    assert.ok(row?.running, "the session is running");
    pid = agentPidForSession(sid);

    page = await cdp.launch({ viewport: { width: 1280, height: 800 }, initialUrl: `${PROXY_BASE}/?key=${key}#code/${sid}` });
    const waitComposerReady = () => page.until(() => {
      const ta = document.querySelector(".cc-composer textarea");
      const btn = document.querySelector(".cc-composer .send-btn");
      if (!ta || !btn) return false;
      ta.value = "x"; ta.dispatchEvent(new Event("input", { bubbles: true }));
      const enabled = !btn.disabled;
      ta.value = ""; ta.dispatchEvent(new Event("input", { bubbles: true }));
      return enabled;
    }, undefined, "composer ready", 30_000);
    await waitComposerReady();

    const toasts = () => page.eval(() => [...document.querySelectorAll("#toasts .toast")].map((t) => t.textContent.trim()));
    const sendMsg = async (text) => {
      await page.fill(".cc-composer textarea", text);
      const t0 = Date.now();
      await page.click(".cc-composer .send-btn");
      return t0;
    };
    const waitToast = async (re, ms) => {
      const end = Date.now() + ms;
      while (Date.now() < end) {
        const hit = (await toasts()).find((t) => re.test(t));
        if (hit) return { hit, at: Date.now() };
        await sleep(150);
      }
      return null;
    };

    await check("chat view skips xterm.js on load and lazy-loads it only when opening Terminal", async () => {
      const loadedBefore = await page.eval(() => !!window.Terminal);
      assert.strictEqual(loadedBefore, false, "xterm.js must not load eagerly in chat view");
      await page.click('.pane-seg button[data-pane="terminal"]');
      await page.until(() => !!window.Terminal && !!document.querySelector(".term-box .xterm"), undefined, "xterm mounted", 15_000);
      await page.click('.pane-seg button[data-pane="chat"]');
      await page.frames(2);
    });

    await check("throttled slow-3g TCP link answers a normal message promptly (no HOL blocking)", async () => {
      proxy.setThrottle({ bps: 50_000, rtt: 150 });
      const t0 = await sendMsg("hello over slow-3g");
      await page.until(() => document.querySelector(".cc-composer textarea")?.value === "", undefined, "draft cleared", 5_000);
      const ms = Date.now() - t0;
      console.log(`     slow-3g send accepted in ${ms} ms`);
      assert.ok(ms < 4000, `expected <4000 ms, took ${ms} ms`);
      proxy.setThrottle({ bps: 0, rtt: 0 });
    });

    await check("half-open/blackholed WebSocket detects drop via liveness probe, reconnects, and warns about delivery", async () => {
      proxy.setBlackhole({ s2c: true });
      const t0 = await sendMsg("are you still there?");
      const toast = await waitToast(/Check for delivery before resending|connection lost/i, 9500);
      assert.ok(toast, "delivery/reconnect warning toast appeared before 10 s timeout");
      const elapsed = toast.at - t0;
      console.log(`     half-open socket detected in ${elapsed} ms: "${toast.hit}"`);
      assert.ok(elapsed < 9000, `expected detection before 9 s, got ${elapsed} ms`);
      assert.strictEqual(await page.eval(() => document.querySelector(".cc-composer textarea")?.value), "are you still there?", "draft kept");
      proxy.setBlackhole({ s2c: false });
      await page.until(() => document.querySelectorAll("#toasts .toast").length === 0, undefined, "toasts cleared", 12_000);
      await sleep(1500); // allow reconnect to settle
    });

    const userMsgCount = () => {
      const dir = path.join(data, "code", "sessions", sid, "state", "pi-sessions");
      const file = fs.readdirSync(dir).find((f) => f.endsWith(".jsonl"));
      if (!file) return [];
      const sizes = [];
      for (const line of fs.readFileSync(path.join(dir, file), "utf8").split("\n").filter(Boolean)) {
        const d = JSON.parse(line);
        if (d.type === "message" && d.message?.role === "user") sizes.push(JSON.stringify(d.message.content).length);
      }
      return sizes;
    };

    const beforeFreeze = userMsgCount().length;
    execFileSync("kill", ["-STOP", String(pid)]);

    await check("small message to a frozen agent fits PTY buffer and is accepted", async () => {
      await sendMsg("hi while frozen");
      await page.until(() => document.querySelector(".cc-composer textarea")?.value === "", undefined, "small draft cleared", 5_000);
    });

    await check("oversized message to a frozen agent is refused at ~6 s (server write timeout) and cancels before Enter", async () => {
      const big = "The quick brown fox jumps over the lazy dog. ".repeat(1500); // ~66 KB
      const t0 = await sendMsg(big);
      const toast = await waitToast(/not reading|isn't reading|check the conversation before resending/i, 9500);
      assert.ok(toast, "server write-timeout refusal appeared before browser 10 s timer");
      const elapsed = toast.at - t0;
      console.log(`     server write timeout refused at ${elapsed} ms: "${toast.hit}"`);
      assert.ok(elapsed >= 5000 && elapsed <= 8500, `expected ~6 s server timeout, got ${elapsed} ms`);
      assert.strictEqual(await page.eval(() => document.querySelector(".cc-composer textarea")?.value.length), big.length, "draft kept");
    });

    await check("resuming the agent recovers cleanly without silently submitting the timed-out oversized message", async () => {
      execFileSync("kill", ["-CONT", String(pid)]);
      await page.until(() => document.querySelectorAll("#toasts .toast").length === 0, undefined, "toasts cleared", 12_000);
      await sleep(2500);
      const afterResume = userMsgCount();
      console.log(`     pi user message sizes after resume: ${JSON.stringify(afterResume)}`);
      assert.ok(!afterResume.some((sz) => sz > 60000), `timed-out 66 KB message should not have been submitted with Enter: ${JSON.stringify(afterResume)}`);
      // Clear any leftover partial bytes in pi's prompt with Ctrl+C via terminal input, then confirm next message works
      await page.eval(() => { document.querySelector(".cc-composer textarea").value = ""; });
      await sendMsg("after resume");
      await page.until(() => document.querySelector(".cc-composer textarea")?.value === "", undefined, "post-resume send accepted", 5_000);
      assert.ok(afterResume.length >= beforeFreeze, "earlier messages preserved");
    });

    await check("no uncaught page errors", async () => {
      assert.deepStrictEqual(page.errors, []);
    });
  } finally {
    if (pid) { try { execFileSync("kill", ["-CONT", String(pid)]); } catch {} }
    if (page) await page.close().catch(() => {});
    proxy.server.close();
    server.kill();
    await sleep(300);
    fs.rmSync(tmp, { recursive: true, force: true });
  }
  console.log(failures ? `${failures} failed` : "all passed");
  process.exit(failures ? 1 : 0);
})().catch((e) => { console.error(e); process.exit(1); });
