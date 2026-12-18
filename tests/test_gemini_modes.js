// The extension's Gemini mode picking, on a copy of the app's mode picker
// (tests/mock-gemini/modes.html): what it picks, how long it takes, and that a mode the app
// switched by itself stops the message from being sent.
//
//   node tests/test_gemini_modes.js
//
// Needs Playwright with Chromium (require("playwright")).
"use strict";
const assert = require("assert");
const fs = require("fs");
const path = require("path");
const { chromium } = require("playwright");

(async () => {
  const browser = await chromium.launch();
  const page = await browser.newPage();
  const errors = [];
  page.on("pageerror", (e) => errors.push(e.message));
  await page.goto("file://" + path.join(__dirname, "mock-gemini", "modes.html"));
  await page.evaluate(() => {
    window.browser = { runtime: { sendMessage: async () => ({}), onMessage: { addListener(fn) { window.__handle = fn; } } } };
  });
  await page.addScriptTag({ content: fs.readFileSync(path.join(__dirname, "..", "extension", "gemini.js"), "utf8") });

  const act = (action, args = {}) => page.evaluate(async ([action, args]) => {
    const t = performance.now();
    try { return { r: await window.__handle({ action, args }), done: performance.now() - t }; }
    catch (e) { return { err: e.message, done: performance.now() - t }; }
  }, [action, args]);
  const set = (cfg) => page.evaluate((cfg) => Object.assign(window.CFG, cfg), cfg);
  let failures = 0;
  const check = async (name, fn) => {
    try { await fn(); console.log(`ok   ${name}`); }
    catch (e) { failures++; console.log(`FAIL ${name}\n     ${e.message}`); }
  };

  await check("the modes, without the one the plan doesn't have", async () => {
    const x = await act("models");
    assert.deepStrictEqual(x.r, [{ id: "auto", name: "Auto" }, { id: "gemini-helium", name: "Helium (Everyday help)" },
      { id: "gemini-neon", name: "Neon (Deeper analysis)" }]);
    assert.ok(x.done < 300, `took ${x.done} ms`);
  });
  await check("a scan names the locked mode and offers no thinking level", async () => {
    const x = await act("scan");
    assert.deepStrictEqual(x.r.model, { id: "auto", name: "Auto" });
    assert.deepStrictEqual(x.r.controls, []);
    assert.deepStrictEqual(x.r.warnings, ["Not in your plan here: Carbon (Code & complex work)"]);
  });
  await check("a chat from before asks for gemini-4-neon and gets Neon, quickly", async () => {
    const x = await act("apply", { model: "gemini-4-neon", controls: {} });
    assert.deepStrictEqual(x.r, { warnings: [], changed: ["model"], model: "gemini-neon", mode: "Neon" });
    assert.ok(x.done < 400, `took ${x.done} ms`);
  });
  await check("a mode that's already on opens no menu", async () => {
    const clicks = await page.evaluate(() => window.clicks.length);
    const x = await act("apply", { model: "gemini-neon", controls: {} });
    assert.deepStrictEqual(x.r.changed, []);
    assert.ok(x.done < 50, `took ${x.done} ms`);
    assert.strictEqual(await page.evaluate(() => window.clicks.length), clicks);
  });
  await check("a thinking level the mode doesn't have is a warning", async () => {
    const x = await act("apply", { model: "gemini-neon", controls: { "select:Thinking level": "High" } });
    assert.deepStrictEqual(x.r.warnings, ["this mode has no thinking level"]);
  });
  await check("a locked mode and a mode that's gone are refused, and never clicked", async () => {
    const before = await page.evaluate(() => window.clicks.length);
    assert.match((await act("apply", { model: "gemini-carbon" })).err, /^\[config\] Carbon .* isn't included in your plan/);
    assert.match((await act("apply", { model: "gemini-4-hydrogen" })).err, /^\[config\] the Gemini app has no mode gemini-4-hydrogen/);
    assert.strictEqual(await page.evaluate(() => window.clicks.length), before);
  });
  await check("the message goes when the mode is still the one applied", async () => {
    await act("apply", { model: "gemini-helium" });
    const x = await act("startRun", { text: "hello", expect: "Helium" });
    assert.strictEqual(x.r.started, true);
    assert.strictEqual(x.r.mode, "Helium");
    assert.strictEqual(await page.evaluate(() => window.sends), 1);
  });
  await check("the app switched by itself: nothing is sent, and polls show the new mode", async () => {
    await page.evaluate(() => window.selfSwitch("Neon"));
    const x = await act("startRun", { text: "again", expect: "Helium" });
    assert.match(x.err, /^\[model_switched\] the Gemini app switched from Helium to Neon before the message was sent; nothing was sent$/);
    assert.strictEqual(await page.evaluate(() => window.sends), 1);
    assert.strictEqual((await act("poll", { before: 0 })).r.mode, "Neon");
  });
  await check("a menu that stays open after a pick is closed", async () => {
    await set({ closeOnPick: false });
    const x = await act("apply", { model: "auto" });
    assert.strictEqual(x.r.mode, "Auto");
    assert.strictEqual(await page.evaluate(() => document.querySelectorAll("gem-menu-item").length), 0);
  });
  await check("a menu Escape doesn't close is closed with its button", async () => {
    await set({ closeOnPick: false, escWorks: false });
    const x = await act("apply", { model: "gemini-helium" });
    assert.strictEqual(x.r.mode, "Helium");
    assert.strictEqual(await page.evaluate(() => document.querySelector("[data-test-id=bard-mode-menu-button]").getAttribute("aria-expanded")), "false");
    assert.ok(x.done < 1500, `took ${x.done} ms`);
  });
  await check("a pick the button never shows is an error", async () => {
    await set({ closeOnPick: true, escWorks: true, labelDelay: 4000 });
    const x = await act("apply", { model: "gemini-neon" });
    assert.match(x.err, /^\[page\] the mode didn't change to Neon \(Deeper analysis\) \(the button says Helium\)$/);
  });
  await check("no errors on the page", async () => assert.deepStrictEqual(errors, []));

  await browser.close();
  console.log(failures ? `${failures} failed` : "all passed");
  process.exit(failures ? 1 : 0);
})();
