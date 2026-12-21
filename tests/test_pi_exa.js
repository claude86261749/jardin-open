// pi's Exa extension (agents/pi_exa.ts) in a real pi, with a scripted model (pi's faux provider)
// and a stand-in for the Exa Search API: the tool calls Exa with type "lite" and highlights,
// sends the API key only to Exa, formats results with titles/URLs/highlights, surfaces API
// errors, and adds nothing when EXA_API_KEY isn't set.
//
//   node tests/test_pi_exa.js [path/to/pi]     (default: $JARDIN_PI, else pi on PATH)
//
// No model is called and nothing reaches Exa.
"use strict";
const assert = require("assert");
const fs = require("fs");
const http = require("http");
const os = require("os");
const path = require("path");
const { spawn } = require("child_process");

const PI = process.argv[2] || process.env.JARDIN_PI || "pi";
const EXT = path.join(__dirname, "..", "agents", "pi_exa.ts");
const API_KEY = "exa-test-key-123";
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "pi-exa-"));
const seen = [];
let replyStatus = 200;

const body = (req) => new Promise((ok) => { const b = []; req.on("data", (c) => b.push(c)); req.on("end", () => ok(Buffer.concat(b).toString())); });
const exa = http.createServer(async (req, res) => {
  const data = await body(req);
  let parsed = null;
  try { parsed = JSON.parse(data); } catch { /* kept null */ }
  seen.push({ method: req.method, url: req.url, key: req.headers["x-api-key"] ?? null, auth: req.headers.authorization ?? null, body: parsed });
  const json = (code, v) => { res.writeHead(code, { "content-type": "application/json" }); res.end(JSON.stringify(v)); };
  if (replyStatus !== 200) {
    return json(replyStatus, { requestId: "req-err", error: "Invalid API key", tag: "INVALID_API_KEY" });
  }
  json(200, {
    requestId: "req-1",
    results: [
      {
        title: "Jardin home",
        url: "https://example.com/jardin",
        publishedDate: "2026-12-01T00:00:00.000Z",
        highlights: ["Jardin is a local chat UI and coding agent.", "It runs on your computer."],
      },
      {
        title: "Second result",
        url: "https://example.com/two",
        text: "Plain text fallback",
      },
    ],
    costDollars: { total: 0.004 },
  });
});

// ------------------------------------------------------------ the scripted model
const FAUX = path.join(tmp, "faux.ts");
fs.writeFileSync(FAUX, `
import { fauxProvider, fauxAssistantMessage, fauxToolCall } from "@earendil-works/pi-ai";
export default function (pi: any) {
  const calls = JSON.parse(process.env.FAUX_CALLS || "[]");
  const faux = fauxProvider({ provider: "faux", models: [{ id: "faux-1" }] });
  faux.setResponses([
    fauxAssistantMessage(calls.map(([name, args]: [string, any]) => fauxToolCall(name, args)), { stopReason: "toolUse" }),
    fauxAssistantMessage("done"),
  ]);
  pi.registerProvider(faux.provider);
}
`);

function runPi(env, calls) {
  const work = fs.mkdtempSync(path.join(tmp, "work-"));
  const agent = path.join(tmp, "agent-" + Math.random().toString(36).slice(2));
  fs.mkdirSync(agent, { recursive: true });
  return new Promise((done, fail) => {
    const child = spawn(PI, ["--mode", "json", "--no-session", "--no-skills", "--no-context-files", "--no-prompt-templates",
      "-e", FAUX, "-e", EXT, "--model", "faux/faux-1", "go"], {
      cwd: work,
      env: { PATH: process.env.PATH, HOME: tmp, PI_CODING_AGENT_DIR: agent, PI_OFFLINE: "1", PI_SKIP_VERSION_CHECK: "1",
        FAUX_CALLS: JSON.stringify(calls), ...env },
      stdio: ["ignore", "pipe", "pipe"],
    });
    let out = "", err = "";
    child.stdout.on("data", (c) => { out += c; });
    child.stderr.on("data", (c) => { err += c; });
    const timer = setTimeout(() => { child.kill("SIGKILL"); fail(new Error(`pi timed out\n${err}`)); }, 90_000);
    child.on("close", (code) => {
      clearTimeout(timer);
      const events = out.split("\n").filter(Boolean).map((l) => { try { return JSON.parse(l); } catch { return null; } }).filter(Boolean);
      const results = {};
      const tools = new Set();
      for (const e of events) {
        if (e.type === "tool_execution_end") results[e.toolName] = e;
        if (e.type === "tool_execution_start") tools.add(e.toolName);
      }
      done({ code, results, tools, err });
    });
  });
}

const text = (r) => (r?.result?.content || []).filter((c) => c.type === "text").map((c) => c.text).join("\n");

(async () => {
  await new Promise((ok) => exa.listen(0, "127.0.0.1", ok));
  const port = exa.address().port;
  const base = { JARDIN_TEST_EXA_API: `http://127.0.0.1:${port}`, EXA_API_KEY: API_KEY };
  let failures = 0;
  const check = async (name, fn) => {
    try { await fn(); console.log(`ok   ${name}`); }
    catch (e) { failures++; console.log(`FAIL ${name}\n     ${e.stack || e.message}`); }
  };

  let run;
  await check("exa_search calls Exa Lite with highlights and formats the results", async () => {
    run = await runPi(base, [[
      "exa_search",
      { query: "  local chat UI coding agents  ", numResults: 3, includeDomains: ["example.com"], excludeDomains: ["spam.example"],
        startPublishedDate: "2026-01-01", endPublishedDate: "2026-12-31", maxCharacters: 200 },
    ]]);
    const r = run.results.exa_search;
    assert.ok(r, `exa_search ran (stderr: ${run.err.slice(-2000)})`);
    assert.strictEqual(r.isError, false, text(r));
    assert.strictEqual(seen.length, 1, JSON.stringify(seen));
    const req = seen[0];
    assert.strictEqual(req.method, "POST");
    assert.strictEqual(req.url, "/search");
    assert.strictEqual(req.key, API_KEY);
    assert.strictEqual(req.auth, null);
    assert.deepStrictEqual(req.body, {
      query: "local chat UI coding agents",
      type: "lite",
      numResults: 3,
      contents: { highlights: { maxCharacters: 200 } },
      includeDomains: ["example.com"],
      excludeDomains: ["spam.example"],
      startPublishedDate: "2026-01-01",
      endPublishedDate: "2026-12-31",
    });
    const t = text(r);
    assert.match(t, /1\. Jardin home\n\s+https:\/\/example\.com\/jardin\n\s+Published: 2026-12-01/);
    assert.match(t, /Jardin is a local chat UI and coding agent\./);
    assert.match(t, /2\. Second result\n\s+https:\/\/example\.com\/two\n\s+Plain text fallback/);
  });

  await check("defaults: 5 results and highlights true", async () => {
    seen.length = 0;
    const r = (await runPi(base, [["exa_search", { query: "jardin" }]])).results.exa_search;
    assert.strictEqual(r?.isError, false, text(r));
    assert.strictEqual(seen.length, 1);
    assert.deepStrictEqual(seen[0].body, { query: "jardin", type: "lite", numResults: 5, contents: { highlights: true } });
  });

  await check("an Exa error is reported without the key", async () => {
    replyStatus = 401;
    const rr = await runPi(base, [["exa_search", { query: "jardin" }]]);
    const r = rr.results.exa_search;
    assert.ok(r?.isError, "the tool failed");
    assert.match(text(r), /401/);
    assert.match(text(r), /Invalid API key/);
    assert.ok(!text(r).includes(API_KEY), "key not in the error");
    replyStatus = 200;
  });

  await check("without EXA_API_KEY, the tool isn't registered", async () => {
    seen.length = 0;
    const rr = await runPi({ JARDIN_TEST_EXA_API: `http://127.0.0.1:${port}` }, [["exa_search", { query: "jardin" }]]);
    assert.ok(rr.results.exa_search?.isError, "the call fails");
    assert.match(text(rr.results.exa_search), /not found|unknown|no such/i);
    assert.strictEqual(seen.length, 0, "Exa was never called");
  });

  exa.close();
  fs.rmSync(tmp, { recursive: true, force: true });
  console.log(failures ? `${failures} failed` : "all passed");
  process.exit(failures ? 1 : 0);
})().catch((e) => { console.error(e); process.exit(1); });
