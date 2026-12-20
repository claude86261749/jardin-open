// pi's Google extension (agents/pi_google.ts) in a real pi, with a scripted model (pi's faux
// provider), a stand-in for the session's token socket, and stand-ins for Google Drive's API and
// Colab's MCP server: every tool works, each request to Google carries the session's access token
// and nothing else gets one, the upload's bytes go without a token, a read-only sign-in gets no
// tools that write, and a session without Google gets nothing.
//
//   node tests/test_pi_google.js [path/to/pi]     (default: $JARDIN_PI, else pi on PATH)
//
// No model is called and nothing reaches Google.
"use strict";
const assert = require("assert");
const fs = require("fs");
const http = require("http");
const os = require("os");
const path = require("path");
const { spawn } = require("child_process");

const PI = process.argv[2] || process.env.JARDIN_PI || "pi";
const EXT = path.join(__dirname, "..", "agents", "pi_google.ts");
const DRIVE_TOKEN = "ya29.fake-drive-token";
const COLAB_TOKEN = "ya29.fake-colab-token";

const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "pi-google-"));
const seen = { jardin: [], google: [], upload: null, mcp: [] };

// ------------------------------------------------------------ the session's token socket
const SOCK = path.join(tmp, "google.sock");
const jardin = http.createServer((req, res) => {
  seen.jardin.push(req.url);
  const m = req.url.match(/^\/v1\/token\/(drive|colab)$/);
  if (req.method !== "GET" || !m) { res.writeHead(404); return res.end('{"detail": "no"}'); }
  res.writeHead(200, { "content-type": "application/json", "cache-control": "no-store" });
  res.end(JSON.stringify({ access_token: m[1] === "drive" ? DRIVE_TOKEN : COLAB_TOKEN, token_type: "Bearer",
    expires_at: Date.now() / 1000 + 3600, expires_in: 3600, scope: "x" }));
});

// ------------------------------------------------------------ Google Drive and Colab's MCP
const FILES = {
  doc1111111aa: { id: "doc1111111aa", name: "Report", mimeType: "application/vnd.google-apps.document", modifiedTime: "2026-12-01T10:00:00Z" },
  txt2222222aa: { id: "txt2222222aa", name: "notes.txt", mimeType: "text/plain", size: "11", modifiedTime: "2026-12-02T10:00:00Z" },
  pdf3333333aa: { id: "pdf3333333aa", name: "paper.pdf", mimeType: "application/pdf", size: "4", modifiedTime: "2026-12-03T10:00:00Z" },
};
let port = 0;
const body = (req) => new Promise((ok) => { const b = []; req.on("data", (c) => b.push(c)); req.on("end", () => ok(Buffer.concat(b))); });
const google = http.createServer(async (req, res) => {
  const url = new URL(req.url, "http://x");
  const data = await body(req);
  const auth = req.headers.authorization || null;
  const json = (code, v, headers = {}) => { res.writeHead(code, { "content-type": "application/json", ...headers }); res.end(JSON.stringify(v)); };
  if (url.pathname === "/mcp") {
    const msg = JSON.parse(data.toString() || "{}");
    seen.mcp.push({ method: msg.method, auth });
    if (msg.method === "initialize") {
      return json(200, { jsonrpc: "2.0", id: msg.id, result: { protocolVersion: msg.params.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: "colab", version: "1" } } });
    }
    if (msg.id === undefined) { res.writeHead(202); return res.end(); }
    if (msg.method === "tools/list") {
      return json(200, { jsonrpc: "2.0", id: msg.id, result: { tools: [{ name: "list_runtimes", description: "Lists runtimes", inputSchema: { type: "object", properties: {} }, annotations: { readOnlyHint: true } }] } });
    }
    if (msg.method === "tools/call") {
      if (auth !== `Bearer ${COLAB_TOKEN}`) return json(401, { error: "unauthorized" });
      return json(200, { jsonrpc: "2.0", id: msg.id, result: { content: [{ type: "text", text: "no runtimes running" }] } });
    }
    return json(200, { jsonrpc: "2.0", id: msg.id, error: { code: -32601, message: "no" } });
  }
  seen.google.push({ method: req.method, path: url.pathname, q: url.searchParams.get("q"), auth });
  if (url.pathname === "/upload-session/1") {
    seen.upload = { auth, bytes: data.toString(), type: req.headers["content-type"] };
    return json(200, { id: "new5555555aa", name: "up.txt", mimeType: "text/plain", webViewLink: "https://drive/x" });
  }
  if (auth !== `Bearer ${DRIVE_TOKEN}`) return json(401, { error: { code: 401, message: "Invalid Credentials" } });
  if (req.method === "GET" && url.pathname === "/drive/v3/files") {
    return json(200, { files: Object.values(FILES) });
  }
  if (req.method === "POST" && url.pathname === "/drive/v3/files") {
    const meta = JSON.parse(data.toString());
    return json(200, { id: "dir6666666aa", name: meta.name, mimeType: meta.mimeType });
  }
  if (req.method === "POST" && url.pathname === "/upload/drive/v3/files") {
    seen.uploadStart = JSON.parse(data.toString());
    res.writeHead(200, { location: `http://127.0.0.1:${port}/upload-session/1` });
    return res.end();
  }
  const m = url.pathname.match(/^\/drive\/v3\/files\/([^/]+)(\/export)?$/);
  if (req.method === "GET" && m && FILES[m[1]]) {
    const f = FILES[m[1]];
    if (m[2]) {
      const type = url.searchParams.get("mimeType");
      res.writeHead(200, { "content-type": type });
      return res.end(type === "text/markdown" ? "# Report\n\nAll fine." : "DOCX-BYTES");
    }
    if (url.searchParams.get("alt") === "media") {
      res.writeHead(200, { "content-type": f.mimeType });
      return res.end(f.id === "txt2222222aa" ? "hello notes" : "%PDF");
    }
    return json(200, f);
  }
  json(404, { error: { code: 404, message: "File not found" } });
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
  fs.writeFileSync(path.join(work, "up.txt"), "hello drive");
  const agent = path.join(tmp, "agent");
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
      for (const e of events) if (e.type === "tool_execution_end") results[e.toolName] = e;
      done({ code, results, err, work });
    });
  });
}

const text = (r) => (r?.result?.content || []).filter((c) => c.type === "text").map((c) => c.text).join("\n");

(async () => {
  await new Promise((ok) => jardin.listen(SOCK, ok));
  await new Promise((ok) => google.listen(0, "127.0.0.1", ok));
  port = google.address().port;
  const base = { JARDIN_GOOGLE_SOCK: SOCK, JARDIN_TEST_GOOGLE_API: `http://127.0.0.1:${port}`, JARDIN_TEST_COLAB_MCP: `http://127.0.0.1:${port}/mcp` };
  let failures = 0;
  const check = async (name, fn) => {
    try { await fn(); console.log(`ok   ${name}`); }
    catch (e) { failures++; console.log(`FAIL ${name}\n     ${e.stack || e.message}`); }
  };

  let run;
  await check("Drive's tools and Colab's MCP, with full access", async () => {
    run = await runPi({ ...base, JARDIN_GOOGLE: "drive,colab", JARDIN_GOOGLE_DRIVE_ACCESS: "full" }, [
      ["drive_search", { text: "rep'ort", type: "document" }],
      ["drive_list", {}],
      ["drive_read", { file: "https://docs.google.com/document/d/doc1111111aa/edit" }],
      ["drive_read", { file: "txt2222222aa" }],
      ["drive_download", { file: "doc1111111aa", path: "out/report.docx" }],
      ["drive_upload", { path: "up.txt", folder: "fold444444aa" }],
      ["drive_create_folder", { name: "New" }],
      ["mcp__colab__list_runtimes", {}],
    ]);
    const r = run.results;
    for (const name of ["drive_search", "drive_list", "drive_read", "drive_download", "drive_upload", "drive_create_folder", "mcp__colab__list_runtimes"]) {
      assert.ok(r[name], `${name} ran (stderr: ${run.err.slice(-2000)})`);
      assert.strictEqual(r[name].isError, false, `${name}: ${text(r[name])}`);
    }
    assert.match(text(r.drive_search), /Report .*Google Doc.*id: doc1111111aa/);
    assert.match(text(r.mcp__colab__list_runtimes), /no runtimes running/);
    assert.match(text(r.drive_upload), /Uploaded up\.txt .*id new5555555aa/);
    assert.match(text(r.drive_create_folder), /Made the folder New: id dir6666666aa/);
    assert.strictEqual(fs.readFileSync(path.join(run.work, "out/report.docx"), "utf8"), "DOCX-BYTES");
  });

  await check("the search was escaped and scoped", () => {
    const s = seen.google.find((x) => x.q && x.q.includes("fullText"));
    assert.ok(s, JSON.stringify(seen.google));
    assert.strictEqual(s.q, "trashed = false and (name contains 'rep\\'ort' or fullText contains 'rep\\'ort') and mimeType = 'application/vnd.google-apps.document'");
    assert.ok(seen.google.some((x) => x.q === "'root' in parents and trashed = false"));
  });

  await check("a Doc reads as Markdown, a text file as it is", () => {
    // Both drive_read calls ran; the last one's result is kept by name, so look at the requests.
    assert.ok(seen.google.some((x) => x.path === "/drive/v3/files/doc1111111aa/export"));
    assert.ok(seen.google.some((x) => x.path === "/drive/v3/files/txt2222222aa"));
    assert.match(text(run.results.drive_read), /notes\.txt[\s\S]*hello notes/);
  });

  await check("every request to Drive carried the Drive token; the upload's bytes carried none", () => {
    for (const x of seen.google.filter((g) => g.path !== "/upload-session/1")) {
      assert.strictEqual(x.auth, `Bearer ${DRIVE_TOKEN}`, JSON.stringify(x));
    }
    assert.deepStrictEqual(seen.upload, { auth: null, bytes: "hello drive", type: "text/plain" });
    assert.deepStrictEqual(seen.uploadStart, { name: "up.txt", parents: ["fold444444aa"] });
  });

  await check("Colab's MCP got the Colab token, on each call", () => {
    const calls = seen.mcp.filter((m) => m.method === "tools/call");
    assert.strictEqual(calls.length, 1, JSON.stringify(seen.mcp));
    assert.strictEqual(calls[0].auth, `Bearer ${COLAB_TOKEN}`);
    assert.ok(!seen.mcp.some((m) => m.auth && m.auth !== `Bearer ${COLAB_TOKEN}`));
  });

  await check("tokens came from the session's socket, a few times at most", () => {
    assert.ok(seen.jardin.every((u) => u === "/v1/token/drive" || u === "/v1/token/colab"), seen.jardin.join(", "));
    assert.ok(seen.jardin.filter((u) => u === "/v1/token/drive").length <= 2, seen.jardin.join(", "));
  });

  await check("a read-only sign-in: the tools that read, none that write", async () => {
    const r = (await runPi({ ...base, JARDIN_GOOGLE: "drive", JARDIN_GOOGLE_DRIVE_ACCESS: "read-only" }, [
      ["drive_list", {}],
      ["drive_upload", { path: "up.txt" }],
      ["drive_create_folder", { name: "x" }],
      ["mcp__colab__list_runtimes", {}],
    ])).results;
    assert.strictEqual(r.drive_list?.isError, false);
    for (const name of ["drive_upload", "drive_create_folder", "mcp__colab__list_runtimes"]) {
      assert.ok(r[name]?.isError, `${name} shouldn't be there`);
      assert.match(text(r[name]), /not found|unknown|no such/i);
    }
  });

  await check("bad ids and links are refused before anything is sent", async () => {
    const before = seen.google.length;
    const r = (await runPi({ ...base, JARDIN_GOOGLE: "drive", JARDIN_GOOGLE_DRIVE_ACCESS: "full" }, [
      ["drive_read", { file: "../../etc/passwd" }],
    ])).results;
    assert.ok(r.drive_read?.isError);
    assert.match(text(r.drive_read), /Not a Drive file id or link/);
    assert.strictEqual(seen.google.length, before);
  });

  await check("without Google on, the extension adds nothing", async () => {
    const r = (await runPi({ JARDIN_GOOGLE: "", JARDIN_GOOGLE_SOCK: "" }, [["drive_list", {}]])).results;
    assert.ok(r.drive_list?.isError);
  });

  jardin.close();
  google.close();
  fs.rmSync(tmp, { recursive: true, force: true });
  console.log(failures ? `${failures} failed` : "all passed");
  process.exit(failures ? 1 : 0);
})().catch((e) => { console.error(e); process.exit(1); });
