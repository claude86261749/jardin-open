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
const { spawn } = require("child_process");

const PI = process.argv[2] || process.env.JARDIN_PI || "pi";
const BG_EXT = path.join(__dirname, "..", "agents", "pi_background.ts");
const LIVE_EXT = path.join(__dirname, "..", "agents", "pi_live.ts");
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "pi-bg-"));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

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
  fs.rmSync(tmp, { recursive: true, force: true });
  console.log(failures ? `${failures} failed` : "all passed");
  process.exit(failures ? 1 : 0);
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
