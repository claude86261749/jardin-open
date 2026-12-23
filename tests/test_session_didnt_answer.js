// "The session didn't answer" (ui/code.js:1682), reproduced live: the server, a real pi session
// in its terminal, and the real UI in Chromium. The agent is frozen with SIGSTOP so it never
// reads its stdin; a chat-view message larger than the PTY input buffer then blocks the
// session's writer thread (crates/code/src/term.rs:128-141 does a blocking write_all, and
// Term::write at :318-343 awaits its reply), so the server never sends done/refused
// (crates/server/src/term_ws.rs:133-140) and the browser's 10 s timer rejects the send.
//
// The test also records what the agent actually received: the message the UI reported as
// failed is delivered when the agent resumes — resending the kept draft would deliver it twice.
//
//   nix develop -c cargo build -p jardin-server
//   nix develop -c node tests/test_session_didnt_answer.js target/debug/jardin "$JARDIN_PI"
//
// Linux only (SIGSTOP/SIGCONT). Needs Playwright with Chromium, as tests/test_scroll.js.
// Without nix, a minimal stand-in launcher is used (no bwrap/pasta); with nix, the real
// jardin-pi-sandbox is used, without pasta where /dev/net/tun is missing.
"use strict";
const assert = require("assert");
const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawn, execFileSync } = require("child_process");
const { chromium } = require("playwright");

const [BIN, PI] = [process.argv[2], process.argv[3] || process.env.JARDIN_PI || "pi"];
if (!BIN) { console.error("usage: node tests/test_session_didnt_answer.js <jardin> [pi]"); process.exit(2); }
if (process.platform !== "linux") { console.log("skip: SIGSTOP/SIGCONT need Linux"); process.exit(0); }
const PORT = 9300 + Math.floor(Math.random() * 100);
const BASE = `http://127.0.0.1:${PORT}`;
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "jardin-didnt-answer-"));
const data = path.join(tmp, "data");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// The sandbox launcher: the real one when it is on PATH (nix develop), without pasta where
// pasta can't run; otherwise a minimal stand-in that runs pi with the server's session env.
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
echo $$ > "$PI_SESSION/launcher.pid"
exec "\${JARDIN_PI_BIN:-pi}" "$@"
`, { mode: 0o755 });
  return copy;
}

// The agent's pid: the stand-in launcher records it; with the real sandbox launcher, find the
// pi process by its binary path (exactly one must match).
function agentPid(sid, piBin) {
  const pidFile = path.join(data, "code", "sessions", sid, "launcher.pid");
  if (fs.existsSync(pidFile)) return parseInt(fs.readFileSync(pidFile, "utf8").trim(), 10);
  const real = fs.realpathSync(piBin);
  const out = execFileSync("pgrep", ["-f", real.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")], { encoding: "utf8" }).trim();
  const pids = out.split("\n").filter(Boolean).map(Number);
  assert.strictEqual(pids.length, 1, `expected one pi process, found ${pids.length}: ${pids}`);
  return pids[0];
}

(async () => {
  fs.mkdirSync(data, { recursive: true });
  // A pi account with a scripted model (pi's faux provider), as tests/test_sessions_live.js.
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
  let failures = 0;
  const check = async (name, fn) => {
    try { await fn(); console.log(`ok   ${name}`); }
    catch (e) { failures++; console.log(`FAIL ${name}\n     ${e.stack || e.message}\n${log.slice(-2000)}`); }
  };
  const api = async (method, p, body) => {
    const r = await fetch(BASE + p, { method, headers: { authorization: `Bearer ${key}`, "content-type": "application/json" },
      body: body ? JSON.stringify(body) : undefined });
    const t = await r.text();
    if (!r.ok) throw new Error(`${method} ${p}: ${r.status} ${t}`);
    return t ? JSON.parse(t) : null;
  };
  let key = null;
  let browser = null;
  let pid = null;
  try {
    for (let i = 0; i < 160 && !key; i++) {
      try { key = fs.readFileSync(path.join(data, "signin-url"), "utf8").trim().split("key=")[1]; } catch { await sleep(250); }
    }
    assert.ok(key, "the server wrote its sign-in link");
    for (let i = 0; i < 60; i++) { try { await api("GET", "/api/bootstrap"); break; } catch { await sleep(250); } }

    const imp = await api("POST", "/api/code/accounts/import", { folder: path.dirname(path.dirname(piSrc)), kind: "pi", label: "faux" });
    const aid = imp.id;
    await api("POST", "/api/code/projects", { name: "shop", description: "", repos: [] });
    const sess = await api("POST", "/api/code/sessions", { title: "repro", repos: [], project: "shop",
      account: aid, agent: "pi", start: true, cols: 120, rows: 36 });
    const sid = sess.id;
    let row = null;
    for (let i = 0; i < 60; i++) {
      row = await api("GET", `/api/code/sessions/${sid}`);
      if (row.state === "running") break;
      await sleep(500);
    }
    assert.strictEqual(row.state, "running", "the session is running");
    await sleep(8000); // pi boots to its prompt
    pid = agentPid(sid, PI);

    browser = await chromium.launch({ executablePath: process.env.JARDIN_CHROMIUM || undefined });
    const page = await (await browser.newContext({ viewport: { width: 1280, height: 800 } })).newPage();
    page.setDefaultTimeout(60000);
    const errors = [];
    page.on("pageerror", (e) => errors.push(e.message));
    await page.goto(`${BASE}/?key=${key}#code/${sid}`);
    await page.waitForSelector(".cc-composer textarea");
    await page.waitForFunction(() => {
      const ta = document.querySelector(".cc-composer textarea");
      const btn = document.querySelector(".cc-composer .send-btn");
      if (!ta || !btn) return false;
      ta.value = "x"; ta.dispatchEvent(new Event("input", { bubbles: true }));
      const enabled = !btn.disabled;
      ta.value = ""; ta.dispatchEvent(new Event("input", { bubbles: true }));
      return enabled;
    }, null, { timeout: 30000 });
    const toasts = () => page.evaluate(() => [...document.querySelectorAll("#toasts .toast")].map((t) => t.textContent.trim()));
    const send = async (text) => {
      await page.fill(".cc-composer textarea", text);
      const t0 = Date.now();
      await page.click(".cc-composer .send-btn");
      return t0;
    };
    const waitToast = async (needle, ms) => {
      const end = Date.now() + ms;
      while (Date.now() < end) {
        const hit = (await toasts()).find((t) => t.includes(needle));
        if (hit) return { hit, at: Date.now() };
        await sleep(200);
      }
      return null;
    };

    execFileSync("kill", ["-STOP", String(pid)]);

    await check("a small message to a frozen agent is accepted (fits the PTY buffer)", async () => {
      await send("hi");
      const toast = await waitToast("didn't answer", 12000);
      assert.strictEqual(toast, null, `unexpected toast: ${toast?.hit}`);
      assert.strictEqual(await page.inputValue(".cc-composer textarea"), "", "the draft cleared: the send was accepted");
    });

    let bigToastAt = null;
    await check("a message larger than the PTY buffer gets 'The session didn't answer' after ~10 s, draft kept", async () => {
      const big = "The quick brown fox jumps over the lazy dog. ".repeat(1500); // ~66 KB
      const t0 = await send(big);
      const toast = await waitToast("didn't answer", 15000);
      assert.ok(toast, "the error toast appeared");
      assert.strictEqual(toast.hit, "The session didn't answer");
      bigToastAt = toast.at - t0;
      assert.ok(bigToastAt >= 9500 && bigToastAt <= 12000, `the 10 s timer fired at ${bigToastAt} ms`);
      assert.strictEqual((await page.inputValue(".cc-composer textarea")).length, big.length, "the draft is kept");
      console.log(`     toast after ${bigToastAt} ms; draft of ${big.length} chars kept`);
    });

    await check("after the agent resumes, the next message is answered at once", async () => {
      execFileSync("kill", ["-CONT", String(pid)]);
      await page.waitForFunction(() => document.querySelectorAll("#toasts .toast").length === 0, null, { timeout: 15000 });
      await sleep(6000);
      await send("second message after resume");
      await sleep(4000);
      assert.deepStrictEqual(await toasts(), [], "no error toast");
      assert.strictEqual(await page.inputValue(".cc-composer textarea"), "", "the draft cleared: answered");
    });

    await check("the message reported as failed was delivered anyway (resending would duplicate it)", async () => {
      const dir = path.join(data, "code", "sessions", sid, "state", "pi-sessions");
      const file = fs.readdirSync(dir).find((f) => f.endsWith(".jsonl"));
      assert.ok(file, "pi wrote a session file");
      const sizes = [];
      for (const line of fs.readFileSync(path.join(dir, file), "utf8").split("\n").filter(Boolean)) {
        const d = JSON.parse(line);
        if (d.type === "message" && d.message?.role === "user") sizes.push(JSON.stringify(d.message.content).length);
      }
      console.log(`     user messages pi received (sizes): ${JSON.stringify(sizes)}`);
      assert.strictEqual(sizes.length, 3, "all three messages reached the agent");
      assert.ok(sizes[1] > 60000, "the 'failed' big message was delivered on resume");
    });

    await check("no page errors other than the reproduced one", async () => {
      assert.deepStrictEqual(errors.filter((e) => !e.includes("The session didn't answer")), []);
    });
  } finally {
    if (pid) { try { execFileSync("kill", ["-CONT", String(pid)]); } catch {} try { execFileSync("kill", ["-9", String(pid)]); } catch {} }
    if (browser) await browser.close().catch(() => {});
    server.kill();
  }
  console.log(failures ? `${failures} failed` : "all passed");
  process.exit(failures ? 1 : 0);
})().catch((e) => { console.error(e); process.exit(1); });
