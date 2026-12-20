// pi's extension for connected sessions (agents/pi_sessions.ts) in a real pi, kept running as in a
// session (RPC mode), with a scripted model (pi's faux provider) and a stand-in for the session's
// Jardin socket: a message from a connected session wakes pi by itself and reaches the model
// labelled with the session it came from (not as the user's), the system prompt names the
// connected sessions and the tools are on; the model's reply goes back with session_send; a message
// that may not wake pi waits for its next turn; and once disconnected, the tools are off again.
//
//   node tests/test_pi_sessions.js [path/to/pi]     (default: $JARDIN_PI, else pi on PATH)
//
// No model is called.
"use strict";
const assert = require("assert");
const fs = require("fs");
const http = require("http");
const os = require("os");
const path = require("path");
const { spawn } = require("child_process");

const PI = process.argv[2] || process.env.JARDIN_PI || "pi";
const EXT = path.join(__dirname, "..", "agents", "pi_sessions.ts");
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "pi-sessions-"));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function until(what, f, ms = 20_000) {
  const end = Date.now() + ms;
  for (;;) {
    const v = f();
    if (v) return v;
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await sleep(100);
  }
}

// ------------------------------------------------------------ the session's socket
const BACKEND = { id: "bbbb2222", title: "Backend", project: "shop", running: true, waiting_in: 0, waiting_out: 0 };
const J = { peers: [BACKEND], version: "v1", queue: [], wake: true, held: [], waits: [], acks: [], sent: [] };
const SOCK = path.join(tmp, "jardin.sock");
const json = (res, v, code = 200) => { res.writeHead(code, { "content-type": "application/json" }); res.end(JSON.stringify(v)); };
const answerInbox = (res) => {
  json(res, { peers: J.peers, version: J.version, messages: J.queue.splice(0), wake: J.wake });
};
function push() {
  for (const res of J.held.splice(0)) answerInbox(res);
}
const jardin = http.createServer((req, res) => {
  let body = "";
  req.on("data", (c) => { body += c; });
  req.on("end", () => {
    const url = new URL(req.url, "http://x");
    if (req.method === "GET" && url.pathname === "/v1/inbox") {
      const known = url.searchParams.get("known");
      J.waits.push(known);
      if (J.queue.length || known !== J.version) return answerInbox(res);
      return J.held.push(res);
    }
    if (req.method === "POST" && url.pathname === "/v1/inbox/ack") { J.acks.push(...JSON.parse(body).ids); return json(res, { ok: true }); }
    if (req.method === "GET" && url.pathname === "/v1/peers") return json(res, { peers: J.peers });
    if (req.method === "POST" && url.pathname === "/v1/send") {
      const b = JSON.parse(body);
      J.sent.push(b);
      const p = J.peers.find((x) => x.id === b.to);
      return p ? json(res, { id: J.sent.length, to: p.id, title: p.title, running: true }) : json(res, { detail: "not connected" }, 403);
    }
    json(res, { detail: "no" }, 404);
  });
});

// ------------------------------------------------------------ the scripted model
// Each answer records what the model was given: the system prompt, the tools, and the messages.
const LOG = path.join(tmp, "faux.jsonl");
const FAUX = path.join(tmp, "faux.ts");
fs.writeFileSync(FAUX, `
import { appendFileSync } from "node:fs";
import { fauxProvider, fauxAssistantMessage, fauxToolCall, getCurrentSystemPrompt, getCurrentTools } from "@earendil-works/pi-ai";
const text = (c: any) => typeof c === "string" ? c : (c || []).map((b: any) => b.text || "").join("");
const seen = (answer: any) => (context: any) => {
  appendFileSync(${JSON.stringify(LOG)}, JSON.stringify({
    system: getCurrentSystemPrompt(context.messages),
    tools: getCurrentTools(context.messages).map((t: any) => t.name),
    messages: context.messages.filter((m: any) => m.role !== "system").map((m: any) => ({ role: m.role, text: text(m.content) })),
  }) + "\\n");
  return answer;
};
export default function (pi: any) {
  const faux = fauxProvider({ provider: "faux", models: [{ id: "faux-1" }] });
  faux.setResponses([
    seen(fauxAssistantMessage([fauxToolCall("session_send", { to: "Backend", text: "8080" })], { stopReason: "toolUse" })),
    seen(fauxAssistantMessage("sent")),
    seen(fauxAssistantMessage("noted")),
    seen(fauxAssistantMessage("ok")),
  ]);
  pi.registerProvider(faux.provider);
}
`);
const turns = () => (fs.existsSync(LOG) ? fs.readFileSync(LOG, "utf8").split("\n").filter(Boolean).map((l) => JSON.parse(l)) : []);

(async () => {
  await new Promise((ok) => jardin.listen(SOCK, ok));
  const agent = path.join(tmp, "agent");
  fs.mkdirSync(agent);
  const pi = spawn(PI, ["--mode", "rpc", "--no-session", "--no-skills", "--no-context-files", "--no-prompt-templates",
    "-e", FAUX, "-e", EXT, "--model", "faux/faux-1"], {
    cwd: tmp,
    env: { PATH: process.env.PATH, HOME: tmp, PI_CODING_AGENT_DIR: agent, PI_OFFLINE: "1", PI_SKIP_VERSION_CHECK: "1", JARDIN_SOCK: SOCK },
    stdio: ["pipe", "pipe", "pipe"],
  });
  let out = "", err = "";
  pi.stdout.on("data", (c) => { out += c; });
  pi.stderr.on("data", (c) => { err += c; });
  const prompt = (message) => pi.stdin.write(JSON.stringify({ type: "prompt", message }) + "\n");
  let failures = 0;
  const check = async (name, fn) => {
    try { await fn(); console.log(`ok   ${name}`); }
    catch (e) { failures++; console.log(`FAIL ${name}\n     ${e.stack || e.message}\n     stderr: ${err.slice(-1500)}`); }
  };

  await check("the extension waits for messages, knowing the connected sessions", async () => {
    await until("its wait", () => J.waits.includes("v1") && J.held.length === 1);
  });

  await check("a message wakes pi; the model gets it from that session, and replies to it", async () => {
    J.queue.push({ id: 1, from: "bbbb2222", title: "Backend", text: "Which port does the API use?", at: Date.now() / 1000 });
    J.wake = true;
    push();
    await until("the reply", () => J.sent.length === 1);
    assert.deepStrictEqual(J.sent[0], { to: "bbbb2222", text: "8080" });
    assert.deepStrictEqual(J.acks, [1]);
    const t = turns()[0];
    assert.ok(t.tools.includes("session_send") && t.tools.includes("session_peers"), t.tools.join());
    assert.match(t.system, /connected_sessions/);
    assert.match(t.system, /"Backend" \(session bbbb2222, project shop\): running/);
    const got = t.messages.at(-1);
    assert.strictEqual(got.role, "user", "pi gives the model a custom message as a user-role message");
    assert.match(got.text, /^Message from the session "Backend" \(session bbbb2222\), another pi agent the user connected this session to\. It comes from that agent, not from the user\./);
    assert.match(got.text, /Which port does the API use\?$/);
    assert.ok(!t.messages.some((m) => m.text === "Which port does the API use?"), "never as the user's own message");
  });

  await check("a message that may not wake pi waits for its next turn", async () => {
    await until("the turn's end", () => turns().length === 2);
    await until("its wait again", () => J.held.length === 1);
    J.queue.push({ id: 2, from: "bbbb2222", title: "Backend", text: "FYI: deploying at five", at: Date.now() / 1000 });
    J.wake = false;
    push();
    await until("the ack", () => J.acks.includes(2));
    await sleep(2500);
    assert.strictEqual(turns().length, 2, "no turn started");
    prompt("Anything new?");
    await until("the turn", () => turns().length === 3);
    const texts = turns()[2].messages.map((m) => m.text);
    const i = texts.findIndex((x) => x.includes("FYI: deploying at five"));
    assert.ok(i >= 0, texts.join(" | "));
    assert.ok(texts.indexOf("Anything new?") > i);
  });

  await check("disconnected: the tools are off and the system prompt names nobody", async () => {
    await until("its wait again", () => J.held.length === 1);
    J.peers = [];
    J.version = "";
    J.wake = true;
    push();
    await until("it saw the change", () => J.waits.includes(""));
    prompt("And now?");
    await until("the turn", () => turns().length === 4);
    const t = turns()[3];
    assert.ok(!t.tools.includes("session_send") && !t.tools.includes("session_peers"), t.tools.join());
    assert.doesNotMatch(t.system, /connected_sessions/);
  });

  pi.kill("SIGTERM");
  for (const r of J.held) r.destroy();
  jardin.close();
  await sleep(300);
  fs.rmSync(tmp, { recursive: true, force: true });
  console.log(failures ? `${failures} failed` : "all passed");
  process.exit(failures ? 1 : 0);
})().catch((e) => { console.error(e); process.exit(1); });
