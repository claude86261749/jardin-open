// pi's background tools, 300s auto-backgrounding guard, and one-shot agent timers
// (agents/pi_background.ts) tested end-to-end in real pi (RPC mode) with a scripted model:
// - Short foreground tools stay blocking and return their normal result;
// - Any tool (bash, Drive/custom tools, etc.) can be started in the background with bg_run,
//   returning immediately and waking pi with a custom message when it finishes (or fails);
// - Any foreground tool exceeding the blocking limit is automatically moved to the background,
//   notifying the agent immediately, and wakes pi with its result when it later completes;
// - bg_list, bg_status, and bg_cancel inspect and cancel running background jobs cleanly;
// - timer_set schedules a non-blocking, one-shot (non-repeating) agent timer, wakes pi when it
//   fires (labelled as agent-set, not from the user), enforces 1m..2h bounds, and timer_cancel
//   cancels active timers before they fire;
// - None of the background/timer wake messages are written as `role: "user"` messages in pi's
//   session file (preserving Jardin's human-input provenance guarantee).
//
//   nix develop -c node tests/test_pi_background.js [path/to/pi]
//
// No external model or network is called.
"use strict";
const assert = require("assert");
const fs = require("fs");
const os = require("os");
const path = require("path");
const zlib = require("zlib");
const { execFileSync, spawn } = require("child_process");

const PI = process.argv[2] || process.env.JARDIN_PI || "pi";
const BG_EXT = path.join(__dirname, "..", "agents", "pi_background.ts");
const LIVE_EXT = path.join(__dirname, "..", "agents", "pi_live.ts");
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "pi-bg-"));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// Small valid PNG generator (same approach as tests/test_pi_images.js).
function crc32(buf) {
  let c = 0xffffffff;
  for (const b of buf) {
    c ^= b;
    for (let i = 0; i < 8; i++) c = (c >>> 1) ^ (0xedb88320 & -(c & 1));
  }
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
function makePng(width, height) {
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8;
  ihdr[9] = 2;
  const raw = Buffer.alloc(height * (1 + width * 3));
  for (let y = 0; y < height; y++) {
    const row = y * (1 + width * 3);
    raw[row] = 0;
    for (let x = 0; x < width; x++) {
      raw[row + 1 + x * 3] = (x * 255 / width) | 0;
      raw[row + 2 + x * 3] = (y * 255 / height) | 0;
      raw[row + 3 + x * 3] = 128;
    }
  }
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", ihdr),
    chunk("IDAT", zlib.deflateSync(raw)),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

async function until(what, f, ms = 20_000) {
  const end = Date.now() + ms;
  for (;;) {
    const v = f();
    if (v) return v;
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await sleep(50);
  }
}

function writeFauxExtension(file, logFile, responsesCode) {
  fs.writeFileSync(file, `
import { appendFileSync } from "node:fs";
import { fauxProvider, fauxAssistantMessage, fauxToolCall, getCurrentSystemPrompt, getCurrentTools } from "@earendil-works/pi-ai";
import { Type } from "typebox";

const textOf = (c: any) => typeof c === "string" ? c : (c || []).map((b: any) => b.text || "").join("");
const seen = (answer: any) => (context: any) => {
  appendFileSync(${JSON.stringify(logFile)}, JSON.stringify({
    at: Date.now(),
    system: getCurrentSystemPrompt(context.messages),
    tools: getCurrentTools(context.messages).map((t: any) => t.name),
    messages: context.messages.filter((m: any) => m.role !== "system").map((m: any) => ({
      role: m.role,
      toolName: m.toolName,
      isError: m.isError,
      text: textOf(m.content),
    })),
  }) + "\\n");
  return answer;
};

export default function (pi: any) {
  // A stand-in Drive-like tool to prove bg_run and auto-backgrounding work for non-shell tools too.
  pi.registerTool({
    name: "mock_drive_download",
    label: "Mock Drive download",
    description: "Simulated Drive download with configurable delay",
    parameters: Type.Object({
      file: Type.String(),
      delayMs: Type.Number(),
    }),
    async execute(_id: string, p: { file: string; delayMs: number }, signal?: AbortSignal) {
      await new Promise<void>((resolve, reject) => {
        if (signal?.aborted) return reject(new Error("aborted"));
        const t = setTimeout(resolve, p.delayMs);
        signal?.addEventListener("abort", () => { clearTimeout(t); reject(new Error("aborted")); }, { once: true });
      });
      return {
        content: [{ type: "text", text: "Downloaded " + p.file + " after " + p.delayMs + "ms" }],
        details: { file: p.file },
      };
    },
  });

  const faux = fauxProvider({ provider: "faux", models: [{ id: "faux-1" }] });
  faux.setResponses([
${responsesCode}
  ]);
  pi.registerProvider(faux.provider);
}
`);
}

function readTurns(logFile) {
  return fs.existsSync(logFile)
    ? fs.readFileSync(logFile, "utf8").split("\n").filter(Boolean).map((l) => JSON.parse(l))
    : [];
}

function spawnPi(args, env, stdinMode = "pipe") {
  const proc = spawn(PI, args, {
    cwd: tmp,
    env: {
      PATH: process.env.PATH,
      HOME: tmp,
      PI_OFFLINE: "1",
      PI_SKIP_VERSION_CHECK: "1",
      ...env,
    },
    stdio: [stdinMode, "pipe", "pipe"],
  });
  let out = "", err = "";
  proc.stdout.on("data", (c) => { out += c; });
  proc.stderr.on("data", (c) => { err += c; });
  return {
    proc,
    prompt: (message) => proc.stdin.write(JSON.stringify({ type: "prompt", message }) + "\n"),
    getOut: () => out,
    getErr: () => err,
  };
}

(async () => {
  let failures = 0;
  const check = async (name, fn) => {
    try {
      await fn();
      console.log(`ok   ${name}`);
    } catch (e) {
      failures++;
      console.log(`FAIL ${name}\n     ${e.stack || e.message}`);
    }
  };

  // ------------------------------------------------------------ Suite 1: default timer bounds (1m..2h)
  await check("timer_set enforces 1 minute minimum and 2 hour maximum by default", async () => {
    const dir = path.join(tmp, "bounds");
    fs.mkdirSync(dir, { recursive: true });
    const log = path.join(dir, "turns.jsonl");
    const faux = path.join(dir, "faux.ts");
    writeFauxExtension(faux, log, `
      seen(fauxAssistantMessage([
        fauxToolCall("timer_set", { minutes: 0.5, message: "too short" }),
        fauxToolCall("timer_set", { minutes: 121, message: "too long" }),
        fauxToolCall("timer_set", { minutes: 1, message: "   " }),
        fauxToolCall("timer_set", { minutes: 120, message: "exactly 2 hours", label: "max-ok" }),
      ], { stopReason: "toolUse" })),
      seen(fauxAssistantMessage([
        fauxToolCall("timer_cancel", { id: "timer-1" }),
      ], { stopReason: "toolUse" })),
      seen(fauxAssistantMessage("bounds checked")),
    `);
    const agent = path.join(dir, "agent");
    fs.mkdirSync(agent);
    const p = spawnPi(
      ["--mode", "json", "--no-session", "--no-skills", "--no-context-files", "--no-prompt-templates",
        "-e", faux, "-e", BG_EXT, "--model", "faux/faux-1", "test bounds"],
      { PI_CODING_AGENT_DIR: agent },
      "ignore",
    );
    const code = await new Promise((done) => p.proc.on("close", done));
    assert.strictEqual(code, 0, `pi exit ${code}\n${p.getErr()}`);
    const turns = readTurns(log);
    assert.strictEqual(turns.length, 3);
    const results = turns[1].messages.filter((m) => m.role === "toolResult");
    assert.strictEqual(results.length, 4);
    assert.strictEqual(results[0].isError, true, "0.5 min rejected");
    assert.match(results[0].text, /1 minute.*2 hours/);
    assert.strictEqual(results[1].isError, true, "121 min rejected");
    assert.match(results[1].text, /1 minute.*2 hours/);
    assert.strictEqual(results[2].isError, true, "empty message rejected");
    assert.strictEqual(results[3].isError, false, "120 min accepted");
    assert.match(results[3].text, /Timer timer-1 \(max-ok\) set/);
  });

  // ------------------------------------------------------------ Suite 2: bg_run, auto-backgrounding, cancel, timers, live.json, provenance
  const s2 = path.join(tmp, "main");
  const s2Agent = path.join(s2, "agent");
  const s2Sessions = path.join(s2, "sessions");
  const s2Live = path.join(s2, "live.json");
  fs.mkdirSync(s2Agent, { recursive: true });
  fs.mkdirSync(s2Sessions, { recursive: true });
  const log2 = path.join(s2, "turns.jsonl");
  const faux2 = path.join(s2, "faux.ts");

  writeFauxExtension(faux2, log2, `
    // Turn 0 (prompt 1): short blocking bash call
    seen(fauxAssistantMessage([fauxToolCall("bash", { command: "echo SHORT_OK" })], { stopReason: "toolUse" })),
    // Turn 1: ack short bash
    seen(fauxAssistantMessage("short done")),

    // Turn 2 (prompt 2): explicit bg_run for bash AND mock_drive_download, plus bad-args check
    seen(fauxAssistantMessage([
      fauxToolCall("bg_run", { tool: "bash", args: { command: "sleep 0.5 && echo BG_BASH_DONE" }, label: "build" }),
      fauxToolCall("bg_run", { tool: "mock_drive_download", args: { file: "report.pdf", delayMs: 650 }, label: "dl" }),
      fauxToolCall("bg_run", { tool: "mock_drive_download", args: { file: "missing-delay" } }),
    ], { stopReason: "toolUse" })),
    // Turn 3: check bg_list while jobs run, then go idle to be woken
    seen(fauxAssistantMessage([fauxToolCall("bg_list", {})], { stopReason: "toolUse" })),
    // Turn 4: go idle
    seen(fauxAssistantMessage("waiting for bg jobs")),
    // Turn 5 (woken by bg-1): ack
    seen(fauxAssistantMessage("got bg-1")),
    // Turn 6 (woken by bg-2): ack
    seen(fauxAssistantMessage("got bg-2")),

    // Turn 7 (prompt 3): auto-backgrounding a slow foreground bash command (> 1.2s test limit)
    seen(fauxAssistantMessage([fauxToolCall("bash", { command: "sleep 2.2 && echo AUTO_BG_BASH_DONE" })], { stopReason: "toolUse" })),
    // Turn 8: saw auto-background notice, go idle
    seen(fauxAssistantMessage("auto-bg noted")),
    // Turn 9 (woken when auto-bg bash finishes): ack
    seen(fauxAssistantMessage("auto-bg bash completed")),

    // Turn 10 (prompt 4): auto-backgrounding a slow non-shell tool (mock_drive_download)
    seen(fauxAssistantMessage([fauxToolCall("mock_drive_download", { file: "big.bin", delayMs: 2200 })], { stopReason: "toolUse" })),
    // Turn 11: saw auto-background notice, go idle
    seen(fauxAssistantMessage("auto-bg drive noted")),
    // Turn 12 (woken when auto-bg drive finishes): ack
    seen(fauxAssistantMessage("auto-bg drive completed")),

    // Turn 13 (prompt 5): bg_cancel a long-running background job + failing bg job notification
    seen(fauxAssistantMessage([
      fauxToolCall("bg_run", { tool: "bash", args: { command: "sleep 30" }, label: "to-cancel" }),
      fauxToolCall("bg_run", { tool: "bash", args: { command: "sleep 0.4 && echo BOOM >&2 && exit 7" }, label: "will-fail" }),
    ], { stopReason: "toolUse" })),
    // Turn 14: cancel bg-5 immediately, let bg-6 fail and wake us
    seen(fauxAssistantMessage([fauxToolCall("bg_cancel", { id: "bg-5" })], { stopReason: "toolUse" })),
    // Turn 15: idle
    seen(fauxAssistantMessage("cancelled bg-5")),
    // Turn 16 (woken by bg-6 failure): ack
    seen(fauxAssistantMessage("saw failure")),

    // Turn 17 (prompt 6): set two one-shot timers, cancel the second, let the first fire once
    seen(fauxAssistantMessage([
      fauxToolCall("timer_set", { minutes: 1 / 60, message: "Check the GPU queue", label: "gpu" }),
      fauxToolCall("timer_set", { minutes: 2 / 60, message: "Should be cancelled", label: "cancel-me" }),
    ], { stopReason: "toolUse" })),
    // Turn 18: list timers and cancel timer-2
    seen(fauxAssistantMessage([
      fauxToolCall("timer_list", {}),
      fauxToolCall("timer_cancel", { id: "timer-2" }),
    ], { stopReason: "toolUse" })),
    // Turn 19: go idle
    seen(fauxAssistantMessage("timer armed")),
    // Turn 20 (woken by timer-1): ack
    seen(fauxAssistantMessage("timer handled")),
  `);

  const pi = spawnPi(
    ["--mode", "rpc", "--no-skills", "--no-context-files", "--no-prompt-templates",
      "-e", faux2, "-e", LIVE_EXT, "-e", BG_EXT, "--model", "faux/faux-1"],
    {
      PI_CODING_AGENT_DIR: s2Agent,
      PI_CODING_AGENT_SESSION_DIR: s2Sessions,
      JARDIN_PI_LIVE: s2Live,
      JARDIN_TEST_BG_TIMEOUT_SEC: "1.2",
      JARDIN_TEST_TIMER_MIN_SEC: "0.5",
      JARDIN_TEST_TIMER_MAX_SEC: "10",
    },
  );

  await check("short foreground tool blocks normally and returns output directly", async () => {
    pi.prompt("run short command");
    await until("turn 1", () => readTurns(log2).length >= 2);
    const t1 = readTurns(log2)[1];
    const res = t1.messages.filter((m) => m.role === "toolResult").at(-1);
    assert.strictEqual(res.isError, false);
    assert.match(res.text, /SHORT_OK/);
    assert.doesNotMatch(res.text, /moved to the background/);
  });

  await check("bg_run runs bash and Drive-like tools in background, validates args, and wakes pi on completion", async () => {
    const start = Date.now();
    pi.prompt("run bg jobs");
    await until("turn 4 (idle after bg_run + bg_list)", () => readTurns(log2).length >= 5);
    const turns = readTurns(log2);
    const bgResults = turns[3].messages.filter((m) => m.role === "toolResult").slice(-3);
    assert.strictEqual(bgResults[0].isError, false);
    assert.match(bgResults[0].text, /Started background job bg-1 \(bash — build\)/);
    assert.strictEqual(bgResults[1].isError, false);
    assert.match(bgResults[1].text, /Started background job bg-2 \(mock_drive_download — dl\)/);
    assert.strictEqual(bgResults[2].isError, true, "missing required arg rejected synchronously");
    const listResult = turns[4].messages.filter((m) => m.role === "toolResult").at(-1);
    assert.match(listResult.text, /bg-1: bash — build \(running/);
    assert.match(listResult.text, /bg-2: mock_drive_download — dl \(running/);

    // Check live.json saw backgroundJobs (or wait for both wake turns).
    await until("woken by both bg jobs", () => readTurns(log2).length >= 7, 15_000);
    const allAfter = readTurns(log2);
    const msgTexts = allAfter[6].messages.map((m) => m.text).join("\n---\n");
    assert.match(msgTexts, /\[Background job bg-1 \(bash — build\) finished after/);
    assert.match(msgTexts, /BG_BASH_DONE/);
    assert.match(msgTexts, /\[Background job bg-2 \(mock_drive_download — dl\) finished after/);
    assert.match(msgTexts, /Downloaded report\.pdf after 650ms/);
    assert.ok(Date.now() - start < 10_000);
  });

  await check("slow foreground bash tool is auto-backgrounded at limit and wakes pi on completion", async () => {
    const t0 = Date.now();
    pi.prompt("run slow bash");
    await until("turn 8 (auto-backgrounded)", () => readTurns(log2).length >= 9);
    const promotedElapsed = Date.now() - t0;
    assert.ok(promotedElapsed < 2000, `should promote around 1.2s, took ${promotedElapsed}ms`);
    const t8 = readTurns(log2)[8];
    const res = t8.messages.filter((m) => m.role === "toolResult").at(-1);
    assert.strictEqual(res.isError, false);
    assert.match(res.text, /automatically moved to the background as job bg-3/);

    await until("turn 9 (woken when auto-bg bash completes)", () => readTurns(log2).length >= 10, 15_000);
    const t9 = readTurns(log2)[9];
    const last = t9.messages.at(-1);
    assert.match(last.text, /\[Background job bg-3 \(bash\) finished after .*auto-backgrounded/);
    assert.match(last.text, /AUTO_BG_BASH_DONE/);
  });

  await check("slow foreground non-shell tool (Drive-like) is also auto-backgrounded and notifies on completion", async () => {
    pi.prompt("run slow drive");
    await until("turn 11 (auto-backgrounded)", () => readTurns(log2).length >= 12);
    const t11 = readTurns(log2)[11];
    const res = t11.messages.filter((m) => m.role === "toolResult").at(-1);
    assert.match(res.text, /automatically moved to the background as job bg-4/);

    await until("turn 12 (woken when auto-bg drive completes)", () => readTurns(log2).length >= 13, 15_000);
    const t12 = readTurns(log2)[12];
    const last = t12.messages.at(-1);
    assert.match(last.text, /\[Background job bg-4 \(mock_drive_download\) finished after .*auto-backgrounded/);
    assert.match(last.text, /Downloaded big\.bin after 2200ms/);
  });

  await check("bg_cancel stops a running job silently; failing bg job triggers failure notification", async () => {
    pi.prompt("cancel and fail");
    await until("turn 16 (woken by failing bg-6)", () => readTurns(log2).length >= 17, 15_000);
    const turns = readTurns(log2);
    const cancelRes = turns[15].messages.filter((m) => m.role === "toolResult").at(-1);
    assert.match(cancelRes.text, /Cancelled background job bg-5/);
    const failMsg = turns[16].messages.at(-1);
    assert.match(failMsg.text, /\[Background job bg-6 \(bash — will-fail\) failed after/);
    assert.match(failMsg.text, /BOOM/);
    assert.match(failMsg.text, /Command exited with code 7/);
  });

  await check("agent one-shot timer is non-blocking, wakes pi once (not repeating), and timer_cancel works", async () => {
    const t0 = Date.now();
    pi.prompt("set timers");
    await until("turn 19 (timer armed)", () => readTurns(log2).length >= 20);
    assert.ok(Date.now() - t0 < 900, "timer_set returned immediately without blocking");
    const turnsBefore = readTurns(log2);
    const listRes = turnsBefore[19].messages.filter((m) => m.role === "toolResult").slice(-2);
    assert.match(listRes[0].text, /timer-1 \(gpu\)/);
    assert.match(listRes[0].text, /timer-2 \(cancel-me\)/);
    assert.match(listRes[1].text, /Cancelled timer timer-2/);

    // Check live.json has active timer while armed!
    const live = JSON.parse(fs.readFileSync(s2Live, "utf8"));
    assert.ok(Array.isArray(live.timers) && live.timers.some((t) => t.id === "timer-1"), `live.json timers: ${JSON.stringify(live.timers)}`);

    // Wait for timer-1 to fire and wake pi
    await until("turn 20 (woken by timer-1)", () => readTurns(log2).length >= 21, 10_000);
    const t20 = readTurns(log2)[20];
    const msg = t20.messages.at(-1);
    assert.match(msg.text, /^\[Automatic timer set by the agent on .*; one-shot after .*; not from the user\] \(gpu\)/);
    assert.match(msg.text, /Check the GPU queue$/);

    // Wait 2.5s more: neither timer-1 (one-shot) nor timer-2 (cancelled) fires!
    await sleep(2500);
    assert.strictEqual(readTurns(log2).length, 21, "one-shot timer did not repeat and cancelled timer did not fire");
  });

  await check("background job and timer messages are custom_message entries, never user messages (provenance intact)", async () => {
    const files = fs.readdirSync(s2Sessions).filter((f) => f.endsWith(".jsonl"));
    assert.strictEqual(files.length, 1);
    const entries = fs.readFileSync(path.join(s2Sessions, files[0]), "utf8")
      .split("\n").filter(Boolean).map((l) => JSON.parse(l));
    const userMsgs = entries.filter((e) => e.type === "message" && e.message?.role === "user");
    // Exactly the 6 prompts we sent — none of the bg job or timer wakeups!
    assert.strictEqual(userMsgs.length, 6, `expected 6 user messages, got ${userMsgs.length}`);
    const customMsgs = entries.filter((e) => e.type === "custom_message");
    assert.ok(customMsgs.some((e) => e.customType === "jardin-bg-job"), "bg job custom messages persisted");
    assert.ok(customMsgs.some((e) => e.customType === "jardin-agent-timer"), "agent timer custom message persisted");
  });

  pi.proc.kill("SIGTERM");
  await sleep(300);

  // ------------------------------------------------------------ Suite 3: no caps (>20 jobs and >20 timers)
  await check("no count cap: 25 background jobs and 25 active timers accepted simultaneously", async () => {
    const dir = path.join(tmp, "nocap");
    fs.mkdirSync(dir, { recursive: true });
    const agent = path.join(dir, "agent");
    fs.mkdirSync(agent);
    const log = path.join(dir, "turns.jsonl");
    const faux = path.join(dir, "faux.ts");
    const bgCalls = Array.from({ length: 25 }, (_, i) =>
      `fauxToolCall("bg_run", { tool: "mock_drive_download", args: { file: "f${i}.bin", delayMs: 20000 }, label: "j${i}" })`
    ).join(",\n        ");
    const timerCalls = Array.from({ length: 25 }, (_, i) =>
      `fauxToolCall("timer_set", { minutes: 10, message: "m${i}", label: "t${i}" })`
    ).join(",\n        ");
    writeFauxExtension(faux, log, `
      seen(fauxAssistantMessage([
        ${bgCalls},
        ${timerCalls},
      ], { stopReason: "toolUse" })),
      seen(fauxAssistantMessage([
        fauxToolCall("bg_list", {}),
        fauxToolCall("timer_list", {}),
      ], { stopReason: "toolUse" })),
      seen(fauxAssistantMessage("all 25+25 active")),
    `);
    const p = spawnPi(
      ["--mode", "json", "--no-session", "--no-skills", "--no-context-files", "--no-prompt-templates",
        "-e", faux, "-e", BG_EXT, "--model", "faux/faux-1", "test no caps"],
      { PI_CODING_AGENT_DIR: agent, JARDIN_PI_BG_STATE: path.join(dir, "background.json") },
      "ignore",
    );
    const code = await new Promise((done) => p.proc.on("close", done));
    assert.strictEqual(code, 0, `pi exit ${code}\n${p.getErr()}`);
    const turns = readTurns(log);
    const results = turns[1].messages.filter((m) => m.role === "toolResult");
    assert.strictEqual(results.length, 50, `expected 50 tool results, got ${results.length}`);
    assert.ok(results.every((r) => !r.isError), `some calls errored: ${results.filter((r) => r.isError).map((r) => r.text).join(" | ")}`);
    const state = JSON.parse(fs.readFileSync(path.join(dir, "background.json"), "utf8"));
    assert.strictEqual(state.jobs.length, 25);
    assert.strictEqual(state.timers.length, 25);
  });

  // ------------------------------------------------------------ Suite 4: WebP quality 80 strictly enforced on bg_run images
  await check("background job images are converted to WebP q80 and unconvertible images are omitted", async () => {
    const dir = path.join(tmp, "webp");
    fs.mkdirSync(dir, { recursive: true });
    const agent = path.join(dir, "agent");
    fs.mkdirSync(agent);
    const log = path.join(dir, "turns.jsonl");
    const realCwebp = execFileSync("sh", ["-c", "command -v cwebp"]).toString().trim();
    const argsLog = path.join(dir, "cwebp-args.txt");
    const cwebp = path.join(dir, "cwebp-wrapper");
    fs.writeFileSync(cwebp, `#!/bin/sh\nprintf '%s\\n' "$@" > ${JSON.stringify(argsLog)}\nexec ${JSON.stringify(realCwebp)} "$@"\n`, { mode: 0o755 });
    const pngBase64 = makePng(24, 16).toString("base64");
    const faux = path.join(dir, "faux.ts");
    fs.writeFileSync(faux, `
import { appendFileSync } from "node:fs";
import { fauxProvider, fauxAssistantMessage, fauxToolCall } from "@earendil-works/pi-ai";
import { Type } from "typebox";

const inspect = (context: any) => {
  const images: any[] = [];
  const texts: string[] = [];
  for (const m of context.messages) {
    if (typeof m.content === "string") texts.push(m.content);
    else if (Array.isArray(m.content)) {
      for (const b of m.content) {
        if (b?.type === "image") images.push({ mimeType: b.mimeType, data: b.data });
        if (b?.type === "text") texts.push(b.text);
      }
    }
  }
  return { images, texts };
};

export default function (pi: any) {
  pi.registerTool({
    name: "mock_bg_image",
    label: "Mock image tool",
    description: "Returns a valid PNG, corrupt PNG, or unsupported BMP",
    parameters: Type.Object({ mode: Type.String() }),
    async execute(_id: string, p: { mode: string }) {
      await new Promise((r) => setTimeout(r, 150));
      if (p.mode === "valid") {
        return { content: [{ type: "text", text: "here is valid" }, { type: "image", mimeType: "image/png", data: ${JSON.stringify(pngBase64)} }] };
      }
      if (p.mode === "corrupt") {
        return { content: [{ type: "text", text: "here is corrupt" }, { type: "image", mimeType: "image/png", data: Buffer.from("not-a-png").toString("base64") }] };
      }
      return { content: [{ type: "text", text: "here is bmp" }, { type: "image", mimeType: "image/bmp", data: Buffer.from("BM").toString("base64") }] };
    },
  });
  const faux = fauxProvider({ provider: "faux", models: [{ id: "faux-1" }] });
  faux.setResponses([
    (ctx: any) => { appendFileSync(${JSON.stringify(log)}, JSON.stringify(inspect(ctx)) + "\\n"); return fauxAssistantMessage([
      fauxToolCall("bg_run", { tool: "mock_bg_image", args: { mode: "valid" }, label: "valid-img" }),
      fauxToolCall("bg_run", { tool: "mock_bg_image", args: { mode: "corrupt" }, label: "corrupt-img" }),
      fauxToolCall("bg_run", { tool: "mock_bg_image", args: { mode: "bmp" }, label: "bmp-img" }),
    ], { stopReason: "toolUse" }); },
    (ctx: any) => { appendFileSync(${JSON.stringify(log)}, JSON.stringify(inspect(ctx)) + "\\n"); return fauxAssistantMessage("waiting"); },
    (ctx: any) => { appendFileSync(${JSON.stringify(log)}, JSON.stringify(inspect(ctx)) + "\\n"); return fauxAssistantMessage("got 1"); },
    (ctx: any) => { appendFileSync(${JSON.stringify(log)}, JSON.stringify(inspect(ctx)) + "\\n"); return fauxAssistantMessage("got 2"); },
    (ctx: any) => { appendFileSync(${JSON.stringify(log)}, JSON.stringify(inspect(ctx)) + "\\n"); return fauxAssistantMessage("got 3"); },
  ]);
  pi.registerProvider(faux.provider);
}
`);
    const p = spawnPi(
      ["--mode", "rpc", "--no-session", "--no-skills", "--no-context-files", "--no-prompt-templates",
        "-e", faux, "-e", BG_EXT, "--model", "faux/faux-1"],
      { PI_CODING_AGENT_DIR: agent, JARDIN_PI_BG_STATE: path.join(dir, "background.json"), JARDIN_TEST_CWEBP: cwebp },
    );
    p.prompt("run images");
    await until("all 3 bg image wakeups", () => readTurns(log).length >= 5, 15_000);
    const finalTurn = readTurns(log)[4];
    assert.strictEqual(finalTurn.images.length, 1, `only valid converted image should enter context, got ${finalTurn.images.map((i) => i.mimeType).join(",")}`);
    assert.strictEqual(finalTurn.images[0].mimeType, "image/webp");
    const webpBytes = Buffer.from(finalTurn.images[0].data, "base64");
    assert.strictEqual(webpBytes.subarray(0, 4).toString("ascii"), "RIFF");
    assert.strictEqual(webpBytes.subarray(8, 12).toString("ascii"), "WEBP");
    const cwebpArgs = fs.readFileSync(argsLog, "utf8").trim().split("\n");
    const qi = cwebpArgs.indexOf("-q");
    assert.ok(qi >= 0 && cwebpArgs[qi + 1] === "80", `expected -q 80, got ${cwebpArgs.join(" ")}`);
    const allText = finalTurn.texts.join("\n");
    assert.match(allText, /omitted: failed WebP quality 80 conversion \(image\/png\)/);
    assert.match(allText, /omitted: failed WebP quality 80 conversion \(image\/bmp\)/);
    p.proc.kill("SIGTERM");
    await sleep(200);
  });

  // ------------------------------------------------------------ Suite 5: survives server restart (disk persistence)
  await check("state persists across restart: overdue timer fires, future timer resumes, interrupted job notifies once", async () => {
    const dir = path.join(tmp, "restart");
    const agent = path.join(dir, "agent");
    const stateFile = path.join(dir, "state", "pi-live", "background.json");
    fs.mkdirSync(path.dirname(stateFile), { recursive: true });
    fs.mkdirSync(agent, { recursive: true });
    const now = Date.now();
    // Simulate state left behind after a hard server kill (SIGKILL) while a job ran and two timers were armed.
    fs.writeFileSync(stateFile, JSON.stringify({
      v: 1,
      nextJobId: 2,
      nextTimerId: 3,
      jobs: [{
        id: "bg-1",
        tool: "bash",
        label: "train-model",
        argsSummary: "python train.py",
        status: "running",
        promoted: true,
        startedAt: now - 400_000,
        backgroundedAt: now - 100_000,
        finishedAt: null,
        output: "epoch 3/10 loss=0.42",
        finalText: null,
        outputFile: "/run/pi-live/bg-output/jardin-bg-bg-1.txt",
        error: null,
      }],
      timers: [
        {
          id: "timer-1",
          label: "overdue-check",
          message: "Overdue reminder after restart",
          delaySec: 60,
          createdAt: now - 120_000,
          fireAt: now - 60_000,
          firedAt: null,
          status: "active",
        },
        {
          id: "timer-2",
          label: "future-check",
          message: "Future reminder resumed",
          delaySec: 60,
          createdAt: now,
          fireAt: now + 900,
          firedAt: null,
          status: "active",
        },
      ],
      pendingMessages: [],
    }));
    const log = path.join(dir, "turns.jsonl");
    const faux = path.join(dir, "faux.ts");
    writeFauxExtension(faux, log, `
      seen(fauxAssistantMessage("ack 1")),
      seen(fauxAssistantMessage("ack 2")),
      seen(fauxAssistantMessage("ack 3")),
    `);
    const p = spawnPi(
      ["--mode", "rpc", "--no-session", "--no-skills", "--no-context-files", "--no-prompt-templates",
        "-e", faux, "-e", LIVE_EXT, "-e", BG_EXT, "--model", "faux/faux-1"],
      {
        PI_CODING_AGENT_DIR: agent,
        JARDIN_PI_LIVE: path.join(dir, "state", "pi-live", "live.json"),
        JARDIN_PI_BG_STATE: stateFile,
      },
    );
    const hasAll3 = () => {
      const turns = readTurns(log);
      const joined = turns.flatMap((t) => t.messages.map((m) => m.text)).join("\n---\n");
      return /bg-1 \(bash — train-model\) was interrupted/.test(joined)
        && /Overdue reminder after restart/.test(joined)
        && /Future reminder resumed/.test(joined);
    };
    try {
      await until("all 3 restart wakeups (interrupted job, overdue timer, future timer)", hasAll3, 15_000);
    } catch (e) {
      throw new Error(`${e.message}\nturns=${JSON.stringify(readTurns(log))}\nstderr=${p.getErr().slice(-1000)}\nstdout=${p.getOut().slice(-1000)}`);
    }
    const texts = readTurns(log).flatMap((t) => t.messages.map((m) => m.text)).join("\n---\n");
    assert.match(texts, /bg-1 \(bash — train-model\) was interrupted by a session\/server restart/);
    assert.match(texts, /epoch 3\/10 loss=0\.42/);
    assert.match(texts, /while session was stopped; delivered on resume/);
    assert.match(texts, /Overdue reminder after restart/);
    assert.match(texts, /Future reminder resumed/);
    p.proc.kill("SIGTERM");
    await sleep(300);

    // Second restart must NOT re-emit the interrupted job or fired timers.
    const log2r = path.join(dir, "turns2.jsonl");
    const faux2r = path.join(dir, "faux2.ts");
    writeFauxExtension(faux2r, log2r, `seen(fauxAssistantMessage("unexpected"))`);
    const p2 = spawnPi(
      ["--mode", "rpc", "--no-session", "--no-skills", "--no-context-files", "--no-prompt-templates",
        "-e", faux2r, "-e", BG_EXT, "--model", "faux/faux-1"],
      { PI_CODING_AGENT_DIR: agent, JARDIN_PI_BG_STATE: stateFile },
    );
    await sleep(1200);
    assert.strictEqual(readTurns(log2r).length, 0, "already-notified items must not re-fire on second restart");
    p2.proc.kill("SIGTERM");
    await sleep(200);
  });

  // ------------------------------------------------------------ Suite 6: compaction race deferral (deterministic)
  await check("wakeups during compaction are deferred until compaction finishes", async () => {
    const dir = path.join(tmp, "compact");
    const agent = path.join(dir, "agent");
    const stateFile = path.join(dir, "background.json");
    fs.mkdirSync(agent, { recursive: true });
    fs.writeFileSync(path.join(agent, "settings.json"), JSON.stringify({ compaction: { keepRecentTokens: 10 } }));
    const log = path.join(dir, "events.jsonl");
    const faux = path.join(dir, "faux.ts");
    fs.writeFileSync(faux, `
import { appendFileSync } from "node:fs";
import { fauxProvider, fauxAssistantMessage, fauxToolCall } from "@earendil-works/pi-ai";
export default function (pi: any) {
  let sentDuringCompact = false;
  let compacting = false;
  pi.on("session_before_compact", async (event: any) => {
    compacting = true;
    appendFileSync(${JSON.stringify(log)}, JSON.stringify({ ev: "before_compact", at: Date.now() }) + "\\n");
    // Hold compaction open for 1500ms while the 800ms background job finishes right in the middle.
    await new Promise((r) => setTimeout(r, 1500));
    return {
      compaction: {
        summary: "Test compaction summary",
        firstKeptEntryId: event.preparation.firstKeptEntryId,
        tokensBefore: event.preparation.tokensBefore,
      },
    };
  });
  pi.on("session_compact", async () => {
    compacting = false;
    appendFileSync(${JSON.stringify(log)}, JSON.stringify({ ev: "compact_done", at: Date.now() }) + "\\n");
  });
  pi.on("session_compact_failed", async () => {
    compacting = false;
    appendFileSync(${JSON.stringify(log)}, JSON.stringify({ ev: "compact_failed", at: Date.now() }) + "\\n");
  });
  pi.on("before_agent_start", async (e: any) => {
    if (e.messageType === "custom" && e.message?.customType === "jardin-bg-job") {
      appendFileSync(${JSON.stringify(log)}, JSON.stringify({ ev: "bg_turn_start", at: Date.now(), duringCompact: compacting, sentDuringCompact }) + "\\n");
    }
  });
  pi.on("message_start", async (e: any) => {
    if (e?.message?.role === "custom" && e.message.customType === "jardin-bg-job") {
      if (compacting) sentDuringCompact = true;
      appendFileSync(${JSON.stringify(log)}, JSON.stringify({ ev: "bg_delivered", at: Date.now(), duringCompact: compacting }) + "\\n");
    }
  });
  const faux = fauxProvider({ provider: "faux", models: [{ id: "faux-1" }] });
  faux.setResponses([
    fauxAssistantMessage("warmup done ".repeat(40)),
    fauxAssistantMessage([fauxToolCall("bg_run", { tool: "bash", args: { command: "sleep 0.8 && echo DEFER_OK" }, label: "defer" })], { stopReason: "toolUse" }),
    fauxAssistantMessage("job launched"),
    fauxAssistantMessage("received after compact"),
  ]);
  pi.registerProvider(faux.provider);
}
`);
    const p = spawnPi(
      ["--mode", "rpc", "--no-session", "--no-skills", "--no-context-files", "--no-prompt-templates",
        "-e", BG_EXT, "-e", faux, "--model", "faux/faux-1"],
      { PI_CODING_AGENT_DIR: agent, JARDIN_PI_BG_STATE: stateFile },
    );
    // Warm up so compaction has a prior message, then wait until idle.
    p.prompt("warmup message ".repeat(40));
    await until("warmup settled", () => p.getOut().includes('"type":"agent_settled"'), 10_000);
    const settledBefore = () => (p.getOut().match(/"type":"agent_settled"/g) || []).length;
    p.prompt("start defer job");
    await until("job launched and turn settled", () => {
      try {
        return JSON.parse(fs.readFileSync(stateFile, "utf8")).jobs.length === 1 && settledBefore() >= 2;
      } catch {
        return false;
      }
    }, 10_000);
    p.proc.stdin.write(JSON.stringify({ type: "compact" }) + "\n");
    try {
      await until("before_compact seen", () => readTurns(log).some((e) => e.ev === "before_compact"), 10_000);
    } catch (e) {
      throw new Error(`${e.message}\nstdout=${p.getOut().slice(-1500)}\nstderr=${p.getErr().slice(-1000)}`);
    }
    // Wait until bg job finishes while inside compaction window (must be queued, not delivered).
    await until("bg job queued in pendingMessages during compaction", () => {
      try {
        const s = JSON.parse(fs.readFileSync(stateFile, "utf8"));
        return s.jobs[0]?.status === "completed" && s.pendingMessages.length >= 1;
      } catch {
        return false;
      }
    }, 5_000);
    await until("bg wakeup delivered", () => readTurns(log).some((e) => e.ev === "bg_turn_start"), 10_000);
    const evs = readTurns(log);
    const delivered = evs.find((e) => e.ev === "bg_turn_start");
    assert.strictEqual(delivered.duringCompact, false, `bg wakeup must not start during compaction: ${JSON.stringify(evs)}`);
    assert.strictEqual(delivered.sentDuringCompact, false, `bg message must not be delivered during compaction: ${JSON.stringify(evs)}`);
    const compactIdx = evs.findIndex((e) => e.ev === "compact_done" || e.ev === "compact_failed");
    const turnIdx = evs.findIndex((e) => e.ev === "bg_turn_start");
    assert.ok(compactIdx >= 0 && turnIdx > compactIdx, `expected compact end before bg_turn_start: ${JSON.stringify(evs)}`);
    p.proc.kill("SIGTERM");
    await sleep(200);
  });

  fs.rmSync(tmp, { recursive: true, force: true });
  console.log(failures ? `${failures} failed` : "all passed");
  process.exit(failures ? 1 : 0);
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
