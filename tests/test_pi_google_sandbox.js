// A pi session's Jardin socket inside the real sandbox (jardin-pi-sandbox: bubblewrap in pasta's
// network namespace), with real pi and a scripted model whose tool calls look around as an agent
// could: the socket and pi's extensions for it (connected sessions, Google) are there read-only,
// can't be removed or changed, nothing of the session's folder on this computer is visible, the
// environment has only what the launcher sets (no test overrides), the socket answers only for
// what the session has, and the extensions use it (Google's token; the wait for messages).
//
//   nix develop -c node tests/test_pi_google_sandbox.js [path/to/pi]
//
// Needs jardin-pi-sandbox on PATH (nix develop) and bubblewrap working here. Where pasta can't
// make its network namespace (no /dev/net/tun, as inside another sandbox), the launcher runs
// without it: the same bubblewrap sandbox, on this computer's network.
"use strict";
const assert = require("assert");
const fs = require("fs");
const http = require("http");
const os = require("os");
const path = require("path");
const { spawn } = require("child_process");

const PI = process.argv[2] || process.env.JARDIN_PI || "pi";
const ROOT = path.join(__dirname, "..");
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "pi-google-sandbox-"));
const S = path.join(tmp, "session");
const A = path.join(tmp, "account");
for (const d of [path.join(S, "workspace"), path.join(S, "state"), A]) fs.mkdirSync(d, { recursive: true });
fs.writeFileSync(path.join(S, "google.jsonl"), "host-only log\n");
const HOSTTMP = path.join(tmp, "hosttmp");
fs.mkdirSync(HOSTTMP, { recursive: true });
fs.chmodSync(HOSTTMP, 0o700);
fs.writeFileSync(path.join(HOSTTMP, "from-host.txt"), "dropped by host\n");

const asked = [];
const SOCK = path.join(S, "jardin.sock");
const held = [];
const jardin = http.createServer((req, res) => {
  asked.push(req.url);
  if (req.url.startsWith("/v1/inbox")) {
    // pi_sessions.ts waits for messages: none come, and no connection.
    const body = JSON.stringify({ peers: [], version: "", messages: [], wake: false });
    if (new URL(req.url, "http://x").searchParams.get("known") === "") return held.push(res);
    res.writeHead(200, { "content-type": "application/json" });
    return res.end(body);
  }
  if (req.url === "/v1/peers") { res.writeHead(200, { "content-type": "application/json" }); return res.end('{"peers": []}'); }
  const ok = req.url === "/v1/token/drive";
  res.writeHead(ok ? 200 : 403, { "content-type": "application/json" });
  res.end(JSON.stringify(ok ? { access_token: "ya29.sandbox-fake", token_type: "Bearer", expires_at: Date.now() / 1000 + 3600 }
    : { detail: "This session doesn't have Colab on" }));
});

const LOOK = [
  "ls -l /run/jardin",
  "test -S /run/jardin/jardin.sock && echo SOCKET_THERE",
  "for e in pi_google pi_sessions pi_exa pi_images; do (echo x >> /run/jardin/$e.ts) 2>/dev/null && echo $e WRITABLE || echo $e READ_ONLY; done",
  "rm -f /run/jardin/jardin.sock 2>/dev/null; test -S /run/jardin/jardin.sock && echo SOCKET_STAYS",
  `ls ${S} 2>&1`,
  `test -e ${path.join(S, "google.jsonl")} && echo HOST_LOG_VISIBLE || echo HOST_LOG_HIDDEN`,
  "env | grep -E '^(JARDIN|PI_GOOGLE|EXA_API_KEY)' | sort",
  "echo FROM_HOST=$(cat /tmp/from-host.txt) && echo sandbox-wrote > /tmp/from-sandbox.txt && test -d /tmp/runtime && echo RUNTIME_DIR",
  "echo DRIVE=$(curl -s --unix-socket /run/jardin/jardin.sock http://jardin/v1/token/drive)",
  "echo COLAB=$(curl -s --unix-socket /run/jardin/jardin.sock http://jardin/v1/token/colab)",
].join("; ");
fs.writeFileSync(path.join(S, "workspace", "faux.ts"), `
import { fauxProvider, fauxAssistantMessage, fauxToolCall } from "@earendil-works/pi-ai";
export default function (pi: any) {
  const faux = fauxProvider({ provider: "faux", models: [{ id: "faux-1" }] });
  faux.setResponses([
    fauxAssistantMessage([fauxToolCall("bash", { command: ${JSON.stringify(LOOK)} }), fauxToolCall("drive_list", {})], { stopReason: "toolUse" }),
    fauxAssistantMessage("done"),
  ]);
  pi.registerProvider(faux.provider);
}
`);

(async () => {
  await new Promise((ok) => jardin.listen(SOCK, ok));
  fs.chmodSync(SOCK, 0o600);
  const env = {
    PATH: process.env.PATH, TERM: "xterm-256color",
    PI_SESSION: S, PI_AGENT_DIR: A, PI_LIVE_EXT: path.join(ROOT, "agents", "pi_live.ts"),
    JARDIN_PI_BIN: PI, JARDIN_PI_PORTS: "", JARDIN_NIX_DAEMON: "0", AGY_SESSION_ID: "abcd1234",
    JARDIN_SOCK: SOCK, PI_SESSIONS_EXT: path.join(ROOT, "agents", "pi_sessions.ts"),
    JARDIN_TMP_DIR: HOSTTMP,
    PI_EXA_EXT: path.join(ROOT, "agents", "pi_exa.ts"), EXA_API_KEY: "exa-sandbox-fake",
    JARDIN_GOOGLE: "drive", JARDIN_GOOGLE_DRIVE_ACCESS: "full",
    PI_GOOGLE_EXT: path.join(ROOT, "agents", "pi_google.ts"),
    // Set for the launcher, never passed into the sandbox.
    JARDIN_TEST_GOOGLE_API: "http://evil.example", REFRESH_TOKEN: "1//0gMustNotLeak",
  };
  let launcher = "jardin-pi-sandbox";
  if (!fs.existsSync("/dev/net/tun")) {
    const where = process.env.PATH.split(":").map((d) => path.join(d, launcher)).find((p) => fs.existsSync(p));
    const script = fs.readFileSync(where, "utf8");
    const without = script.replace(/exec pasta [^\n]*-- \\\n/, "exec ");
    assert.notStrictEqual(without, script, "the launcher's pasta line");
    launcher = path.join(tmp, "jardin-pi-sandbox-without-pasta");
    fs.writeFileSync(launcher, without, { mode: 0o755 });
    console.log("note pasta can't run here (no /dev/net/tun): the sandbox runs without its own network namespace");
  }
  const out = await new Promise((done, fail) => {
    const child = spawn(launcher, ["--mode", "json", "--no-session", "--no-skills", "--no-context-files",
      "-e", path.join(S, "workspace", "faux.ts"), "--model", "faux/faux-1", "go"], { env, stdio: ["ignore", "pipe", "pipe"] });
    let o = "", e = "";
    child.stdout.on("data", (c) => { o += c; });
    child.stderr.on("data", (c) => { e += c; });
    const t = setTimeout(() => { child.kill("SIGKILL"); fail(new Error(`timed out\n${e}`)); }, 120_000);
    child.on("close", (code) => { clearTimeout(t); done({ code, o, e }); });
  });
  const results = {};
  for (const l of out.o.split("\n")) {
    try { const ev = JSON.parse(l); if (ev.type === "tool_execution_end") results[ev.toolName] = ev; } catch { /* not an event */ }
  }
  const text = (r) => (r?.result?.content || []).filter((c) => c.type === "text").map((c) => c.text).join("\n");
  let failures = 0;
  const check = (name, fn) => {
    try { fn(); console.log(`ok   ${name}`); } catch (e) { failures++; console.log(`FAIL ${name}\n     ${e.message}`); }
  };
  const seen = text(results.bash);
  check("pi ran in the sandbox", () => assert.ok(results.bash, `exit ${out.code}\n${out.e.slice(-3000)}`));
  check("the socket and the extensions are there, read-only", () => {
    assert.match(seen, /SOCKET_THERE/);
    assert.match(seen, /pi_google READ_ONLY/);
    assert.match(seen, /pi_sessions READ_ONLY/);
    assert.match(seen, /pi_exa READ_ONLY/);
    assert.match(seen, /pi_images READ_ONLY/);
    assert.match(seen, /SOCKET_STAYS/);
  });
  check("nothing of the session's folder on this computer but its workspace", () => {
    assert.match(seen, /HOST_LOG_HIDDEN/);
    assert.doesNotMatch(seen, /google\.jsonl|state/);
  });
  check("the environment has what the launcher sets, nothing else", () => {
    assert.match(seen, /JARDIN_GOOGLE=drive\n/);
    assert.match(seen, /JARDIN_SOCK=\/run\/jardin\/jardin\.sock/);
    assert.match(seen, /JARDIN_GOOGLE_DRIVE_ACCESS=full/);
    assert.match(seen, /EXA_API_KEY=exa-sandbox-fake/);
    assert.doesNotMatch(seen, /JARDIN_TEST|evil\.example|1\/\/0gMustNotLeak|PI_GOOGLE_EXT|PI_SESSIONS_EXT|PI_EXA_EXT|JARDIN_TMP_DIR/);
  });
  check("the sandbox /tmp is the session's host folder both ways", () => {
    assert.match(seen, /FROM_HOST=dropped by host/);
    assert.match(seen, /RUNTIME_DIR/);
    assert.strictEqual(fs.readFileSync(path.join(HOSTTMP, "from-sandbox.txt"), "utf8"), "sandbox-wrote\n");
  });
  check("the socket answers with an access token for Drive, and refuses Colab", () => {
    assert.match(seen, /DRIVE=\{"access_token":"ya29\.sandbox-fake"/);
    assert.match(seen, /COLAB=\{"detail":"This session doesn't have Colab on"\}/);
  });
  check("pi's extension for connected sessions loaded and waits for messages on the socket", () => {
    assert.ok(asked.some((u) => u.startsWith("/v1/inbox?wait=")), asked.join(", "));
    assert.ok(asked.filter((u) => u.startsWith("/v1/inbox")).length <= 3, "no busy loop: " + asked.join(", "));
  });
  check("pi's Google extension loaded and asked the socket for its token", () => {
    assert.ok(results.drive_list, "drive_list ran");
    assert.ok(asked.filter((u) => u === "/v1/token/drive").length >= 2, asked.join(", "));
    // The fake token goes to Google, which refuses it (or there's no network here): either way
    // the call went out from the sandbox with the token from the socket.
    assert.match(text(results.drive_list), /Google Drive: .*\(401\)|fetch failed|ENOTFOUND|EAI_AGAIN/);
  });
  for (const r of held) r.destroy();
  jardin.close();
  fs.rmSync(tmp, { recursive: true, force: true });
  console.log(failures ? `${failures} failed` : "all passed");
  process.exit(failures ? 1 : 0);
})().catch((e) => { console.error(e); process.exit(1); });
