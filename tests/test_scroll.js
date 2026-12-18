// While an answer is being written, nothing you're reading moves: a chat's and a code session's
// conversation keep still (or follow the end, where they should), and what's already drawn isn't
// drawn again (its scroll, what you opened, its images stay).
//
//   node tests/test_scroll.js "$(nix build .#serve --no-link --print-out-paths)/bin/jardin-serve"
//
// Starts the server on a throwaway data folder (JARDIN_UI is this checkout's ui/), and streams
// made-up output into the page: the chat's partial answers and a code session's steps, as the
// server sends them. Needs Playwright with Chromium (require("playwright")).
"use strict";
const assert = require("assert");
const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawn } = require("child_process");
const { chromium } = require("playwright");

const BIN = process.argv[2];
if (!BIN) { console.error("usage: node tests/test_scroll.js <jardin-serve>"); process.exit(2); }
const PORT = 8800 + Math.floor(Math.random() * 100);
const BASE = `http://127.0.0.1:${PORT}`;
const data = fs.mkdtempSync(path.join(os.tmpdir(), "jardin-scroll-"));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function api(key, method, p, body) {
  const r = await fetch(BASE + p, { method, headers: { authorization: `Bearer ${key}`, "content-type": "application/json" },
    body: body ? JSON.stringify(body) : undefined });
  const t = await r.text();
  if (!r.ok) throw new Error(`${method} ${p}: ${r.status} ${t}`);
  return t ? JSON.parse(t) : null;
}

(async () => {
  const server = spawn(BIN, [], { env: { ...process.env, JARDIN_DATA: data, PORT: String(PORT), JARDIN_UI: path.join(__dirname, "..", "ui") },
    stdio: ["ignore", "ignore", "pipe"] });
  let failures = 0;
  try {
    let key = null;
    for (let i = 0; i < 120 && !key; i++) {
      try { key = fs.readFileSync(path.join(data, "signin-url"), "utf8").trim().split("key=")[1]; } catch { await sleep(250); }
    }
    assert.ok(key, "the server wrote its sign-in link");
    for (let i = 0; i < 60; i++) { try { await api(key, "GET", "/api/bootstrap"); break; } catch { await sleep(250); } }

    // A chat with a message waiting for its answer, and a pi session (a made-up pi account).
    const chat = await api(key, "POST", "/api/chats", { title: "Scroll", settings: { provider: "aistudio" } });
    for (let i = 0; i < 12; i++) await api(key, "POST", `/api/chats/${chat.id}/messages`, { text: `question ${i}\n\n${"words ".repeat(120)}` });
    const pi = path.join(data, "pi-src/.pi/agent");
    fs.mkdirSync(pi, { recursive: true });
    fs.writeFileSync(path.join(pi, "auth.json"), JSON.stringify({ anthropic: { type: "api_key", key: "not-a-key" } }));
    await api(key, "POST", "/api/code/accounts/import", { folder: path.dirname(path.dirname(pi)), kind: "pi", label: "test" });
    await api(key, "POST", "/api/code/projects", { name: "p", description: "", repos: [] });
    const sess = await api(key, "POST", "/api/code/sessions", { title: "scroll", repos: [], project: "p", agent: "pi", start: false });

    const browser = await chromium.launch();
    const page = await (await browser.newContext({ viewport: { width: 1280, height: 800 } })).newPage();
    const errors = [];
    page.on("pageerror", (e) => errors.push(e.message));
    await page.goto(`${BASE}/?key=${key}`);
    const check = async (name, fn) => {
      try { await fn(); console.log(`ok   ${name}`); } catch (e) { failures++; console.log(`FAIL ${name}\n     ${e.message.split("\n")[0]}`); }
    };
    const frames = (n = 2) => page.evaluate((n) => new Promise((r) => { const f = (k) => (k ? requestAnimationFrame(() => f(k - 1)) : r()); f(n); }), n);

    // ---------------------------------------------------------------- a code session
    await page.goto(`${BASE}/#code/${sess.id}`);
    await page.waitForSelector(".cc-steps");
    await page.evaluate(() => {
      window.T = { seq: 0, step(role, content, extra = {}) { return { id: `s${++T.seq}`, seq: T.seq, role, at: Date.now() / 1000, content, ...extra }; } };
      const steps = [];
      for (let i = 0; i < 30; i++) {
        steps.push(T.step("user", [{ type: "text", text: `ask ${i}` }]));
        steps.push(T.step("assistant", [{ type: "thinking", text: `reasoning ${i}\n`.repeat(4) }, { type: "toolCall", id: `c${i}`, name: "bash", tool: "bash", arguments: { command: `ls ${i}` }, target: `ls ${i}` }]));
        steps.push(T.step("toolResult", [], { toolCallId: `c${i}`, tool: "bash", command: { command: `ls ${i}`, output: "out\n".repeat(80), exit: 0 } }));
        steps.push(T.step("assistant", [{ type: "text", text: `Answer ${i}.\n\n${"Some text. ".repeat(60)}\n\n![pic](pic${i}.png)\n\n${"More. ".repeat(40)}` }]));
      }
      CodeChat.onState({ state: "working" }, true, { agent: "pi" });
      CodeChat.onSteps({ reset: true, steps, agent: "pi" });
      // The agent writes: a reply that grows, then a tool, then the reply again; it stops and starts.
      window.stream = (n) => {
        const reply = T.step("assistant", [{ type: "text", text: "" }], { busy: true });
        for (let i = 0; i < n; i++) {
          reply.content = [{ type: "text", text: `${"Streaming words. ".repeat(10 * (i + 1))}\n\n${i > 3 ? "```js\nconst x = 1;\n```\n\n" : ""}${"tail ".repeat(i)}` }];
          const tools = i % 4 === 2 ? [T.step("assistant", [{ type: "toolCall", id: `n${i}`, name: "bash", tool: "bash", arguments: { command: "make" }, target: "make" }], { busy: true }),
            T.step("toolResult", [], { toolCallId: `n${i}`, tool: "bash", busy: i % 8 === 2, command: { command: "make", output: "building\n".repeat(5 * i) } })] : [];
          CodeChat.onSteps({ steps: [{ ...reply, content: reply.content.map((b) => ({ ...b })) }, ...tools] });
          CodeChat.onState({ state: i % 3 ? "working" : "idle" }, true, { agent: "pi" });
        }
      };
    });
    await frames(3);
    const ccScroll = ".cc-scroll";
    // The element at the top of the view, and where it is on screen.
    const probe = (box) => page.evaluate((box) => {
      const b = document.querySelector(box), y = b.getBoundingClientRect().top;
      const all = [...b.querySelectorAll("p, li, pre, summary, .bubble, h1, h2, h3")].filter((e) => e.getBoundingClientRect().height > 0);
      const el = all.find((e) => e.getBoundingClientRect().top >= y);
      if (!el) return null;
      el.dataset.probe ||= String(Math.random());
      return { id: el.dataset.probe, at: el.getBoundingClientRect().top - y };
    }, box);
    const where = (box, p) => page.evaluate(([box, id]) => {
      const b = document.querySelector(box), el = document.querySelector(`[data-probe="${id}"]`);
      return el ? el.getBoundingClientRect().top - b.getBoundingClientRect().top : null;
    }, [box, p.id]);

    await check("code: reading in the middle, the text you read stays put while the agent writes", async () => {
      await page.evaluate(() => { const s = document.querySelector(".cc-scroll"); s.scrollTop = s.scrollHeight / 2; });
      await frames();
      const p = await probe(ccScroll);
      for (let round = 0; round < 6; round++) {
        await page.evaluate(() => stream(8));
        await frames();
        const now = await where(ccScroll, p);
        assert.ok(now !== null, "the paragraph you were reading is still in the page (not drawn again)");
        assert.ok(Math.abs(now - p.at) < 1, `it moved by ${(now - p.at).toFixed(1)} px`);
      }
    });
    await check("code: at the end with follow off, the view stays and Latest shows", async () => {
      await page.evaluate(() => { UI.set("codeFollow", false); const s = document.querySelector(".cc-scroll"); s.scrollTop = s.scrollHeight; });
      await frames();
      const p = await probe(ccScroll);
      await page.evaluate(() => stream(10));
      await frames();
      const now = await where(ccScroll, p);
      assert.ok(Math.abs(now - p.at) < 1, `it moved by ${(now - p.at).toFixed(1)} px`);
      assert.ok(await page.evaluate(() => document.querySelector(".code-chat .jump").classList.contains("show")), "Latest shows");
    });
    await check("code: at the end with follow on, it stays at the end", async () => {
      await page.evaluate(() => { UI.set("codeFollow", true); const s = document.querySelector(".cc-scroll"); s.scrollTop = s.scrollHeight; });
      await frames();
      for (let round = 0; round < 4; round++) {
        await page.evaluate(() => stream(5));
        await frames();
        const gap = await page.evaluate(() => { const s = document.querySelector(".cc-scroll"); return s.scrollHeight - s.scrollTop - s.clientHeight; });
        assert.ok(gap < 2, `${gap.toFixed(0)} px from the end`);
      }
      await page.evaluate(() => UI.set("codeFollow", false));
    });
    // At the end of what's there, with nothing new coming: whatever changes height below the
    // view (the line saying the agent works, a work group) must not move what you see.
    const atEnd = () => page.evaluate(() => { UI.set("codeFollow", false); const s = document.querySelector(".cc-scroll"); s.scrollTop = s.scrollHeight; });
    await check("code: at the end, the agent stopping and starting doesn't move the view", async () => {
      await page.evaluate(() => CodeChat.onState({ state: "working" }, true, { agent: "pi" }));
      await atEnd();
      await frames();
      const p = await probe(ccScroll);
      for (const state of ["idle", "working", "idle", "working", "idle"]) {
        await page.evaluate((state) => CodeChat.onState({ state }, true, { agent: "pi" }), state);
        await frames();
        const now = await where(ccScroll, p);
        assert.ok(Math.abs(now - p.at) < 1, `${state}: it moved by ${(now - p.at).toFixed(1)} px`);
      }
    });
    await check("code: at the end, a work group finishing doesn't move the view", async () => {
      await page.evaluate(() => {
        window.job = T.step("assistant", [{ type: "toolCall", id: "job", name: "bash", tool: "bash", arguments: { command: "make" }, target: "make" }], { busy: true });
        window.jobRes = (busy) => ({ id: "job-res", seq: job.seq + 1, role: "toolResult", content: [], toolCallId: "job", tool: "bash", busy, command: { command: "make", output: "x\n".repeat(30), exit: busy ? null : 0 } });
        CodeChat.onSteps({ steps: [job, jobRes(true)] });
      });
      await frames();
      await atEnd();
      await frames();
      const p = await probe(ccScroll);
      await page.evaluate(() => { CodeChat.onSteps({ steps: [{ ...job, busy: false }, jobRes(false)] }); CodeChat.onState({ state: "idle" }, true, { agent: "pi" }); });
      await frames();
      const now = await where(ccScroll, p);
      assert.ok(Math.abs(now - p.at) < 1, `it moved by ${(now - p.at).toFixed(1)} px`);
    });
    await check("code: a long reasoning you scrolled inside keeps its scroll", async () => {
      const top = await page.evaluate(async () => {
        CodeChat.onSteps({ steps: [T.step("assistant", [{ type: "thinking", text: "a thought\n".repeat(400) }], { busy: false })] });
        await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
        const t = [...document.querySelectorAll(".cc-thinking")].sort((a, b) => b.scrollHeight - a.scrollHeight)[0];
        if (!t || t.scrollHeight <= t.clientHeight + 50) throw new Error("no reasoning to scroll");
        t.dataset.which = "long";
        t.scrollTop = 120;
        return t.scrollTop;
      });
      await page.evaluate(() => stream(6));
      await frames();
      const now = await page.evaluate(() => document.querySelector('.cc-thinking[data-which="long"]')?.scrollTop ?? null);
      assert.ok(now !== null, "the reasoning is the same node");
      assert.ok(Math.abs(now - top) < 2, `its scroll went from ${top} to ${now}`);
    });
    await check("code: the reply being written keeps its first paragraphs as it grows", async () => {
      await page.evaluate(() => {
        window.growing = T.step("assistant", [{ type: "text", text: "First.\n\nSecond." }], { busy: true });
        CodeChat.onSteps({ steps: [growing] });
      });
      await frames();
      await page.evaluate(() => { document.querySelector(".cc-reply:last-of-type .md p, .cc-steps > .cc-reply:last-child .md p").dataset.mark = "x"; });
      for (let i = 1; i < 6; i++) {
        await page.evaluate((i) => CodeChat.onSteps({ steps: [{ ...growing, content: [{ type: "text", text: `First.\n\nSecond.${" more".repeat(i * 20)}` }] }] }), i);
        await frames();
      }
      const kept = await page.evaluate(() => [...document.querySelectorAll(".cc-reply .md p")].some((p) => p.dataset.mark === "x"));
      assert.ok(kept, "the first paragraph is the same node");
    });
    await check("code: earlier turns aren't drawn again (same nodes, same images)", async () => {
      const before = await page.evaluate(() => { const n = document.querySelector('.cc-steps [data-key="s4:0"]'); n.dataset.mark = "x"; return !!n.querySelector("img"); });
      await page.evaluate(() => stream(6));
      await frames();
      const same = await page.evaluate(() => document.querySelector('.cc-steps [data-key="s4:0"]')?.dataset.mark === "x");
      assert.ok(before && same, "the turn with its image is the same node");
    });
    await check("code: a work group stays closed while the agent works, and one you opened stays open", async () => {
      const opened = await page.evaluate(() => {
        const groups = [...document.querySelectorAll(".cc-work")];
        const g = groups[3]; g.open = true; return groups.filter((x) => x.open).length;
      });
      await page.evaluate(() => stream(9));
      await frames();
      const r = await page.evaluate(() => { const groups = [...document.querySelectorAll(".cc-work")]; return { open: groups.filter((x) => x.open).length, fourth: groups[3].open }; });
      assert.strictEqual(r.fourth, true, "the group you opened");
      assert.strictEqual(r.open, opened, "no group opened by itself");
    });
    await check("code: a command's output you scrolled keeps its scroll as more comes in", async () => {
      const top = await page.evaluate(async () => {
        const reply = T.step("assistant", [{ type: "toolCall", id: "live", name: "bash", tool: "bash", arguments: { command: "watch" }, target: "watch" }], { busy: true });
        const res = (n, busy) => T.step("toolResult", [], { id: "live-res", toolCallId: "live", tool: "bash", busy, command: { command: "watch", output: "line\n".repeat(n) } });
        window.live = { reply, res };
        CodeChat.onSteps({ steps: [reply, { ...res(200, true), seq: reply.seq + 1 }] });
        await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
        const g = [...document.querySelectorAll(".cc-work")].at(-1); g.open = true;
        const row = [...g.querySelectorAll(".cc-step")].find((r) => r.querySelector("summary").textContent.includes("watch")); row.open = true;
        await new Promise((r) => setTimeout(r, 50));
        const pre = [...row.querySelectorAll(".cc-pre")].sort((a, b) => b.scrollHeight - a.scrollHeight)[0];
        if (!pre || pre.scrollHeight <= pre.clientHeight + 50) throw new Error(`no output to scroll (${pre?.scrollHeight} in ${pre?.clientHeight})`);
        pre.scrollTop = 100;
        return pre.scrollTop;
      });
      assert.ok(top > 50, "the output was scrolled");
      for (let n = 220; n <= 300; n += 40) {
        await page.evaluate((n) => CodeChat.onSteps({ steps: [{ ...live.res(n, true), seq: live.reply.seq + 1 }] }), n);
        await frames();
      }
      const r = await page.evaluate(() => {
        const row = [...[...document.querySelectorAll(".cc-work")].at(-1).querySelectorAll(".cc-step")].find((r) => r.querySelector("summary").textContent.includes("watch"));
        return { open: row.open, top: [...row.querySelectorAll(".cc-pre")].sort((a, b) => b.scrollHeight - a.scrollHeight)[0]?.scrollTop };
      });
      assert.strictEqual(r.open, true, "the row stays open");
      assert.ok(Math.abs(r.top - top) < 2, `its scroll went from ${top} to ${r.top}`);
    });

    // ---------------------------------------------------------------- a chat
    await page.goto(`${BASE}/#chat/${chat.id}`);
    await page.waitForSelector("[data-partial]", { state: "attached" });
    const last = await page.evaluate(() => S.chat.messages.filter((m) => m.role === "model").at(-1).id);
    const partial = (text, calls = []) => page.evaluate(([id, text, calls]) => onEvent({ type: "partial", id, text, calls }), [last, text, calls]);
    // A chat's answers show no images (md.js makes them links); a code block gets its frame.
    const answer = (i) => `# Answer\n\n${"First paragraph. ".repeat(40)}\n\n\`\`\`py\nprint(1)\n\`\`\`\n\n${"Next paragraph. ".repeat(20 * i)}`;
    const calls = [{ name: "lookup", args: { q: "x" }, response: { ok: true } }];
    await check("chat: reading higher up, nothing moves while the answer comes in", async () => {
      await partial(answer(1), calls);
      await frames(3);
      await page.evaluate(() => { const b = document.querySelector("#messages"); b.scrollTop = b.scrollHeight / 3; });
      await frames();
      const p = await probe("#messages");
      for (let i = 2; i < 10; i++) { await partial(answer(i), calls); await frames(); }
      const now = await where("#messages", p);
      assert.ok(now !== null && Math.abs(now - p.at) < 1, `it moved by ${now === null ? "?" : (now - p.at).toFixed(1)} px`);
    });
    await check("chat: the answer's first blocks (a paragraph, a framed code block) aren't drawn again as it grows", async () => {
      await page.evaluate((id) => { const md = document.querySelector(`[data-partial="${id}"]`); md.querySelector("p").dataset.mark = "x"; md.querySelector(".code").dataset.mark = "x"; }, last);
      for (let i = 10; i < 14; i++) { await partial(answer(i), calls); await frames(); }
      const r = await page.evaluate((id) => { const md = document.querySelector(`[data-partial="${id}"]`); return [md.querySelector("p")?.dataset.mark, md.querySelector(".code")?.dataset.mark]; }, last);
      assert.deepStrictEqual(r, ["x", "x"]);
    });
    await check("chat: a function call you opened stays open as the answer comes in", async () => {
      await page.evaluate((id) => { const d = document.querySelector(`[data-partial-calls="${id}"] details`); d.open = !d.open; window.callOpen = d.open; }, last);
      for (let i = 14; i < 17; i++) { await partial(answer(i), calls); await frames(); }
      const r = await page.evaluate((id) => document.querySelector(`[data-partial-calls="${id}"] details`).open === window.callOpen, last);
      assert.ok(r);
    });
    await check("chat: at the end, it follows the answer", async () => {
      await page.evaluate(() => { const b = document.querySelector("#messages"); b.scrollTop = b.scrollHeight; });
      await frames();
      for (let i = 17; i < 22; i++) { await partial(answer(i), calls); await frames(); }
      const gap = await page.evaluate(() => { const b = document.querySelector("#messages"); return b.scrollHeight - b.scrollTop - b.clientHeight; });
      assert.ok(gap < 2, `${gap.toFixed(0)} px from the end`);
    });
    await check("no errors on the page", async () => assert.deepStrictEqual(errors, []));
    await browser.close();
  } finally {
    server.kill();
    fs.rmSync(data, { recursive: true, force: true });
  }
  console.log(failures ? `${failures} failed` : "all passed");
  process.exit(failures ? 1 : 0);
})().catch((e) => { console.error(e); process.exit(1); });
