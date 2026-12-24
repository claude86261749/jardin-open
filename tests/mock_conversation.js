// Reusable mock pi conversations for tests and benchmarks: a long *linear* conversation (one
// chain of entries, each parented to the previous, as pi writes them) with text, thinking,
// tool calls and results, and images — written where the server looks for a session's
// conversation and pointed at from the database, so the server reads it exactly as it reads a
// real pi session file (crates/agents/src/piconv.rs, format version 3).
//
//   const mock = require("./mock_conversation.js");
//   const sess = await mock.session(api, key, dataDir);                 // account + project + session, stopped
//   mock.install(dataDir, sess.id, mock.linear({ turns: 500, images: true }));
//
// Everything is made here (the PNGs are encoded procedurally), so a mock needs no fixture
// files and a setup is one call. Needs Node with node:sqlite (Node 22+), as tests/test_scroll.js.
"use strict";
const crypto = require("crypto");
const fs = require("fs");
const path = require("path");
const zlib = require("zlib");

function uuid() {
  return crypto.randomUUID();
}

// ---------------------------------------------------------------- images
// CRC32 for the PNG chunks.
const CRC_TABLE = (() => {
  const t = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    t[n] = c >>> 0;
  }
  return t;
})();
function crc32(buf) {
  let c = 0xffffffff;
  for (const b of buf) c = CRC_TABLE[(c ^ b) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}
function chunk(type, data) {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length);
  const body = Buffer.concat([Buffer.from(type, "ascii"), data]);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(body));
  return Buffer.concat([len, body, crc]);
}

// A small valid PNG, made here so a mock needs no binary fixture: an RGB gradient with a
// diagonal band, so screenshots show something recognisable. Returns base64.
function pngBase64(width = 96, height = 64, seed = 1) {
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 2; // colour type: truecolour RGB
  const raw = Buffer.alloc((width * 3 + 1) * height);
  for (let y = 0; y < height; y++) {
    const row = y * (width * 3 + 1);
    raw[row] = 0; // filter: none
    for (let x = 0; x < width; x++) {
      const i = row + 1 + x * 3;
      raw[i] = (x * 5 + seed * 40) % 256;
      raw[i + 1] = (y * 7 + seed * 90) % 256;
      raw[i + 2] = (x + y + seed * 150) % 256;
      if (Math.abs(x - y * (width / height)) < 3) { raw[i] = 255; raw[i + 1] = 255; raw[i + 2] = 255; }
    }
  }
  const png = Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", ihdr),
    chunk("IDAT", zlib.deflateSync(raw, { level: 6 })),
    chunk("IEND", Buffer.alloc(0)),
  ]);
  return png.toString("base64");
}

// ---------------------------------------------------------------- the conversation
// A deterministic little PRNG so two runs make the same conversation (mulberry32).
function rng(seed) {
  let a = seed >>> 0;
  return () => {
    a |= 0; a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const TOOLS = [
  { name: "bash", arguments: (r, i) => ({ command: `ls -la src/ && echo step ${i} && ${"echo filler line\\n".repeat(1 + Math.floor(r() * 40))}` }) },
  { name: "read", arguments: (r, i) => ({ path: `src/file${i % 7}.ts` }) },
  { name: "edit", arguments: (r, i) => ({ path: `src/file${i % 7}.ts`, edits: [{ oldText: `const a = ${i};`, newText: `const a = ${i + 1};` }] }) },
  { name: "write", arguments: (r, i) => ({ path: `notes/${i}.md`, content: `# Note ${i}\n\n${"some content ".repeat(20)}` }) },
  { name: "grep", arguments: (r, i) => ({ pattern: `fn ${i}`, path: "src" }) },
];

// One linear conversation: {conv, entries}. `turns` user/assistant exchanges; each assistant
// turn has thinking, text (markdown with a code block) and a tool call, then its tool result.
// With `images`, every `imageEvery` turns a user message carries an image and a `read` tool
// result returns one (as reading an image file does in pi). Entry ids and timestamps follow
// pi's shape; the chain is strictly linear (each parentId is the previous entry's id).
function linear({ turns = 100, images = false, imageEvery = 5, words = 40, seed = 1, cwd = "/workspace/project" } = {}) {
  const conv = uuid();
  const rand = rng(seed);
  const entries = [];
  let prev = null;
  let n = 0;
  const at = Date.now() - turns * 60_000;
  const iso = (i) => new Date(at + i * 1000).toISOString();
  const push = (e) => {
    e.id = (++n).toString(16).padStart(8, "0");
    e.parentId = prev;
    e.timestamp = iso(n);
    entries.push(e);
    prev = e.id;
  };
  push({ type: "model_change", provider: "mock", modelId: "mock-1" });
  push({ type: "thinking_level_change", thinkingLevel: "medium" });
  for (let i = 0; i < turns; i++) {
    const withImage = images && i % imageEvery === 0;
    const userContent = [{ type: "text", text: `Question ${i}: ${"please look at this and explain what changed. ".repeat(Math.max(1, Math.floor(words / 8)))}` }];
    if (withImage) userContent.push({ type: "image", mimeType: "image/png", data: pngBase64(96, 64, i + seed) });
    push({ type: "message", message: { role: "user", content: userContent, timestamp: at + i * 60_000 } });
    const tool = withImage ? { name: "read", arguments: () => ({ path: `assets/pic${i}.png` }) } : TOOLS[Math.floor(rand() * TOOLS.length)];
    const callId = `call_${i}`;
    const text = `Here is what I found for step ${i}.\n\n\`\`\`js\nconst step = ${i};\nconsole.log(step);\n\`\`\`\n\n${"Some explanation text with **markdown**. ".repeat(Math.max(1, Math.floor(words / 6)))}`;
    push({
      type: "message",
      message: {
        role: "assistant",
        content: [
          { type: "thinking", thinking: `Thinking about step ${i}.\n`.repeat(1 + Math.floor(rand() * 4)) },
          { type: "text", text },
          { type: "toolCall", id: callId, name: tool.name, arguments: tool.arguments(rand, i) },
        ],
        provider: "mock", model: "mock-1",
        usage: { input: 100 + i, output: 50 + i, cacheRead: 0, cacheWrite: 0, totalTokens: 150 + 2 * i, cost: { total: 0 } },
        stopReason: "toolUse", timestamp: at + i * 60_000 + 1000,
      },
    });
    const resultContent = [{ type: "text", text: `output of ${tool.name} for step ${i}\n${"result line\n".repeat(2 + Math.floor(rand() * 30))}` }];
    if (withImage) resultContent.push({ type: "image", mimeType: "image/png", data: pngBase64(96, 64, i + seed + 1) });
    push({
      type: "message",
      message: {
        role: "toolResult", toolCallId: callId, toolName: tool.name,
        content: resultContent, isError: false, durationMs: 5 + Math.floor(rand() * 50),
        timestamp: at + i * 60_000 + 2000,
      },
    });
    push({
      type: "message",
      message: {
        role: "assistant",
        content: [{ type: "text", text: `Done with step ${i}. ${"All looks good. ".repeat(1 + Math.floor(rand() * 10))}` }],
        provider: "mock", model: "mock-1",
        usage: { input: 200 + i, output: 20 + i, cacheRead: 0, cacheWrite: 0, totalTokens: 220 + 2 * i, cost: { total: 0 } },
        stopReason: "stop", timestamp: at + i * 60_000 + 3000,
      },
    });
  }
  return { conv, entries };
}

// ---------------------------------------------------------------- on disk
// Write a conversation as a pi session file: <dir>/<iso timestamp>_<conv>.jsonl, header first.
function writeSession(dir, conv, entries, { cwd = "/workspace/project" } = {}) {
  fs.mkdirSync(dir, { recursive: true });
  const stamp = new Date().toISOString().replace(/[:.]/g, "-");
  const file = path.join(dir, `${stamp}_${conv}.jsonl`);
  const header = { type: "session", version: 3, id: conv, timestamp: new Date().toISOString(), cwd };
  const fd = fs.openSync(file, "w");
  try {
    fs.writeSync(fd, JSON.stringify(header) + "\n");
    for (const e of entries) fs.writeSync(fd, JSON.stringify(e) + "\n");
  } finally {
    fs.closeSync(fd);
  }
  return file;
}

// Put a conversation where the server finds it for a session: into
// <data>/code/sessions/<sid>/state/pi-sessions/ and set code_sessions.conversation in
// <data>/state.db (the server requires a 36-character id and a file named *_<conv>.jsonl).
// Returns the file's path.
function install(dataDir, sid, { conv, entries }, opts = {}) {
  const dir = path.join(dataDir, "code", "sessions", sid, "state", "pi-sessions");
  const file = writeSession(dir, conv, entries, opts);
  const db = new (require("node:sqlite").DatabaseSync)(path.join(dataDir, "state.db"));
  try {
    db.prepare("update code_sessions set conversation=? where id=?").run(conv, sid);
  } finally {
    db.close();
  }
  return file;
}

// The same for a conversation file pi itself wrote (a real session file, e.g. made by
// tests/bench_conversation.js): copy it into the session's state and point the database at it.
function installFile(dataDir, sid, conv, srcPath) {
  const dir = path.join(dataDir, "code", "sessions", sid, "state", "pi-sessions");
  fs.mkdirSync(dir, { recursive: true });
  // The server looks for a file named *_<conv>.jsonl; keep pi's own name when it has one.
  const base = path.basename(srcPath);
  const name = base.endsWith(`_${conv}.jsonl`) ? base : `pi_${conv}.jsonl`;
  const file = path.join(dir, name);
  fs.copyFileSync(srcPath, file);
  const db = new (require("node:sqlite").DatabaseSync)(path.join(dataDir, "state.db"));
  try {
    db.prepare("update code_sessions set conversation=? where id=?").run(conv, sid);
  } finally {
    db.close();
  }
  return file;
}

// ---------------------------------------------------------------- a session to hang it on
// A stopped pi session with a made-up account, made through the API as tests/test_scroll.js
// does. `api(key, method, path, body)` is the caller's helper. Returns the session object.
// Names are made unique per call, so any number of sessions can be set up in one data folder.
async function session(api, key, dataDir, { label = "mock", project = null } = {}) {
  const unique = crypto.randomBytes(3).toString("hex");
  const agent = path.join(dataDir, `mock-pi-src-${unique}`, ".pi", "agent");
  fs.mkdirSync(agent, { recursive: true });
  fs.writeFileSync(path.join(agent, "auth.json"), JSON.stringify({ mock: { type: "api_key", key: "not-a-key" } }));
  await api(key, "POST", "/api/code/accounts/import", { folder: path.dirname(path.dirname(agent)), kind: "pi", label: `${label}-${unique}` });
  const projectName = project || `${label}-project-${unique}`;
  await api(key, "POST", "/api/code/projects", { name: projectName, description: "", repos: [] });
  return api(key, "POST", "/api/code/sessions", { title: label, repos: [], project: projectName, agent: "pi", start: false });
}

module.exports = { uuid, pngBase64, linear, writeSession, install, installFile, session };
