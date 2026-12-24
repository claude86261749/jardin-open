// UX audit, measured: drives the real UI in Chromium against the real server (with a mock
// conversation from tests/mock_conversation.js) and checks what "butter smooth, no edges"
// means in numbers — layout overflow, tap-target sizes, accessible names, text contrast (light
// and dark), keyboard focus visibility, reduced motion, streaming smoothness (long tasks,
// frame gaps, layout shift), the composer, and loading/error states on a slow link.
//
//   node tests/ux_audit.js <jardin-serve> [--json <file>] [--shots <dir>]
//
// Reads like a report: every check records what it measured, so the findings in docs/UX-AUDIT.md
// can be traced to numbers. Needs Node with node:sqlite and Playwright with Chromium.
"use strict";
const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawn } = require("child_process");
const mock = require("./mock_conversation.js");

const args = process.argv.slice(2);
const BIN = args[0];
if (!BIN || BIN.startsWith("--")) { console.error("usage: node tests/ux_audit.js <jardin-serve> [--json file] [--shots dir]"); process.exit(2); }
const opt = (name, def) => { const i = args.indexOf(`--${name}`); return i >= 0 ? args[i + 1] : def; };
const JSON_OUT = opt("json", null);
const SHOTS = opt("shots", null);
const ROOT = path.join(__dirname, "..");

const PORT = 8700 + Math.floor(Math.random() * 90);
const BASE = `http://127.0.0.1:${PORT}`;
const data = fs.mkdtempSync(path.join(os.tmpdir(), "jardin-ux-"));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function api(key, method, p, body) {
  const r = await fetch(BASE + p, { method, headers: { authorization: `Bearer ${key}`, "content-type": "application/json" },
    body: body ? JSON.stringify(body) : undefined });
  const t = await r.text();
  if (!r.ok) throw new Error(`${method} ${p}: ${r.status} ${t}`);
  return t ? JSON.parse(t) : null;
}

const VIEWPORTS = [
  { name: "phone-small", width: 320, height: 568, touch: true },
  { name: "phone", width: 390, height: 844, touch: true },
  { name: "phone-large", width: 430, height: 932, touch: true },
  { name: "tablet", width: 768, height: 1024, touch: true },
  { name: "laptop", width: 1280, height: 800, touch: false },
  { name: "desktop-wide", width: 2560, height: 1440, touch: false },
];

// The in-page audit helpers, serialized into the page.
function auditFns() {
  const sel = (el) => {
    if (!el || el.nodeType !== 1) return "?";
    const id = el.id ? `#${el.id}` : "";
    const cls = (el.className && typeof el.className === "string" ? el.className.trim().split(/\s+/).slice(0, 2).join(".") : "");
    return `${el.tagName.toLowerCase()}${id}${cls ? "." + cls : ""}`;
  };
  const visible = (el) => {
    const r = el.getBoundingClientRect();
    const cs = getComputedStyle(el);
    return r.width > 0 && r.height > 0 && cs.visibility !== "hidden" && cs.display !== "none" && +cs.opacity > 0.05;
  };
  const interactive = (el) => el.matches('button, a[href], input, select, textarea, summary, [role="button"], [role="radio"], [role="tab"], [role="menuitem"], [tabindex]:not([tabindex="-1"])');
  const name = (el) => (el.getAttribute("aria-label") || el.getAttribute("title") || el.textContent || "").trim().replace(/\s+/g, " ").slice(0, 60)
    || (el.tagName === "IMG" ? el.getAttribute("alt") || "" : "") || (el.labels?.length ? "label" : "");
  const bgOf = (el) => {
    let n = el;
    while (n && n.nodeType === 1) {
      const c = getComputedStyle(n).backgroundColor;
      const m = c.match(/rgba?\(([^)]+)\)/);
      if (m) {
        const p = m[1].split(",").map((x) => parseFloat(x));
        if (p.length < 4 || p[3] > 0.5) return p.slice(0, 3);
      }
      n = n.parentElement;
    }
    return [255, 255, 255];
  };
  const lum = (rgb) => {
    const f = (v) => { v /= 255; return v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4); };
    return 0.2126 * f(rgb[0]) + 0.7152 * f(rgb[1]) + 0.0722 * f(rgb[2]);
  };
  const ratio = (a, b) => { const l1 = lum(a), l2 = lum(b); return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05); };
  const fgOf = (el) => {
    const m = getComputedStyle(el).color.match(/rgba?\(([^)]+)\)/);
    return m ? m[1].split(",").map((x) => parseFloat(x)).slice(0, 3) : [0, 0, 0];
  };

  window.__audit = {
    sel, visible, interactive, name,
    overflow() {
      const vw = window.innerWidth;
      const doc = document.documentElement;
      const offenders = [];
      for (const el of document.querySelectorAll("body *")) {
        if (!visible(el)) continue;
        const r = el.getBoundingClientRect();
        if (r.right > vw + 1 || r.left < -1) {
          // Inside a horizontal scroll container of its own is fine; sticking out of the page is not.
          let p = el.parentElement, scrollable = false;
          while (p && p !== document.body) {
            const cs = getComputedStyle(p);
            if (/(auto|scroll)/.test(cs.overflowX) && p.scrollWidth > p.clientWidth) { scrollable = true; break; }
            p = p.parentElement;
          }
          if (!scrollable) offenders.push({ el: sel(el), left: Math.round(r.left), right: Math.round(r.right), w: Math.round(r.width) });
        }
      }
      return { vw, docScrollWidth: doc.scrollWidth, bodyScrollWidth: document.body.scrollWidth,
        overflowPx: Math.max(0, doc.scrollWidth - vw), offenders: offenders.slice(0, 12), offenderCount: offenders.length };
    },
    tapTargets() {
      const small = [], tiny = [];
      for (const el of document.querySelectorAll("button, a[href], input, select, textarea, summary, [role=button], [role=radio], [role=tab]")) {
        if (!visible(el)) continue;
        const r = el.getBoundingClientRect();
        const w = Math.round(r.width), h = Math.round(r.height);
        if (w === 0 || h === 0) continue;
        const rec = { el: sel(el), w, h, name: name(el) };
        if (w < 24 || h < 24) tiny.push(rec);
        else if (w < 44 || h < 44) small.push(rec);
      }
      return { under24: tiny.length, under44: small.length, tiny: tiny.slice(0, 10), small: small.slice(0, 10) };
    },
    names() {
      const unnamed = [], noAlt = [], unlabelled = [];
      for (const el of document.querySelectorAll("button, a[href], [role=button], [role=radio], [role=tab]")) {
        if (visible(el) && !name(el)) unnamed.push(sel(el) + " " + (el.className || "").toString().slice(0, 40));
      }
      for (const el of document.querySelectorAll("img")) {
        if (visible(el) && !el.hasAttribute("alt")) noAlt.push(sel(el) + " src=" + (el.getAttribute("src") || "").slice(0, 40));
      }
      for (const el of document.querySelectorAll("input, textarea, select")) {
        if (!visible(el)) continue;
        const labelled = el.getAttribute("aria-label") || el.labels?.length || el.closest("label");
        if (!labelled) unlabelled.push(sel(el));
      }
      return { unnamed, noAlt, unlabelled };
    },
    contrast() {
      const bad = [];
      const seen = new Set();
      for (const el of document.querySelectorAll("p, span, button, a, li, td, th, summary, label, h1, h2, h3, h4, div")) {
        if (!visible(el)) continue;
        const own = [...el.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim().length > 1);
        if (!own) continue;
        const cs = getComputedStyle(el);
        const size = parseFloat(cs.fontSize);
        const bold = +cs.fontWeight >= 700;
        const large = size >= 24 || (bold && size >= 18.66);
        const r = ratio(fgOf(el), bgOf(el));
        const need = large ? 3 : 4.5;
        if (r < need) {
          const key = sel(el) + "|" + cs.color + "|" + Math.round(size);
          if (seen.has(key)) continue;
          seen.add(key);
          bad.push({ el: sel(el), ratio: +r.toFixed(2), need, size: Math.round(size * 10) / 10,
            color: cs.color, text: el.textContent.trim().slice(0, 40) });
        }
      }
      bad.sort((a, b) => a.ratio - b.ratio);
      return { failing: bad.length, worst: bad.slice(0, 12) };
    },
    aria() {
      const out = {};
      out.modeSeg = [...document.querySelectorAll("#mode-seg [role=radio]")].map((b) => ({ mode: b.dataset.mode, checked: b.getAttribute("aria-checked") }));
      out.settingsRole = document.querySelector("#settings")?.getAttribute("role") || null;
      out.settingsHidden = document.querySelector("#settings")?.getAttribute("aria-hidden") || null;
      out.liveRegions = [...document.querySelectorAll("[aria-live]")].map((e) => sel(e) + ":" + e.getAttribute("aria-live"));
      out.ccEmpty = (() => { const e = document.querySelector(".cc-empty"); return e ? { role: e.getAttribute("role"), text: e.textContent.slice(0, 60) } : null; })();
      out.buttonsExpanded = [...document.querySelectorAll("button[aria-expanded]")].length;
      out.imgCount = document.querySelectorAll("img").length;
      return out;
    },
  };
}

(async () => {
  const { chromium } = require("playwright");
  const server = spawn(BIN, [], { env: { ...process.env, JARDIN_DATA: data, PORT: String(PORT), JARDIN_UI: path.join(ROOT, "ui") },
    stdio: ["ignore", "ignore", "pipe"] });
  server.stderr.on("data", (d) => process.stderr.write("[server] " + d));
  const report = { when: new Date().toISOString(), viewports: {}, smoothness: {}, states: {} };
  try {
    let key = null;
    for (let i = 0; i < 120 && !key; i++) {
      try { key = fs.readFileSync(path.join(data, "signin-url"), "utf8").trim().split("key=")[1]; } catch { await sleep(250); }
    }
    for (let i = 0; i < 60; i++) { try { await api(key, "GET", "/api/bootstrap"); break; } catch { await sleep(250); } }
    const sess = await mock.session(api, key, data, { label: "ux", project: "ux-project" });
    mock.install(data, sess.id, mock.linear({ turns: 40, images: true, imageEvery: 3, seed: 5, words: 60 }));
    const chat = await api(key, "POST", "/api/chats", { title: "UX chat", settings: { provider: "aistudio" } });
    await api(key, "POST", `/api/chats/${chat.id}/messages`, { text: "hello" });

    const browser = await chromium.launch({ executablePath: process.env.JARDIN_CHROMIUM || undefined });

    // ---------------------------------------------------------- per viewport, per theme
    for (const vp of VIEWPORTS) {
      for (const theme of ["light", "dark"]) {
        const ctx = await browser.newContext({ viewport: { width: vp.width, height: vp.height },
          hasTouch: vp.touch, isMobile: vp.touch, colorScheme: theme, reducedMotion: "no-preference" });
        const page = await ctx.newPage();
        page.setDefaultTimeout(180_000);
        const errors = [];
        page.on("pageerror", (e) => errors.push(e.message));
        await page.addInitScript(auditFns);
        await page.addInitScript((t) => { try { localStorage.setItem("theme", JSON.stringify(t)); } catch (e) {} }, theme);
        const rec = { errors };
        const run = async (label, hash, waitSel) => {
          await page.goto(`${BASE}/?key=${key}${hash}`);
          if (waitSel) await page.waitForSelector(waitSel, { timeout: 30000 }).catch(() => {});
          await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
          const r = await page.evaluate(() => ({
            overflow: window.__audit.overflow(), taps: window.__audit.tapTargets(),
            names: window.__audit.names(), contrast: window.__audit.contrast(), aria: window.__audit.aria(),
          }));
          rec[label] = r;
          if (SHOTS) await page.screenshot({ path: path.join(SHOTS, `${vp.name}-${theme}-${label}.png`) }).catch(() => {});
        };
        await run("codeList", "#code", "#chat-list, .list, table");
        await run("project", "#project/ux-project", "table.list");
        await run("codeChat", `#code/${sess.id}`, ".cc-steps .turn");
        await run("newChat", "#new", "#view");
        // Settings panel open (run settings / preferences).
        await page.goto(`${BASE}/?key=${key}#code/${sess.id}`);
        await page.waitForSelector(".cc-steps .turn", { timeout: 30000 }).catch(() => {});
        await page.evaluate(() => { const b = document.querySelector("#open-prefs, [data-open-prefs], .tune"); b?.click(); });
        await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
        rec.settingsOpen = await page.evaluate(() => ({ overflow: window.__audit.overflow(), taps: window.__audit.tapTargets(),
          names: window.__audit.names(), contrast: window.__audit.contrast() }));
        if (SHOTS) await page.screenshot({ path: path.join(SHOTS, `${vp.name}-${theme}-settings.png`) }).catch(() => {});
        // Keyboard focus visibility: real Tab presses, and whether the focused control shows a ring.
        await page.goto(`${BASE}/?key=${key}#code/${sess.id}`);
        await page.waitForSelector(".cc-steps .turn", { timeout: 30000 }).catch(() => {});
        await page.evaluate(() => document.body.focus());
        rec.focus = [];
        for (let i = 0; i < 14; i++) {
          await page.keyboard.press("Tab");
          const f = await page.evaluate(() => {
            const el = document.activeElement;
            if (!el || el === document.body) return null;
            const cs = getComputedStyle(el);
            const ring = cs.outlineStyle !== "none" && parseFloat(cs.outlineWidth) > 0
              || (cs.boxShadow && cs.boxShadow !== "none");
            const wrap = el.closest("label.search, .composer-card, label.toggle");
            const wcs = wrap ? getComputedStyle(wrap) : null;
            const wrapRing = wcs ? (wcs.boxShadow && wcs.boxShadow !== "none") || wcs.borderColor !== "" : false;
            return { el: window.__audit.sel(el), name: window.__audit.name(el),
              ring: !!(ring || wrapRing), focusVisible: el.matches(":focus-visible"),
              outline: `${cs.outlineStyle} ${cs.outlineWidth}` };
          });
          if (f) rec.focus.push(f);
        }
        rec.pageErrors = errors;
        report.viewports[`${vp.name}-${theme}`] = rec;
        await ctx.close();
        console.log(`audited ${vp.name} ${theme}`);
      }
    }

    // ---------------------------------------------------------- reduced motion
    {
      const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 }, reducedMotion: "reduce" });
      const page = await ctx.newPage();
      page.setDefaultTimeout(180_000);
      await page.goto(`${BASE}/?key=${key}#code/${sess.id}`);
      await page.waitForSelector(".cc-steps .turn", { timeout: 30000 }).catch(() => {});
      report.reducedMotion = await page.evaluate(() => {
        const probe = (s) => { const el = document.querySelector(s); if (!el) return null;
          const cs = getComputedStyle(el); return { animation: cs.animationName, duration: cs.animationDuration, transition: cs.transitionDuration }; };
        return { lamp: probe(".lamp"), spinner: probe(".spinner"), skeleton: probe(".skeleton"), anyAnimated:
          [...document.querySelectorAll("*")].filter((e) => { const cs = getComputedStyle(e); return cs.animationName !== "none" && cs.animationDuration !== "0s"; }).length };
      });
      await ctx.close();
    }

    // ---------------------------------------------------------- smoothness at 1280x800
    {
      const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 } });
      const page = await ctx.newPage();
      page.setDefaultTimeout(180_000);
      const errors = [];
      page.on("pageerror", (e) => errors.push(e.message));
      await page.goto(`${BASE}/?key=${key}#code/${sess.id}`);
      await page.waitForSelector(".cc-steps .turn", { timeout: 30000 });
      await page.evaluate(() => {
        window.__lt = []; window.__ls = []; window.__frames = [];
        new PerformanceObserver((l) => { for (const e of l.getEntries()) window.__lt.push(Math.round(e.duration)); }).observe({ entryTypes: ["longtask"] });
        new PerformanceObserver((l) => { for (const e of l.getEntries()) if (!e.hadRecentInput) window.__ls.push(+e.value.toFixed(4)); }).observe({ entryTypes: ["layout-shift"] });
        let last = performance.now();
        const tick = (t) => { window.__frames.push(+(t - last).toFixed(1)); last = t; if (window.__frames.length < 100000) requestAnimationFrame(tick); };
        requestAnimationFrame(tick);
      });
      // Stream a growing answer, as the agent writing would arrive.
      const stream = await page.evaluate(async () => {
        const T = { seq: 100000 };
        const step = (role, content, extra = {}) => ({ id: `ux${++T.seq}`, seq: T.seq, role, at: Date.now() / 1000, content, ...extra });
        const reply = step("assistant", [{ type: "text", text: "" }], { busy: true });
        const t0 = performance.now();
        for (let i = 0; i < 40; i++) {
          reply.content = [{ type: "text", text: `Streaming paragraph ${i}. ${"Words and more words. ".repeat(8 * (i + 1))}\n\n${i % 5 === 4 ? "```js\nconst x = 1;\n```\n\n" : ""}` }];
          CodeChat.onSteps({ steps: [{ ...reply, content: reply.content.map((b) => ({ ...b })) }] });
          await new Promise((r) => requestAnimationFrame(r));
        }
        CodeChat.onSteps({ steps: [{ ...reply, busy: false }] });
        return performance.now() - t0;
      });
      await page.evaluate(() => new Promise((r) => setTimeout(r, 300)));
      report.smoothness.streaming = await page.evaluate((streamMs) => ({
        streamMs: Math.round(streamMs),
        longTasks: window.__lt.splice(0),
        layoutShifts: window.__ls.splice(0),
        frameGaps: (() => { const f = window.__frames.splice(0).sort((a, b) => b - a); return { worst: f.slice(0, 5), over50ms: f.filter((x) => x > 50).length, frames: f.length }; })(),
      }), stream);
      // Opening an image: layout shift while it decodes in. Work rows build lazily, so open them.
      await page.evaluate(() => {
        for (const d of document.querySelectorAll(".cc-steps details")) {
          if (!d.open) d.querySelector(":scope > summary")?.click();
        }
      });
      await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
      const imgBtn = page.locator("button.cc-more", { hasText: "Show the image" }).first();
      if (await imgBtn.count()) {
        await page.evaluate(() => { window.__ls = []; window.__lt = []; });
        const t0 = Date.now();
        await page.evaluate(() => [...document.querySelectorAll("button.cc-more")].find((b) => b.textContent.includes("Show the image"))?.click());
        await page.waitForSelector("img.md-img", { timeout: 30000 }).catch(() => {});
        await page.waitForFunction(() => { const i = document.querySelector("img.md-img"); return i && i.complete && i.naturalWidth > 0; }, null, { timeout: 30000 }).catch(() => {});
        report.smoothness.imageOpen = { ms: Date.now() - t0,
          layoutShifts: await page.evaluate(() => window.__ls.splice(0)), longTasks: await page.evaluate(() => window.__lt.splice(0)) };
      }
      // The composer: draft kept across switches, send disabled when empty, autogrow.
      report.smoothness.composer = await page.evaluate(async () => {
        const ta = document.querySelector(".cc-composer textarea");
        if (!ta) return { found: false };
        const send = document.querySelector(".cc-composer .send-btn");
        const emptyDisabled = send ? send.disabled : null;
        ta.value = "draft text " + "x".repeat(200);
        ta.dispatchEvent(new Event("input", { bubbles: true }));
        await new Promise((r) => requestAnimationFrame(r));
        const grown = ta.getBoundingClientRect().height;
        location.hash = "#code";
        await new Promise((r) => setTimeout(r, 400));
        location.hash = location.hash; // back below
        return { found: true, emptyDisabled, grownHeight: Math.round(grown) };
      });
      await page.goto(`${BASE}/?key=${key}#code`);
      await page.evaluate(() => new Promise((r) => setTimeout(r, 300)));
      await page.goto(`${BASE}/?key=${key}#code/${sess.id}`);
      await page.waitForSelector(".cc-steps .turn", { timeout: 30000 }).catch(() => {});
      report.smoothness.composer.draftAfterSwitch = await page.evaluate(() => document.querySelector(".cc-composer textarea")?.value.slice(0, 30) || null);
      report.smoothness.errors = errors;
      await ctx.close();
    }

    // ---------------------------------------------------------- loading and error states on a slow link
    {
      const ctx = await browser.newContext({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });
      const page = await ctx.newPage();
      page.setDefaultTimeout(180_000);
      const cdp = await ctx.newCDPSession(page);
      await cdp.send("Network.enable");
      await cdp.send("Network.emulateNetworkConditions", { offline: false, latency: 400, downloadThroughput: 400e3 / 8, uploadThroughput: 400e3 / 8 });
      const t0 = Date.now();
      await page.goto(`${BASE}/?key=${key}#code/${sess.id}`);
      const sawLoading = await page.waitForSelector(".cc-empty", { timeout: 60000 }).then(() => page.evaluate(() => {
        const e = document.querySelector(".cc-empty");
        return { text: e.textContent.slice(0, 60), role: e.getAttribute("role") };
      })).catch(() => null);
      await page.waitForSelector(".cc-steps .turn", { timeout: 120000 });
      report.states.slowLoad = { loadingShown: sawLoading, msToFirstTurn: Date.now() - t0 };
      // A session that does not exist: the error and its retry.
      await page.goto(`${BASE}/?key=${key}#code/does-not-exist`);
      await page.evaluate(() => new Promise((r) => setTimeout(r, 2500)));
      report.states.badSession = await page.evaluate(() => ({
        text: (document.querySelector("#view")?.textContent || "").replace(/\s+/g, " ").slice(0, 160),
        retry: !!([...document.querySelectorAll("button")].find((b) => /retry/i.test(b.textContent))),
      }));
      await ctx.close();
    }

    await browser.close();
    if (JSON_OUT) fs.writeFileSync(JSON_OUT, JSON.stringify(report, null, 2));
    console.log(`\nreport${JSON_OUT ? ` written to ${JSON_OUT}` : ""}`);
    // Console summary of the headline numbers.
    for (const [k, r] of Object.entries(report.viewports)) {
      const c = r.codeChat || {};
      console.log(`${k}: overflowPx=${c.overflow?.overflowPx} offenders=${c.overflow?.offenderCount} ` +
        `taps<24=${c.taps?.under24} <44=${c.taps?.under44} unnamed=${c.names?.unnamed?.length} noAlt=${c.names?.noAlt?.length} ` +
        `contrastFail=${c.contrast?.failing} focusNoRing=${r.focus?.filter((f) => !f.ring).length}/${r.focus?.length} errors=${r.pageErrors?.length}`);
    }
    console.log("reducedMotion:", JSON.stringify(report.reducedMotion));
    console.log("streaming:", JSON.stringify(report.smoothness.streaming));
    console.log("imageOpen:", JSON.stringify(report.smoothness.imageOpen));
    console.log("composer:", JSON.stringify(report.smoothness.composer));
    console.log("states:", JSON.stringify(report.states));
  } finally {
    server.kill();
    fs.rmSync(data, { recursive: true, force: true });
  }
})().catch((e) => { console.error(e); process.exit(1); });
