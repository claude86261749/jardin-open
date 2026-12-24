// Benchmark loading a code session's conversation: a real one pi itself wrote, mock ones
// (tests/mock_conversation.js) of any size, and an optional cold 1 MB cut message, through
// the real server and the real UI in Chromium (via tests/cdp.js — no Playwright needed) — on
// loopback and under throttled network profiles (fast-3g, slow-3g, 2g).
//
//   nix develop -c node tests/bench_conversation.js target/debug/jardin [--pi "$JARDIN_PI"]
//       [--turns N] [--real-turns N] [--pages N] [--profile lan|fast-3g|slow-3g|2g|all]
//       [--long-msg] [--cache <dir>] [--json <file>] [--keep]
"use strict";
const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawn, execFileSync } = require("child_process");
const cdp = require("./cdp.js");
const mock = require("./mock_conversation.js");

const args = process.argv.slice(2);
const BIN = args[0];
if (!BIN || BIN.startsWith("--")) { console.error("usage: node tests/bench_conversation.js <jardin-serve> [options]"); process.exit(2); }
const opt = (name, def) => {
  const i = args.indexOf(`--${name}`);
  return i >= 0 ? args[i + 1] : def;
};
const flag = (name) => args.includes(`--${name}`);
const PI = opt("pi", process.env.JARDIN_PI || null);
const TURNS = +(opt("turns", "250"));
const REAL_TURNS = +(opt("real-turns", "10"));
const PAGES = +(opt("pages", "8"));
const CACHE = opt("cache", path.join(os.tmpdir(), "jardin-bench-cache"));
const JSON_OUT = opt("json", null);
const KEEP = flag("keep");
const LONG_MSG = flag("long-msg");
const ROOT = path.join(__dirname, "..");
let PROFILES = opt("profile", "lan");
if (PROFILES === "all") PROFILES = "lan,fast-3g,slow-3g,2g";
const PROFILE_LIST = PROFILES.split(",");

const PORT = 8900 + Math.floor(Math.random() * 90);
const BASE = `http://127.0.0.1:${PORT}`;
const data = fs.mkdtempSync(path.join(os.tmpdir(), "jardin-bench-"));
const sleep = cdp.sleep;

async function api(key, method, p, body) {
  const r = await fetch(BASE + p, { method, headers: { authorization: `Bearer ${key}`, "content-type": "application/json" },
    body: body ? JSON.stringify(body) : undefined });
  const t = await r.text();
  if (!r.ok) throw new Error(`${method} ${p}: ${r.status} ${t}`);
  return t ? JSON.parse(t) : null;
}

const FAUX_EXT = `
import { fauxProvider, fauxAssistantMessage, fauxToolCall } from "@earendil-works/pi-ai";
const fence = String.fromCharCode(96).repeat(3);
let step = 0;
const respond = (context) => {
  const msgs = context.messages.filter((m) => m.role !== "system");
  const last = msgs.at(-1);
  if (last?.role === "toolResult") {
    step++;
    const phase = step % 7;
    if (phase === 1) return fauxAssistantMessage([fauxToolCall("bash", { command: "ls -la && wc -l src/app.ts" })], { stopReason: "toolUse" });
    if (phase === 2) return fauxAssistantMessage([{ type: "thinking", thinking: "Let me read the main file.\\n" }, fauxToolCall("read", { path: "src/app.ts" })], { stopReason: "toolUse" });
    if (phase === 3) return fauxAssistantMessage([fauxToolCall("read", { path: "assets/diagram.png" })], { stopReason: "toolUse" });
    if (phase === 4) return fauxAssistantMessage([fauxToolCall("edit", { path: "src/app.ts", edits: [{ oldText: "const a = 1;", newText: "const a = 2;" }] })], { stopReason: "toolUse" });
    if (phase === 5) return fauxAssistantMessage([fauxToolCall("bash", { command: "grep -n const src/app.ts" })], { stopReason: "toolUse" });
    if (phase === 6) return fauxAssistantMessage([{ type: "thinking", thinking: "Almost done with this turn.\\n" }, fauxToolCall("read", { path: "notes.md" })], { stopReason: "toolUse" });
    const answer = "Turn done. What I found:\\n\\n- the app entry point is src/app.ts\\n- a diagram lives in assets/diagram.png\\n\\n" +
      fence + "js\\nconst a = 2;\\n" + fence + "\\n\\n" + "All checks passed. ".repeat(30);
    return fauxAssistantMessage(answer);
  }
  step = 0;
  return fauxAssistantMessage([
    { type: "thinking", thinking: "A new question. I should look around first.\\n\\n" },
    { type: "text", text: "I'll start by looking around." },
    fauxToolCall("bash", { command: "pwd && ls" }),
  ], { stopReason: "toolUse" });
};
export default function (pi) {
  const faux = fauxProvider({ provider: "faux", models: [{ id: "faux-1" }] });
  faux.setResponses(Array.from({ length: 900 }, () => respond));
  pi.registerProvider(faux.provider);
}
`;

function piNodeModules(piBin) {
  const real = fs.realpathSync(piBin);
  let dir = path.dirname(real);
  while (path.basename(dir) !== "node_modules" && path.dirname(dir) !== dir) dir = path.dirname(dir);
  if (path.basename(dir) === "node_modules") return dir;
  const libNm = path.join(path.dirname(path.dirname(real)), "lib", "node_modules");
  return fs.existsSync(libNm) ? libNm : null;
}

async function realConversation(piBin, turns) {
  const piVersion = execFileSync(piBin, ["--version"], { encoding: "utf8" }).trim();
  const key = `${piVersion}-${turns}-${require("crypto").createHash("sha256").update(FAUX_EXT).digest("hex").slice(0, 12)}`;
  fs.mkdirSync(CACHE, { recursive: true });
  const cached = path.join(CACHE, `real-${key}.jsonl`);
  const meta = path.join(CACHE, `real-${key}.json`);
  if (fs.existsSync(cached) && fs.existsSync(meta)) {
    return { ...JSON.parse(fs.readFileSync(meta, "utf8")), file: cached, cached: true };
  }
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "jardin-bench-pi-"));
  const agent = path.join(work, "agent");
  const sessions = path.join(work, "sessions");
  const cwd = path.join(work, "cwd");
  fs.mkdirSync(path.join(agent, "extensions"), { recursive: true });
  fs.mkdirSync(sessions, { recursive: true });
  fs.mkdirSync(path.join(cwd, "src"), { recursive: true });
  fs.mkdirSync(path.join(cwd, "assets"), { recursive: true });
  const nm = piNodeModules(piBin);
  if (nm) fs.symlinkSync(nm, path.join(work, "node_modules"), "dir");
  fs.writeFileSync(path.join(agent, "auth.json"), JSON.stringify({ faux: { type: "api_key", key: "not-a-key" } }));
  fs.writeFileSync(path.join(agent, "settings.json"), JSON.stringify({ defaultProvider: "faux", defaultModel: "faux-1", quietStartup: true }));
  fs.writeFileSync(path.join(agent, "extensions", "faux.ts"), FAUX_EXT);
  fs.writeFileSync(path.join(cwd, "src", "app.ts"), `const a = 1;\n${"// filler line\n".repeat(40)}export default a;\n`);
  fs.writeFileSync(path.join(cwd, "notes.md"), `# Notes\n\n${"some notes ".repeat(50)}\n`);
  fs.writeFileSync(path.join(cwd, "assets", "diagram.png"), Buffer.from(mock.pngBase64(160, 120, 3), "base64"));
  const env = { ...process.env, PI_CODING_AGENT_DIR: agent, PI_CODING_AGENT_SESSION_DIR: sessions, PI_SKIP_VERSION_CHECK: "1" };
  const t0 = Date.now();
  let conv = null;
  for (let i = 0; i < turns; i++) {
    const argv = ["--mode", "json", "-p", `question ${i}: what changed and what does the diagram show?`];
    if (conv) argv.unshift("--session", conv);
    const r = spawn(piBin, argv, { cwd, env, stdio: ["ignore", "ignore", "pipe"] });
    let err = "";
    r.stderr.on("data", (d) => { err += d; });
    const code = await new Promise((res) => r.on("close", res));
    if (code !== 0) throw new Error(`pi run ${i} exited ${code}: ${err.slice(-500)}`);
    if (!conv) {
      const f = fs.readdirSync(sessions).find((f) => f.endsWith(".jsonl"));
      if (!f) throw new Error("pi wrote no session file");
      conv = f.match(/_([0-9a-f-]{36})\.jsonl$/)[1];
    }
  }
  const generatedMs = Date.now() - t0;
  const file = fs.readdirSync(sessions).map((f) => path.join(sessions, f)).find((f) => f.endsWith(`_${conv}.jsonl`));
  const lines = fs.readFileSync(file, "utf8").split("\n").filter(Boolean).length;
  const m = { conv, messages: lines, bytes: fs.statSync(file).size, generatedMs, piVersion, turns };
  fs.copyFileSync(file, cached);
  fs.writeFileSync(meta, JSON.stringify(m));
  fs.rmSync(work, { recursive: true, force: true });
  return { ...m, file: cached, cached: false };
}

async function serverPages(key, sid) {
  const out = { firstMs: 0, firstBytes: 0, pages: [], totalBytes: 0, steps: 0 };
  let url = `/api/code/sessions/${sid}/chat`;
  let t = Date.now();
  let r = await fetch(BASE + url, { headers: { authorization: `Bearer ${key}` } });
  let body = await r.text();
  out.firstMs = Date.now() - t;
  out.firstBytes = body.length;
  let page = JSON.parse(body);
  out.steps += page.steps.length;
  out.totalBytes += body.length;
  let before = page.before;
  const conversation = page.conversation;
  while (before) {
    url = `/api/code/sessions/${sid}/chat?before=${encodeURIComponent(before)}&conversation=${encodeURIComponent(conversation)}`;
    t = Date.now();
    r = await fetch(BASE + url, { headers: { authorization: `Bearer ${key}` } });
    body = await r.text();
    const ms = Date.now() - t;
    page = JSON.parse(body);
    out.pages.push({ ms, bytes: body.length, steps: page.steps.length });
    out.steps += page.steps.length;
    out.totalBytes += body.length;
    before = page.before;
  }
  return out;
}

async function browserBench(key, sid, { profile, pages, expandLong }) {
  const page = await cdp.launch({ viewport: { width: 1280, height: 800 }, initialUrl: `${BASE}/login` });
  try {
    await page.until(() => !!document.getElementById("login-form"), undefined, "login ready", 15_000);
    await page.clearCache();
    page.resetRequests();
    await page.addInitScript(() => {
      window.__lt = [];
      new PerformanceObserver((l) => { for (const e of l.getEntries()) window.__lt.push(Math.round(e.duration)); }).observe({ entryTypes: ["longtask"] });
    });
    await page.setNetwork(profile);

    const out = { profile };
    let t = Date.now();
    await page.goto(`${BASE}/?key=${key}#code/${sid}`);
    await page.waitForSelector(".cc-steps .turn", 120_000);
    await page.frames(2);
    out.coldOpenMs = Date.now() - t;
    out.coldLongTasks = await page.eval(() => (window.__lt || []).splice(0));
    const coldReqs = [...page.requests.values()].filter((r) => r.url.startsWith(BASE));
    out.coldWireBytes = coldReqs.reduce((s, r) => s + (r.encodedBytes || 0), 0);
    out.xtermLoaded = coldReqs.some((r) => r.url.includes("xterm.js"));
    out.katexLoaded = coldReqs.some((r) => r.url.includes("katex.min.js"));
    out.encodings = [...new Set(coldReqs.map((r) => r.headers["content-encoding"] || "none"))];
    out.firstPageBytes = page.bytesFor(/\/api\/code\/sessions\/[^/]+\/chat(?:\?|$)/);
    out.turnsFirstPage = await page.eval(() => document.querySelectorAll(".cc-steps .turn").length);

    if (expandLong) {
      const hasShowAll = await page.eval(() => !![...document.querySelectorAll("button.cc-more")].find((b) => b.textContent.includes("Show all")));
      if (hasShowAll) {
        const beforeBytes = page.bytesFor(/\/api\/code\/sessions\/[^/]+\/chat\/[^/?]+$/);
        await page.eval(() => { window.__lt = []; });
        t = Date.now();
        await page.eval(() => [...document.querySelectorAll("button.cc-more")].find((b) => b.textContent.includes("Show all")).click());
        await page.until(() => ![...document.querySelectorAll("button.cc-more")].some((b) => b.textContent.includes("Show all")), undefined, "Show all expanded", 120_000);
        await page.frames(2);
        out.expandMs = Date.now() - t;
        out.expandWireBytes = page.bytesFor(/\/api\/code\/sessions\/[^/]+\/chat\/[^/?]+$/) - beforeBytes;
        out.expandLongTasks = await page.eval(() => (window.__lt || []).splice(0));
      }
    }

    // Pagination: measure per-page ms, delta wire bytes, and scroll-anchor drift in px.
    out.paging = [];
    for (let i = 0; i < pages; i++) {
      if (!(await page.eval(() => !!document.querySelector(".cc-history")))) break;
      await page.eval(() => {
        const box = document.querySelector(".cc-scroll");
        const b = document.querySelector(".cc-history");
        box.scrollTop = b.getBoundingClientRect().top - box.getBoundingClientRect().top + box.scrollTop - 8;
      });
      await page.frames(3);
      const before = await page.eval(() => {
        const box = document.querySelector(".cc-scroll");
        const y = box.getBoundingClientRect().top;
        const el = [...box.querySelectorAll(".turn")].find((n) => n.getBoundingClientRect().bottom > y);
        if (!el) return null;
        el.dataset.probe = "bench";
        return {
          top: el.getBoundingClientRect().top - y,
          turns: document.querySelectorAll(".cc-steps .turn").length,
          afterButton: document.querySelector(".cc-history").nextElementSibling?.className || null,
        };
      });
      if (!before) break;
      const prevBytes = page.bytesFor(/\/api\/code\/sessions\/[^/]+\/chat\?/);
      await page.eval(() => { window.__lt = []; });
      t = Date.now();
      await page.click(".cc-history");
      await page.until((n) => document.querySelectorAll(".cc-steps .turn").length > n, before.turns, "earlier turns", 120_000);
      await page.frames(3);
      const ms = Date.now() - t;
      const drift = await page.eval((b) => {
        const box = document.querySelector(".cc-scroll");
        const el = document.querySelector('[data-probe="bench"]');
        if (!el) return null;
        delete el.dataset.probe;
        return (Math.round((el.getBoundingClientRect().top - box.getBoundingClientRect().top) - b) || 0);
      }, before.top);
      out.paging.push({
        ms,
        driftPx: drift,
        afterButton: before.afterButton,
        longTasks: await page.eval(() => (window.__lt || []).splice(0)),
        turns: await page.eval(() => document.querySelectorAll(".cc-steps .turn").length),
        bytes: page.bytesFor(/\/api\/code\/sessions\/[^/]+\/chat\?/) - prevBytes,
      });
    }

    // Image opening: open work rows so tool-result images appear, click "Show the image".
    await page.eval(() => {
      for (const d of document.querySelectorAll(".cc-steps details")) {
        if (!d.open) d.querySelector(":scope > summary")?.click();
      }
    });
    await page.frames(3);
    const hasImgBtn = await page.eval(() => !![...document.querySelectorAll("button.cc-more")].find((b) => b.textContent.includes("Show the image")));
    if (hasImgBtn) {
      const prevImgBytes = page.bytesFor(/\/api\/code\/sessions\/[^/]+\/chat\/[^/?]+$/);
      await page.eval(() => { window.__lt = []; });
      t = Date.now();
      await page.eval(() => [...document.querySelectorAll("button.cc-more")].find((b) => b.textContent.includes("Show the image")).click());
      await page.until(() => {
        const i = document.querySelector("img.md-img");
        return i && i.complete && i.naturalWidth > 0;
      }, undefined, "image decoded", 120_000);
      await page.frames(2);
      out.imageMs = Date.now() - t;
      out.imageLongTasks = await page.eval(() => (window.__lt || []).splice(0));
      out.imageBytes = page.bytesFor(/\/api\/code\/sessions\/[^/]+\/chat\/[^/?]+$/) - prevImgBytes;
    }

    out.errors = page.errors;
    return out;
  } finally {
    await page.close();
  }
}

(async () => {
  const server = spawn(BIN, [], {
    env: { ...process.env, JARDIN_DATA: data, PORT: String(PORT), JARDIN_UI: path.join(ROOT, "ui") },
    stdio: ["ignore", "ignore", "pipe"],
  });
  server.stderr.on("data", (d) => process.stderr.write("[server] " + d));
  const results = { when: new Date().toISOString(), bin: BIN, data, conversations: {} };
  try {
    let key = null;
    for (let i = 0; i < 120 && !key; i++) {
      try { key = fs.readFileSync(path.join(data, "signin-url"), "utf8").trim().split("key=")[1]; } catch { await sleep(250); }
    }
    if (!key) throw new Error("the server wrote no sign-in link");
    for (let i = 0; i < 60; i++) { try { await api(key, "GET", "/api/bootstrap"); break; } catch { await sleep(250); } }

    const targets = [];
    const t0 = Date.now();
    const ms = await mock.session(api, key, data, { label: "bench-mock" });
    const conv = mock.linear({ turns: TURNS, images: true, imageEvery: 4, seed: 11 });
    const mfile = mock.install(data, ms.id, conv);
    targets.push({ name: `mock-${TURNS}turns-images`, sid: ms.id, file: mfile, entries: conv.entries.length,
      bytes: fs.statSync(mfile).size, setupMs: Date.now() - t0 });

    if (PI) {
      const real = await realConversation(PI, REAL_TURNS);
      const rs = await mock.session(api, key, data, { label: "bench-real" });
      const rfile = mock.installFile(data, rs.id, real.conv, real.file);
      targets.push({ name: `real-pi-${REAL_TURNS}turns`, sid: rs.id, file: rfile, entries: real.messages,
        bytes: real.bytes, setupMs: real.generatedMs, cached: real.cached, piVersion: real.piVersion });
    }

    if (LONG_MSG) {
      const ls = await mock.session(api, key, data, { label: "bench-1mb" });
      const convId = mock.uuid();
      const bigText = "The quick brown fox jumps over the lazy dog.\n".repeat(22_223); // ~1 MB
      const entries = [
        { type: "message", id: "00000001", parentId: null, timestamp: new Date().toISOString(),
          message: { role: "user", content: [{ type: "text", text: "Dump the full 1 MB report" }] } },
        { type: "message", id: "00000002", parentId: "00000001", timestamp: new Date().toISOString(),
          message: { role: "assistant", content: [{ type: "text", text: bigText }], provider: "mock", model: "mock-1", stopReason: "stop" } },
      ];
      const lfile = mock.install(data, ls.id, { conv: convId, entries });
      targets.push({ name: "cold-1mb-message", sid: ls.id, file: lfile, entries: 2,
        bytes: fs.statSync(lfile).size, setupMs: 0, expandLong: true });
    }

    for (const t of targets) {
      console.log(`\n== ${t.name}: ${t.entries} entries, ${t.bytes} bytes on disk (setup ${t.setupMs} ms${t.cached ? ", from cache" : ""}) ==`);
      const srv = await serverPages(key, t.sid);
      const pageMs = srv.pages.map((p) => p.ms).sort((a, b) => a - b);
      console.log(`server: first page ${srv.firstMs} ms/${srv.firstBytes} B; ${srv.pages.length} earlier pages ` +
        `median ${pageMs[Math.floor(pageMs.length / 2)] ?? 0} ms max ${pageMs.at(-1) ?? 0} ms; ${srv.steps} steps, ${srv.totalBytes} B total`);
      const entry = { ...t, server: srv, browser: {} };
      for (const profile of PROFILE_LIST) {
        const b = await browserBench(key, t.sid, { profile, pages: t.expandLong ? 0 : PAGES, expandLong: !!t.expandLong });
        entry.browser[profile] = b;
        const p50 = b.paging.map((p) => p.ms).sort((a, b2) => a - b2)[Math.floor(b.paging.length / 2)] ?? null;
        const drifts = b.paging.map((p) => `${p.driftPx}${p.afterButton === "cc-work" ? "(work)" : ""}`).join(",");
        console.log(`browser[${profile}]: cold open ${b.coldOpenMs} ms (${b.coldWireBytes} wire B, enc=${b.encodings.join(",")}, xterm=${b.xtermLoaded}, katex=${b.katexLoaded}, long tasks: ${b.coldLongTasks.join(",") || "none"}); ` +
          `${b.paging.length} pages median ${p50} ms, drift px: ${drifts}` +
          (b.imageMs != null ? `; image ${b.imageMs} ms/${b.imageBytes} B` : "") +
          (b.expandMs != null ? `; expand 1MB ${b.expandMs} ms/${b.expandWireBytes} wire B (lt: ${b.expandLongTasks.join(",") || "none"})` : "") +
          (b.errors.length ? `; PAGE ERRORS: ${b.errors.join(" | ")}` : ""));
      }
      results.conversations[t.name] = entry;
    }
    if (JSON_OUT) fs.writeFileSync(JSON_OUT, JSON.stringify(results, null, 2));
    console.log(`\nresults${JSON_OUT ? ` written to ${JSON_OUT}` : ""}; data folder: ${KEEP ? data : "(removed)"}`);
  } finally {
    server.kill();
    if (!KEEP) fs.rmSync(data, { recursive: true, force: true });
  }
})().catch((e) => { console.error(e); process.exit(1); });
