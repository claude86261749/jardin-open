// Connected sessions, live: the server, two real pi sessions in the real sandbox launcher (pi in its
// terminal, as you use it), and a scripted model in the pi account (pi's faux provider). You
// connect them and ask one to ping the other: "Frontend" sends PING with session_send, which
// wakes "Backend" by itself; it answers PONG, which wakes "Frontend". Nothing but your one message
// is typed into either, and neither session's input check finds anything that wasn't yours.
//
//   nix develop -c cargo build -p jardin-server
//   nix develop -c node tests/test_sessions_live.js target/debug/jardin "$JARDIN_PI"
//
// Needs jardin-pi-sandbox on PATH (nix develop) and bubblewrap; where pasta can't run (no
// /dev/net/tun), the launcher runs without its network namespace, as in test_pi_google_sandbox.js.
"use strict";
const assert = require("assert");
const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawn } = require("child_process");

const [BIN, PI] = [process.argv[2], process.argv[3] || process.env.JARDIN_PI];
if (!BIN || !PI) { console.error("usage: node tests/test_sessions_live.js <jardin> <pi>"); process.exit(2); }
const PORT = 9000 + Math.floor(Math.random() * 100);
const BASE = `http://127.0.0.1:${PORT}`;
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "jardin-sessions-live-"));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function until(what, f, ms = 60_000) {
  const end = Date.now() + ms;
  for (;;) {
    const v = await f();
    if (v) return v;
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await sleep(250);
  }
}

// The pi account: a scripted model that pings, pongs, and says it got the pong.
const piSrc = path.join(tmp, "pi-src/.pi/agent");
fs.mkdirSync(path.join(piSrc, "extensions"), { recursive: true });
fs.writeFileSync(path.join(piSrc, "auth.json"), JSON.stringify({ faux: { type: "api_key", key: "not-a-key" } }));
fs.writeFileSync(path.join(piSrc, "settings.json"), JSON.stringify({ defaultProvider: "faux", defaultModel: "faux-1", quietStartup: true }));
fs.writeFileSync(path.join(piSrc, "extensions/faux.ts"), `
import { fauxProvider, fauxAssistantMessage, fauxToolCall } from "@earendil-works/pi-ai";
const text = (c: any) => typeof c === "string" ? c : (c || []).map((b: any) => b.text || "").join("");
const respond = (context: any) => {
  const last = context.messages.filter((m: any) => m.role !== "system").at(-1);
  const t = text(last?.content);
  if (last?.role === "toolResult") return fauxAssistantMessage("Sent.");
  if (/^Message from the session "Frontend"/.test(t) && t.endsWith("PING")) {
    return fauxAssistantMessage([fauxToolCall("session_send", { to: "Frontend", text: "PONG" })], { stopReason: "toolUse" });
  }
  if (/^Message from the session "Backend"/.test(t) && t.endsWith("PONG")) return fauxAssistantMessage("Got the PONG.");
  if (t.includes("start the ping")) {
    return fauxAssistantMessage([fauxToolCall("session_send", { to: "Backend", text: "PING" })], { stopReason: "toolUse" });
  }
  return fauxAssistantMessage("Hello.");
};
export default function (pi: any) {
  const faux = fauxProvider({ provider: "faux", models: [{ id: "faux-1" }] });
  faux.setResponses(Array.from({ length: 40 }, () => respond));
  pi.registerProvider(faux.provider);
}
`);

// The sandbox launcher, without pasta where pasta can't run here.
function launcher() {
  const where = process.env.PATH.split(":").map((d) => path.join(d, "jardin-pi-sandbox")).find((p) => fs.existsSync(p));
  assert.ok(where, "jardin-pi-sandbox on PATH (nix develop)");
  if (fs.existsSync("/dev/net/tun")) return where;
  const script = fs.readFileSync(where, "utf8").replace(/exec pasta [^\n]*-- \\\n/, "exec ");
  const copy = path.join(tmp, "jardin-pi-sandbox-without-pasta");
  fs.writeFileSync(copy, script, { mode: 0o755 });
  console.log("note pasta can't run here (no /dev/net/tun): the sandbox runs without its own network namespace");
  return copy;
}

(async () => {
  const data = path.join(tmp, "data");
  const server = spawn(BIN, [], {
    env: { ...process.env, JARDIN_DATA: data, PORT: String(PORT), JARDIN_UI: path.join(__dirname, "..", "ui"),
      JARDIN_PI: PI, JARDIN_PI_SANDBOX: launcher() },
    stdio: ["ignore", "ignore", "pipe"],
  });
  let log = "";
  server.stderr.on("data", (c) => { log += c; });
  let failures = 0;
  const check = async (name, fn) => {
    try { await fn(); console.log(`ok   ${name}`); }
    catch (e) { failures++; console.log(`FAIL ${name}\n     ${e.stack || e.message}\n${log.slice(-3000)}`); }
  };
  let key = null;
  const api = async (method, p, body) => {
    const r = await fetch(BASE + p, { method, headers: { authorization: `Bearer ${key}`, "content-type": "application/json" },
      body: body ? JSON.stringify(body) : undefined });
    const t = await r.text();
    if (!r.ok) throw new Error(`${method} ${p}: ${r.status} ${t}`);
    return t ? JSON.parse(t) : null;
  };
  const ids = {};
  try {
    for (let i = 0; i < 160 && !key; i++) {
      try { key = fs.readFileSync(path.join(data, "signin-url"), "utf8").trim().split("key=")[1]; } catch { await sleep(250); }
    }
    for (let i = 0; i < 60; i++) { try { await api("GET", "/api/code"); break; } catch { await sleep(250); } }

    await check("two pi sessions run, and you connect them", async () => {
      await api("POST", "/api/code/accounts/import", { folder: path.dirname(path.dirname(piSrc)), kind: "pi", label: "faux" });
      await api("POST", "/api/code/projects", { name: "shop", description: "", repos: [] });
      for (const title of ["Frontend", "Backend"]) {
        const s = await api("POST", "/api/code/sessions", { title, repos: [], project: "shop", agent: "pi", start: true, cols: 120, rows: 36 });
        ids[title] = s.id;
      }
      for (const t of ["Frontend", "Backend"]) {
        await until(`${t} idle`, async () => (await api("GET", `/api/code/sessions/${ids[t]}`)).screen?.state === "idle");
      }
      const s = await api("POST", `/api/code/sessions/${ids.Frontend}/links`, { session: ids.Backend });
      assert.deepStrictEqual(s.links.map((l) => l.title), ["Backend"]);
    });

    await check("your one message starts it: PING goes, wakes Backend, PONG comes back and wakes Frontend", async () => {
      const ws = new WebSocket(`ws://127.0.0.1:${PORT}/ws/term/${ids.Frontend}`, { headers: { authorization: `Bearer ${key}` } });
      const done = new Promise((ok, fail) => {
        ws.addEventListener("message", (ev) => {
          if (typeof ev.data !== "string") return;
          const m = JSON.parse(ev.data);
          if (m.id === "1") (m.type === "done" ? ok() : fail(new Error(m.error)));
        });
        ws.addEventListener("error", () => fail(new Error("the terminal's socket failed")));
      });
      await new Promise((ok) => ws.addEventListener("open", ok));
      await sleep(1000); // pi's terminal has bracketed paste on
      ws.send(JSON.stringify({ type: "message", text: "Please start the ping", id: "1" }));
      await done;
      const h = await until("PING and PONG, taken", async () => {
        const r = await api("GET", `/api/code/sessions/${ids.Frontend}/messages?with=${ids.Backend}`);
        return r.messages.length === 2 && r.messages.every((m) => m.delivered_at) && r;
      });
      assert.deepStrictEqual(h.messages.map((m) => [m.from_sid, m.text]), [[ids.Frontend, "PING"], [ids.Backend, "PONG"]]);
      await until("Frontend's answer", async () => JSON.stringify(await api("GET", `/api/code/sessions/${ids.Frontend}/chat`)).includes("Got the PONG."));
      ws.close();
    });

    await check("the chat views show the messages as from the other session", async () => {
      const b = JSON.stringify(await api("GET", `/api/code/sessions/${ids.Backend}/chat`));
      assert.match(b, /Message from the session \\"Frontend\\"/);
      assert.match(b, /PING/);
    });

    await check("nothing reached either agent as typed input but your one message", async () => {
      await sleep(7000); // the check runs every few seconds
      for (const t of ["Frontend", "Backend"]) {
        const s = await api("GET", `/api/code/sessions/${ids[t]}`);
        assert.strictEqual(s.unmatched_inputs, 0, `${t}: ${JSON.stringify(await api("GET", `/api/code/sessions/${ids[t]}/inputs`))}`);
      }
      const inputs = await api("GET", `/api/code/sessions/${ids.Backend}/inputs`);
      assert.strictEqual(inputs.entries.length, 0, "nobody typed into Backend");
    });
  } catch (e) {
    failures++;
    console.log(`FAIL ${e.stack || e.message}\n${log.slice(-3000)}`);
  } finally {
    for (const id of Object.values(ids)) await api("POST", `/api/code/sessions/${id}/stop`).catch(() => {});
    server.kill("SIGTERM");
    await sleep(500);
    fs.rmSync(tmp, { recursive: true, force: true });
  }
  console.log(failures ? `${failures} failed` : "all passed");
  process.exit(failures ? 1 : 0);
})();
