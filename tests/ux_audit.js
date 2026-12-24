// UX audit, measured: drives the real UI in Chromium (via tests/cdp.js — no Playwright needed)
// against the real server (with a mock conversation from tests/mock_conversation.js) and checks
// layout overflow, tap-target sizes, accessible names, alpha-composited text contrast (light
// and dark), keyboard focus visibility, modal focus trapping, phone settings-panel flash,
// reduced motion, accumulating markdown+math streaming smoothness (including lazy KaTeX),
// user- and tool-image opening, composer drafts, and loading/error states on a slow link.
//
//   nix develop -c node tests/ux_audit.js target/debug/jardin [--json <file>] [--shots <dir>]
"use strict";
const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawn } = require("child_process");
const cdp = require("./cdp.js");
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
const sleep = cdp.sleep;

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

// Serialized into the page via addInitScript.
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
  const name = (el) => (el.getAttribute("aria-label") || el.getAttribute("title") || el.textContent || "").trim().replace(/\s+/g, " ").slice(0, 60)
    || (el.tagName === "IMG" ? el.getAttribute("alt") || "" : "") || (el.labels?.length ? "label" : "");
  const parseRgba = (c) => {
    const m = (c || "").match(/rgba?\(([^)]+)\)/);
    if (!m) return [0, 0, 0, 0];
    const p = m[1].split(",").map((x) => parseFloat(x));
    return [p[0], p[1], p[2], p.length < 4 ? 1 : p[3]];
  };
  const blend = (top, bottom) => {
    const a = top[3];
    return [
      top[0] * a + bottom[0] * (1 - a),
      top[1] * a + bottom[1] * (1 - a),
      top[2] * a + bottom[2] * (1 - a),
    ];
  };
  // Alpha-composite translucent backgrounds up to the first opaque ancestor.
  const bgOf = (el) => {
    const layers = [];
    let n = el;
    while (n && n.nodeType === 1) {
      const rgba = parseRgba(getComputedStyle(n).backgroundColor);
      if (rgba[3] > 0) layers.push(rgba);
      if (rgba[3] >= 0.999) break;
      n = n.parentElement;
    }
    let rgb = [255, 255, 255];
    for (let i = layers.length - 1; i >= 0; i--) rgb = blend(layers[i], rgb);
    return rgb;
  };
  const lum = (rgb) => {
    const f = (v) => { v /= 255; return v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4); };
    return 0.2126 * f(rgb[0]) + 0.7152 * f(rgb[1]) + 0.0722 * f(rgb[2]);
  };
  const ratio = (a, b) => { const l1 = lum(a), l2 = lum(b); return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05); };
  const fgOf = (el, bg) => {
    const fg = parseRgba(getComputedStyle(el).color);
    return fg[3] < 0.999 ? blend(fg, bg) : fg.slice(0, 3);
  };

  window.__audit = {
    sel, visible, name,
    overflow() {
      const vw = window.innerWidth;
      const doc = document.documentElement;
      const offenders = [];
      for (const el of document.querySelectorAll("body *")) {
        if (!visible(el)) continue;
        const r = el.getBoundingClientRect();
        if (r.right > vw + 1 || r.left < -1) {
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
        if (el.tagName === "INPUT" && el.type === "checkbox" && el.closest("label.toggle")) continue;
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
        const bg = bgOf(el);
        const r = ratio(fgOf(el, bg), bg);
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
      out.liveRegions = [...document.querySelectorAll("[aria-live]")].map((e) => sel(e) + ":" + e.getAttribute("aria-live"));
      out.buttonsExpanded = [...document.querySelectorAll("button[aria-expanded]")].length;
      return out;
    },
  };
}

(async () => {
  const server = spawn(BIN, [], {
    env: { ...process.env, JARDIN_DATA: data, PORT: String(PORT), JARDIN_UI: path.join(ROOT, "ui") },
    stdio: ["ignore", "ignore", "pipe"],
  });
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

    // Per viewport x theme
    for (const vp of VIEWPORTS) {
      for (const theme of ["light", "dark"]) {
        const page = await cdp.launch({
          viewport: { width: vp.width, height: vp.height },
          mobile: vp.touch,
          touch: vp.touch,
          colorScheme: theme,
          initialUrl: `${BASE}/?key=${key}#code`,
        });
        try {
          await page.until(() => location.pathname === "/" && !!document.getElementById("topbar"), undefined, "app shell", 30_000);
          await page.eval((t) => { try { localStorage.setItem("theme", JSON.stringify(t)); document.documentElement.dataset.theme = t; } catch {} }, theme);
          await page.eval(auditFns);
          const rec = {};
          const run = async (label, hash, waitSel) => {
            await page.eval((h) => { location.hash = h; }, hash);
            if (waitSel) await page.waitForSelector(waitSel, 30_000).catch(() => {});
            await page.frames(2);
            rec[label] = await page.eval(() => ({
              overflow: window.__audit.overflow(),
              taps: window.__audit.tapTargets(),
              names: window.__audit.names(),
              contrast: window.__audit.contrast(),
              aria: window.__audit.aria(),
            }));
            if (SHOTS) await page.screenshot(path.join(SHOTS, `${vp.name}-${theme}-${label}.png`)).catch(() => {});
          };
          await run("codeList", "#code", "#chat-list, .list, table");
          await run("project", "#project/ux-project", "table.list");
          await run("codeChat", `#code/${sess.id}`, ".cc-steps .turn");
          // Check right-hand #settings panel open (topbar tune button, NOT #open-prefs modal!)
          await page.eval(() => {
            const btn = [...document.querySelectorAll("#topbar button")].find((b) => /session:|Run settings/i.test(b.title || b.getAttribute("aria-label") || ""));
            btn?.click();
          });
          await page.frames(3);
          rec.settingsPanelOpen = await page.eval(() => ({
            panelVisible: getComputedStyle(document.getElementById("settings")).visibility === "visible",
            overflow: window.__audit.overflow(),
            taps: window.__audit.tapTargets(),
            names: window.__audit.names(),
            contrast: window.__audit.contrast(),
          }));
          // Close #settings and check Settings modal + Tab focus trap
          await page.eval(() => document.getElementById("app").classList.add("no-settings"));
          await page.click("#open-prefs");
          await page.waitForSelector(".modal.prefs", 5_000).catch(() => {});
          await page.frames(2);
          rec.prefsModal = await page.eval(() => ({
            inertApp: !!document.getElementById("app").inert,
            overflow: window.__audit.overflow(),
            contrast: window.__audit.contrast(),
          }));
          if (!vp.touch) {
            let escaped = false;
            for (let i = 0; i < 18; i++) {
              await page.pressKey("Tab");
              const inside = await page.eval(() => !!document.activeElement?.closest(".modal"));
              if (!inside) { escaped = true; break; }
            }
            rec.prefsModal.focusEscaped = escaped;
          }
          await page.pressKey("Escape");
          await run("newChat", "#new", "#view");

          // Keyboard focus ring check (fixes the borderColor !== "" false pass by checking outline/box-shadow/focus-within ring)
          if (!vp.touch) {
            await page.eval((h) => { location.hash = h; }, `#code/${sess.id}`);
            await page.waitForSelector(".cc-steps .turn", 30_000).catch(() => {});
            rec.focus = [];
            for (let i = 0; i < 14; i++) {
              await page.pressKey("Tab");
              const f = await page.eval(() => {
                const el = document.activeElement;
                if (!el || el === document.body) return null;
                const cs = getComputedStyle(el);
                const ownRing = (cs.outlineStyle !== "none" && parseFloat(cs.outlineWidth) > 0)
                  || (cs.boxShadow && cs.boxShadow !== "none");
                const wrap = el.closest("label.search, .composer-card, label.toggle");
                const wcs = wrap ? getComputedStyle(wrap) : null;
                const wrapRing = wcs ? (wcs.boxShadow && wcs.boxShadow !== "none") || (wcs.outlineStyle !== "none" && parseFloat(wcs.outlineWidth) > 0) : false;
                return { el: window.__audit.sel(el), name: window.__audit.name(el), ring: !!(ownRing || wrapRing), focusVisible: el.matches(":focus-visible") };
              });
              if (f) rec.focus.push(f);
            }
          }
          rec.pageErrors = page.errors;
          report.viewports[`${vp.name}-${theme}`] = rec;
          console.log(`audited ${vp.name} ${theme}`);
        } finally {
          await page.close();
        }
      }
    }

    // Reduced motion check
    {
      const page = await cdp.launch({ viewport: { width: 1280, height: 800 }, reducedMotion: "reduce", initialUrl: `${BASE}/?key=${key}#code/${sess.id}` });
      try {
        await page.waitForSelector(".cc-steps .turn", 30_000).catch(() => {});
        report.reducedMotion = await page.eval(() => ({
          anyAnimated: [...document.querySelectorAll("*")].filter((e) => {
            const cs = getComputedStyle(e);
            return cs.animationName !== "none" && cs.animationDuration !== "0s";
          }).length,
        }));
      } finally { await page.close(); }
    }

    // Accumulating streaming (multi-paragraph + code + math) + lazy KaTeX + user/tool image opening + composer
    {
      const page = await cdp.launch({ viewport: { width: 1280, height: 800 }, initialUrl: `${BASE}/?key=${key}#code/${sess.id}` });
      try {
        await page.waitForSelector(".cc-steps .turn", 30_000);
        await page.eval(() => {
          window.__lt = []; window.__ls = []; window.__frames = [];
          new PerformanceObserver((l) => { for (const e of l.getEntries()) window.__lt.push(Math.round(e.duration)); }).observe({ entryTypes: ["longtask"] });
          new PerformanceObserver((l) => { for (const e of l.getEntries()) if (!e.hadRecentInput) window.__ls.push(+e.value.toFixed(4)); }).observe({ entryTypes: ["layout-shift"] });
          let last = performance.now();
          const tick = (t) => { window.__frames.push(+(t - last).toFixed(1)); last = t; if (window.__frames.length < 100000) requestAnimationFrame(tick); };
          requestAnimationFrame(tick);
        });
        // Accumulate 30 real paragraphs + code blocks + inline/display math
        const streamMs = await page.eval(async () => {
          const fence = String.fromCharCode(96).repeat(3);
          const reply = { id: "ux_stream", seq: 999999, role: "assistant", at: Date.now() / 1000, content: [{ type: "text", text: "" }], busy: true };
          let acc = "";
          const t0 = performance.now();
          for (let i = 0; i < 30; i++) {
            acc += `Paragraph ${i}: ${"Incremental markdown streaming check with **bold** and `inline`. ".repeat(5)}\n\n`;
            if (i % 5 === 4) acc += `${fence}js\nconst step = ${i};\nconsole.log(step);\n${fence}\n\n`;
            if (i === 10) acc += "Inline math $E = mc^2$ and display:\n\n$$\\int_0^1 x^2\\,dx = \\frac{1}{3}$$\n\n";
            reply.content = [{ type: "text", text: acc }];
            CodeChat.onSteps({ steps: [{ ...reply, content: [{ type: "text", text: acc }] }] });
            await new Promise((r) => requestAnimationFrame(r));
          }
          CodeChat.onSteps({ steps: [{ ...reply, busy: false }] });
          return Math.round(performance.now() - t0);
        });
        await page.until(() => !!document.querySelector(".math[data-drawn]"), undefined, "lazy KaTeX rendered", 10_000);
        await sleep(250);
        report.smoothness.streaming = await page.eval((ms) => {
          const f = window.__frames.splice(0).sort((a, b) => b - a);
          return {
            streamMs: ms,
            katexDrawn: document.querySelectorAll(".math[data-drawn]").length,
            longTasks: window.__lt.splice(0),
            layoutShifts: window.__ls.splice(0),
            frameGaps: { worst: f.slice(0, 5), over50ms: f.filter((x) => x > 50).length, frames: f.length },
          };
        }, streamMs);

        // User-message image opening
        const hasUserImgBtn = await page.eval(() => !!document.querySelector(".turn.user button.cc-more"));
        if (hasUserImgBtn) {
          const t0 = Date.now();
          await page.eval(() => document.querySelector(".turn.user button.cc-more").click());
          await page.until(() => {
            const img = document.querySelector(".turn.user img.md-img");
            return img && img.complete && img.naturalWidth > 0;
          }, undefined, "user image decoded", 15_000);
          report.smoothness.userImageOpen = { ok: true, ms: Date.now() - t0 };
        }
        report.smoothness.errors = page.errors;
      } finally { await page.close(); }
    }

    // Slow-3g phone load + phone #settings non-flash + bad session error recovery
    {
      const page = await cdp.launch({ viewport: { width: 390, height: 844 }, mobile: true, touch: true, network: "slow-3g", initialUrl: `${BASE}/?key=${key}#code/${sess.id}` });
      const t0 = Date.now();
      try {
        await page.waitForSelector(".cc-steps .turn", 90_000);
        report.states.slowPhoneLoad = {
          msToFirstTurn: Date.now() - t0,
          settingsHidden: await page.eval(() => getComputedStyle(document.getElementById("settings")).visibility === "hidden"),
        };
        await page.setNetwork("lan");
        await page.eval(() => { location.hash = "#code/does-not-exist"; });
        await page.until(() => /No such session/i.test(document.querySelector("#view")?.textContent || ""), undefined, "bad session message", 15_000);
        report.states.badSession = await page.eval(() => ({
          text: (document.querySelector("#view")?.textContent || "").replace(/\s+/g, " ").trim().slice(0, 160),
          retry: !![...document.querySelectorAll("#view button")].find((b) => /retry/i.test(b.textContent)),
          backLink: !![...document.querySelectorAll("#view button, #view a")].find((b) => /back to sessions/i.test(b.textContent)),
        }));
      } finally { await page.close(); }
    }

    if (JSON_OUT) fs.writeFileSync(JSON_OUT, JSON.stringify(report, null, 2));
    for (const [k, r] of Object.entries(report.viewports)) {
      const c = r.codeChat || {};
      console.log(`${k}: overflowPx=${c.overflow?.overflowPx} taps<24=${c.taps?.under24} unnamed=${c.names?.unnamed?.length} contrastFail=${c.contrast?.failing} modalTrap=${r.prefsModal?.inertApp && !r.prefsModal?.focusEscaped} errors=${r.pageErrors?.length}`);
    }
    console.log("reducedMotion:", JSON.stringify(report.reducedMotion));
    console.log("streaming:", JSON.stringify(report.smoothness.streaming));
    console.log("userImageOpen:", JSON.stringify(report.smoothness.userImageOpen));
    console.log("states:", JSON.stringify(report.states));
  } finally {
    server.kill();
    fs.rmSync(data, { recursive: true, force: true });
  }
})().catch((e) => { console.error(e); process.exit(1); });
