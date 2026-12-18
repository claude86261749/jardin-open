// Gemini app mode probe: maps the mode (model) picker, so Jardin's extension can pick a mode
// quickly and notice when the app switches it on its own.
//
// Use it on a gemini.google.com chat tab, ideally a Temporary chat:
//   1. Open the browser console (Firefox: Ctrl+Shift+K; it may ask you to type "allow pasting").
//   2. Paste this whole file and press Enter. It opens the mode picker and any submenu, writes
//      down what it finds and how long each step takes, closes the picker again, and saves
//      gemini-mode-probe.json as a download. It changes nothing.
//   3. Optional, each adds to the same report and saves it again:
//        await geminiProbe.switchTest()  picks another mode and thinking level, then puts back
//                                        the ones you had. Nothing is sent.
//        await geminiProbe.watch(180)    for 180 seconds, records every change to the mode
//                                        button and every notice the app shows. Start it, then
//                                        send a message yourself; it never clicks anything.
//                                        Best with a message that makes Gemini switch modes.
//
// The probe never clicks Send, feedback, or anything in an answer's action bar. It leaves out
// your messages, the answers' text and any e-mail address on the page.
(() => {
"use strict";

const OLD = {
  modeButton: "[data-test-id=bard-mode-menu-button]",
  menuItem: "[role=menuitem], [role=menuitemradio], [role=menuitemcheckbox]",
  editor: "rich-textarea .ql-editor[contenteditable=true], rich-textarea [contenteditable=true]",
  send: 'button[aria-label="Send message"], button.send-button',
  stop: 'button[aria-label="Stop response"]',
  userTurn: "user-query",
  modelTurn: "model-response",
  markdown: "message-content .markdown, .markdown.markdown-main-panel",
  tempButton: "temp-chat-button button",
  backdrop: ".cdk-overlay-backdrop",
  overlay: ".cdk-overlay-container",
  errors: "mat-snack-bar-container, .mat-mdc-snack-bar-container, simple-snack-bar, [role=alert], [role=status], [aria-live]",
};
// What a menu entry can look like, whatever the app calls it this month.
const ITEM = "[role=menuitem], [role=menuitemradio], [role=menuitemcheckbox], [role=option], [role=radio], " +
  "[role=switch], [role=tab], mat-option, gem-menu-item, [mat-menu-item], mat-list-option";
const WORDS = /\b(mode|model|picker|gemini|flash|pro|ultra|thinking|think|auto|fast|deep|reasoning|level|neon|carbon|hydrogen)\b/i;
// Never hover, click or press anything that matches these.
const NEVER = /send|submit|feedback|thumb|good response|bad response|report|share|delete|remove|sign out|upgrade|subscribe|buy|try (?:pro|ultra)|get (?:pro|ultra)/i;

const T0 = performance.now();
const ms = () => Math.round(performance.now() - T0);
const sleep = (n) => new Promise((r) => setTimeout(r, n));
const norm = (s) => (s || "").replace(/\s+/g, " ").trim();
const visible = (el) => !!el && el.getClientRects().length > 0;
const redact = (s) => String(s ?? "")
  .replace(/[\w.+-]+@[\w-]+(\.[\w-]+)+/g, "<email>")
  .replace(/\/app\/[0-9a-f]{8,}/gi, "/app/<chat>");
const trim = (s, n = 160) => { s = redact(norm(s)); return s.length > n ? `${s.slice(0, n)}…` : s; };

// Every element, open shadow roots included.
function all(sel, root = document) {
  const out = [...root.querySelectorAll(sel)];
  for (const host of root.querySelectorAll("*")) if (host.shadowRoot) out.push(...all(sel, host.shadowRoot));
  return out;
}
const first = (sel) => all(sel).find(visible) || null;

// Text of the user's messages and of answers is left out: only short labels outside them.
const PRIVATE = `${OLD.userTurn} .query-text, .query-content, ${OLD.markdown}, rich-textarea, [contenteditable=true]`;
function privateText(el) { return !!el.closest?.(PRIVATE); }
// innerText, without what's inside a message or an answer.
function ownText(el) {
  if (privateText(el)) return "<private>";
  if (!el.querySelector?.(PRIVATE)) return el.innerText ?? el.textContent ?? "";
  const c = el.cloneNode(true);
  for (const p of c.querySelectorAll(PRIVATE)) p.textContent = " <private> ";
  return c.textContent;
}
function textOf(el, n = 120) { return trim(ownText(el), n); }
function lines(el) {
  return ownText(el).split("\n").map((l) => trim(l, 100)).filter(Boolean).slice(0, 8);
}

const KEEP = /^(role|aria-.*|data-test-id|data-.*|class|id|type|disabled|tabindex|mattooltip|title|name|value|checked|selected|href|jslog)$/;
function attrs(el) {
  const out = {};
  for (const a of el.attributes || []) {
    if (!KEEP.test(a.name) || a.name === "style") continue;
    const v = a.name === "jslog" ? a.value.slice(0, 60) : a.value;
    out[a.name] = trim(v, a.name === "class" ? 200 : 160);
  }
  return out;
}
function path(el) {
  const out = [];
  for (let e = el; e && e.nodeType === 1 && out.length < 10; e = e.parentElement || e.getRootNode?.().host) {
    const test = e.getAttribute("data-test-id");
    out.push(e.tagName.toLowerCase() + (test ? `[data-test-id=${test}]` : e.id ? `#${e.id}` : ""));
  }
  return out.join(" < ");
}
function describe(el) {
  if (!el) return null;
  const r = el.getBoundingClientRect();
  return { tag: el.tagName.toLowerCase(), attrs: attrs(el), text: textOf(el), lines: lines(el), path: path(el),
    visible: visible(el), box: [Math.round(r.x), Math.round(r.y), Math.round(r.width), Math.round(r.height)],
    icons: [...el.querySelectorAll("mat-icon, gem-icon, .material-symbols-outlined, .google-symbols, svg[aria-label]")]
      .map((i) => trim(i.getAttribute("fonticon") || i.getAttribute("data-mat-icon-name") || i.getAttribute("aria-label") || i.textContent, 40))
      .filter(Boolean).slice(0, 6) };
}
// A compact tree of an element: what the extension would select on.
function shape(el, depth = 0, max = 9) {
  if (!el || el.nodeType !== 1) return null;
  const tag = el.tagName.toLowerCase();
  if (/^(script|style|path|link|meta)$/.test(tag)) return null;
  const kids = [...el.children].map((c) => (depth < max ? shape(c, depth + 1, max) : null)).filter(Boolean).slice(0, 40);
  const own = [...el.childNodes].filter((n) => n.nodeType === 3).map((n) => n.textContent).join(" ");
  const node = { t: tag, a: attrs(el) };
  if (!Object.keys(node.a).length) delete node.a;
  if (norm(own)) node.x = privateText(el) ? "<private>" : trim(own, 100);
  if (kids.length) node.c = kids;
  if (!visible(el)) node.hidden = true;
  return node;
}
function html(el, n = 3000) {
  if (!el) return null;
  const c = el.cloneNode(true);
  for (const p of c.querySelectorAll?.(PRIVATE) || []) p.textContent = "<private>";
  for (const s of c.querySelectorAll?.("svg, style, script") || []) s.replaceChildren();
  return trim(c.outerHTML.replace(/\s+/g, " "), n);
}

// Waits until fn() returns something truthy, checking on each change to the page (and every
// 50 ms, for changes that are only style), up to `limit` ms. Returns [value, ms waited].
function waitFor(fn, limit = 3000) {
  const t = performance.now();
  return new Promise((resolve) => {
    let done = false, timer, tick;
    const check = () => {
      if (done) return;
      let v; try { v = fn(); } catch { v = null; }
      if (v || performance.now() - t > limit) {
        done = true; obs.disconnect(); clearTimeout(timer); clearInterval(tick);
        resolve([v || null, Math.round(performance.now() - t)]);
      }
    };
    const obs = new MutationObserver(check);
    obs.observe(document.documentElement, { subtree: true, childList: true, attributes: true, characterData: true });
    tick = setInterval(check, 50);
    timer = setTimeout(check, limit + 5);
    check();
  });
}

const report = { probe: "gemini-mode-probe", version: 3, at: new Date().toISOString(), url: redact(location.href),
  title: trim(document.title), userAgent: navigator.userAgent, viewport: [innerWidth, innerHeight],
  reducedMotion: matchMedia("(prefers-reduced-motion: reduce)").matches, steps: [], notes: [] };
const step = (what, data = {}) => { const s = { at: ms(), what, ...data }; report.steps.push(s); console.log("[probe]", what, data); return s; };
const note = (s) => { report.notes.push(s); console.warn("[probe]", s); };

function save() {
  window.__geminiProbe = report;
  const blob = new Blob([JSON.stringify(report, null, 1)], { type: "application/json" });
  const a = Object.assign(document.createElement("a"), { href: URL.createObjectURL(blob), download: "gemini-mode-probe.json" });
  document.body.append(a); a.click(); a.remove();
  setTimeout(() => URL.revokeObjectURL(a.href), 5000);
  console.log("[probe] saved gemini-mode-probe.json; or: copy(JSON.stringify(__geminiProbe))");
}

// ---------------------------------------------------------------- the page

// Drawn with a size, in a menu drawn with a size: the app keeps closed menus in the page, in a box
// of no width (the upload menu, Dec 2026).
const drawn = (el) => { const r = el?.getBoundingClientRect(); return !!r && r.width > 0 && r.height > 0; };
const menuItems = () => all(ITEM).filter((e) => drawn(e) && !e.closest(`${OLD.modelTurn}, ${OLD.userTurn}`) &&
  drawn(e.closest("[role=menu], [role=listbox], .cdk-overlay-pane, mat-action-list") || e));
// Opens a submenu, by its own account: aria-haspopup "false" or "dialog" doesn't.
const opensMenu = (e) => /^(true|menu|listbox)$/i.test(e.getAttribute("aria-haspopup") || "");
// A choice: clicking it changes a setting. The read-only pass never clicks one.
const isChoice = (e) => /^(menuitemradio|menuitemcheckbox|option|radio|switch|checkbox)$/.test(e.getAttribute("role") || "") ||
  e.tagName.toLowerCase() === "mat-option";
const overlayPanes = () => all(".cdk-overlay-pane, [role=menu], [role=listbox], [role=dialog], mat-bottom-sheet-container, .mat-mdc-menu-panel")
  .filter(drawn).filter((e) => !e.closest(`${OLD.modelTurn}, ${OLD.userTurn}`));
const safe = (el) => !NEVER.test(`${el.getAttribute("aria-label") || ""} ${el.getAttribute("data-test-id") || ""} ${norm(el.innerText).slice(0, 60)}`) &&
  !el.closest(`${OLD.modelTurn}, ${OLD.userTurn}, message-actions, .response-footer`);

function modeButtonCandidates() {
  const seen = new Set();
  const out = [];
  for (const el of all("button, [role=button], [aria-haspopup], [role=combobox]")) {
    const b = el.closest("button") || el;
    if (seen.has(b) || !visible(b) || b.closest(`${OLD.modelTurn}, ${OLD.userTurn}`)) continue;
    seen.add(b);
    const label = `${b.getAttribute("aria-label") || ""} ${b.getAttribute("data-test-id") || ""} ${b.getAttribute("mattooltip") || ""} ${norm(b.innerText).slice(0, 80)}`;
    const nearEditor = !!b.closest("input-area-v2, .input-area, .input-area-container, .text-input-field, fieldset, .leading-actions-wrapper, .trailing-actions-wrapper, toolbox-drawer");
    if (WORDS.test(label) || (nearEditor && b.hasAttribute("aria-haspopup"))) out.push({ el: b, label: norm(label), nearEditor });
  }
  // The old button first, then ones that open something, then ones by the message box.
  const score = (c) => (c.el.matches(OLD.modeButton) ? 100 : 0) + (/mode|model/i.test(c.label) ? 20 : 0) +
    (c.el.hasAttribute("aria-haspopup") ? 10 : 0) + (c.nearEditor ? 5 : 0);
  return out.sort((a, b) => score(b) - score(a));
}

function modeState() {
  const b = first(OLD.modeButton) || modeButtonCandidates()[0]?.el || null;
  return b ? { aria: trim(b.getAttribute("aria-label")), text: textOf(b), expanded: b.getAttribute("aria-expanded"),
    disabled: b.disabled || b.getAttribute("aria-disabled") === "true", test: b.getAttribute("data-test-id") } : null;
}

// What the button says, without its open/closed state.
const modeKey = () => { const m = modeState(); return JSON.stringify(m && { aria: m.aria, text: m.text, disabled: m.disabled }); };

function notices() {
  const out = [];
  for (const el of all(`${OLD.errors}, mat-snack-bar-container, .mdc-snackbar, [class*=toast], [class*=banner], [class*=notice], [class*=callout], [class*=switch]`)) {
    if (!visible(el) || privateText(el) || el.closest(`${OLD.modelTurn} ${OLD.markdown}`)) continue;
    const t = textOf(el, 300);
    if (t) out.push({ text: t, tag: el.tagName.toLowerCase(), path: path(el), inAnswer: !!el.closest(OLD.modelTurn) });
  }
  return out;
}

// What an answer shows besides its text: footers, chips, badges, maybe the model that answered.
function answerChrome(turn) {
  if (!turn) return null;
  const parts = [];
  for (const el of turn.querySelectorAll("*")) {
    if (el.closest(PRIVATE) || el.querySelector(PRIVATE) || !visible(el) || el.children.length > 3) continue;
    const t = norm(el.innerText);
    const label = el.getAttribute("aria-label") || el.getAttribute("data-test-id") || el.getAttribute("mattooltip");
    if ((t && t.length < 80) || label) {
      const d = { tag: el.tagName.toLowerCase(), path: path(el), text: trim(t, 80) };
      if (label) d.label = trim(label, 120);
      if (WORDS.test(`${t} ${label || ""}`)) d.mentionsModel = true;
      parts.push(d);
    }
  }
  return { attrs: attrs(turn), parts: parts.slice(0, 80) };
}

async function press(key, target) {
  const t = target || document.activeElement || document.body;
  for (const type of ["keydown", "keyup"]) t.dispatchEvent(new KeyboardEvent(type, { key, code: key, bubbles: true, cancelable: true }));
}
function hover(el) {
  for (const type of ["pointerover", "pointerenter", "mouseover", "mouseenter", "pointermove", "mousemove"]) {
    el.dispatchEvent(new (type.startsWith("pointer") ? PointerEvent : MouseEvent)(type, { bubbles: true, composed: true }));
  }
}
function pointerClick(el) {
  for (const type of ["pointerdown", "mousedown", "pointerup", "mouseup", "click"]) {
    el.dispatchEvent(new (type.startsWith("pointer") ? PointerEvent : MouseEvent)(type, { bubbles: true, cancelable: true, composed: true, button: 0 }));
  }
}

// Closes every open menu and reports how: Escape, then a click on the backdrop.
async function closeAll(why) {
  if (!menuItems().length && !all(OLD.backdrop).some(drawn)) return { closed: true, by: "nothing open", ms: 0 };
  await press("Escape");
  let [gone, t] = await waitFor(() => !menuItems().length && !all(OLD.backdrop).some(drawn), 1500);
  if (gone) return step(`closed (${why})`, { by: "Escape", ms: t });
  const [gone1] = await waitFor(() => !menuItems().length, 800);
  if (gone1) return step(`closed (${why})`, { by: "Escape (backdrop lingered)", ms: t });
  const b = all(OLD.backdrop).filter(drawn).pop();
  if (b) b.click();
  [gone, t] = await waitFor(() => !menuItems().length, 1500);
  return step(`closed (${why})`, { by: gone ? "backdrop click" : "still open", ms: t });
}

function itemInfo(el, i) {
  const d = describe(el);
  d.index = i;
  d.checked = el.getAttribute("aria-checked") ?? el.getAttribute("aria-selected") ?? null;
  d.hasPopup = el.getAttribute("aria-haspopup");
  d.expanded = el.getAttribute("aria-expanded");
  d.disabled = el.getAttribute("aria-disabled") === "true" || el.hasAttribute("disabled");
  d.html = html(el, 1500);
  return d;
}

async function openPicker(button) {
  const before = menuItems().length;
  let how = "click()";
  button.click();
  let [items, t] = await waitFor(() => menuItems().length > before && menuItems(), 2500);
  if (!items) {
    how = "pointer events";
    pointerClick(button);
    [items, t] = await waitFor(() => menuItems().length > before && menuItems(), 2500);
  }
  if (!items) return step("picker didn't open", { how, ms: t, expanded: button.getAttribute("aria-expanded") });
  // Settled: the item list stops changing and the panel stops moving.
  const tSettle = performance.now();
  let last = "", same = 0;
  while (performance.now() - tSettle < 2000 && same < 3) {
    const sig = menuItems().map((e) => `${e.getAttribute("role")}|${e.getAttribute("aria-checked")}|${Math.round(e.getBoundingClientRect().top)}`).join(";");
    same = sig === last ? same + 1 : 0;
    last = sig;
    await sleep(40);
  }
  return step("picker opened", { how, ms: t, settledMs: t + Math.round(performance.now() - tSettle), items: menuItems().length });
}

// ---------------------------------------------------------------- the read-only pass

async function run() {
  report.selectors = Object.fromEntries(Object.entries(OLD).map(([k, v]) => [k, { count: all(v).length, visible: all(v).filter(visible).length }]));
  report.page = {
    temporary: !!first(".is-temporary-chat, .temporary-chat-header") || /turn off temporary/i.test(first(OLD.tempButton)?.getAttribute("aria-label") || ""),
    turns: all(OLD.userTurn).length, answers: all(OLD.modelTurn).length,
    running: !!first(OLD.stop),
  };
  report.modeState = modeState();
  report.notices = notices();
  const cands = modeButtonCandidates();
  report.candidates = cands.slice(0, 15).map((c) => ({ ...describe(c.el), nearEditor: c.nearEditor, html: html(c.el, 2000) }));
  const area = first("input-area-v2") || first(".input-area-container") || first(OLD.editor)?.closest("fieldset, form, .input-area, input-area-v2");
  report.inputArea = area ? shape(area) : null;
  report.lastAnswer = answerChrome(all(OLD.modelTurn).at(-1));
  if (all(OLD.modelTurn).at(-1)) report.lastAnswerHtml = html(all(OLD.modelTurn).at(-1), 12000);

  await closeAll("before starting");
  const button = cands[0]?.el;
  if (!button) { note("no mode picker button found"); return save(); }
  step("using button", { button: describe(button) });

  const opened = await openPicker(button);
  if (!menuItems().length) { note("the picker didn't open"); return save(); }
  report.menu = {
    open: opened,
    button: { aria: trim(button.getAttribute("aria-label")), expanded: button.getAttribute("aria-expanded"), controls: button.getAttribute("aria-controls") },
    panes: overlayPanes().map((p) => ({ ...describe(p), style: (({ transitionDuration, animationDuration, animationName }) =>
      ({ transitionDuration, animationDuration, animationName }))(getComputedStyle(p)) })),
    items: menuItems().map(itemInfo),
    tree: overlayPanes().map((p) => shape(p, 0, 12)),
  };

  // Submenus: what says it opens one, or names a level, and isn't a choice. Hover first, then
  // click only what says it opens a menu.
  report.submenus = [];
  const triggers = menuItems().filter((e) => safe(e) && !isChoice(e) && (opensMenu(e) ||
    /thinking|level|reasoning|effort/i.test(norm(e.innerText))));
  for (const trig of triggers.slice(0, 4)) {
    const label = trim(trig.innerText, 80);
    const before = new Set(menuItems());
    hover(trig);
    let [fresh, t] = await waitFor(() => { const f = menuItems().filter((e) => !before.has(e)); return f.length && f; }, 1200);
    let how = "hover";
    if (!fresh && opensMenu(trig)) {
      how = "click";
      trig.click();
      [fresh, t] = await waitFor(() => { const f = menuItems().filter((e) => !before.has(e)); return f.length && f; }, 2000);
    }
    report.submenus.push({ trigger: label, how, ms: t, opened: !!fresh, triggerExpanded: trig.getAttribute("aria-expanded"),
      items: (fresh || []).map(itemInfo), tree: fresh ? overlayPanes().slice(-1).map((p) => shape(p, 0, 12)) : [] });
    step(`submenu "${label}"`, { how, ms: t, opened: !!fresh, items: fresh?.length || 0 });
    if (fresh) {
      // Back to the main menu: Escape once (a submenu should close alone), or hover elsewhere.
      await press("Escape");
      const [back] = await waitFor(() => !fresh.some((e) => visible(e)), 800);
      step(`submenu "${label}" closed`, { by: back ? "Escape" : "still open" });
      if (!menuItems().length) {
        note(`Escape on submenu "${label}" closed the whole picker`);
        await openPicker(button);
      }
    }
  }
  const closed = await closeAll("read-only pass");
  report.menu.close = closed;
  report.modeStateAfter = modeState();
  step("done");
  save();
  console.log("[probe] optional next: await geminiProbe.switchTest()   or   await geminiProbe.watch(180)");
  return report;
}

// ---------------------------------------------------------------- opt-in: switching

// Only choices of one among several: never a switch or a checkbox, which a click would flip.
const choice = (e) => /^(menuitemradio|option|radio)$/.test(e.getAttribute("role") || "") || e.tagName.toLowerCase() === "mat-option";
const isOn = (e) => /true/.test(e.getAttribute("aria-checked") || e.getAttribute("aria-selected") || "");
const LEVEL_MENU = /thinking|level|reasoning|effort/i;

// Opens the picker and, when `level`, its thinking level submenu. Returns its choices.
async function choices(button, level) {
  await closeAll("before opening");
  await openPicker(button);
  if (!level) return menuItems().filter((e) => safe(e) && choice(e));
  const trig = menuItems().find((e) => safe(e) && LEVEL_MENU.test(norm(e.innerText)) && !isChoice(e));
  if (!trig) return null;
  const before = new Set(menuItems());
  const fresh = () => { const f = menuItems().filter((e) => !before.has(e)); return f.length && f; };
  hover(trig);
  let [sub] = await waitFor(fresh, 1200);
  if (!sub && opensMenu(trig)) { trig.click(); [sub] = await waitFor(fresh, 2000); }
  return (sub || []).filter((e) => safe(e) && choice(e));
}

// Clicks the choice whose text is `text`, timing the button's change and the menu closing.
async function pickChoice(button, text, level, why, out) {
  const list = await choices(button, level);
  const target = (list || []).find((e) => norm(e.innerText) === text);
  if (!target) {
    out.push({ why, text: trim(text, 80), found: false, offered: (list || []).map((e) => trim(e.innerText, 80)) });
    await closeAll("nothing to pick");
    return false;
  }
  const was = modeKey(), t = performance.now();
  const already = isOn(target);
  target.click();
  const [changed, tLabel] = await waitFor(() => modeKey() !== was && modeState(), already ? 600 : 3000);
  const [gone, tMenu] = await waitFor(() => !menuItems().length, 1500);
  out.push({ why, picked: trim(text, 80), wasChecked: already, buttonChangedMs: changed ? tLabel : null,
    menuClosedAlone: !!gone, menuClosedMs: gone ? tMenu : null, totalMs: Math.round(performance.now() - t), state: modeState() });
  step(`picked ${why}`, out.at(-1));
  await closeAll(`after ${why}`);
  return true;
}

// Picks another mode and another thinking level, timing each, then puts back the mode and the
// level you had (a mode change may reset the level, so the level is put back last). Sends
// nothing.
async function switchTest() {
  const steps = [];
  const out = { steps };
  report.switchTest = out;
  const button = modeButtonCandidates()[0]?.el;
  if (!button) { note("switchTest: no button"); return save(); }
  out.original = modeState();
  const modes = await choices(button, false);
  const mode = modes.find(isOn), other = modes.find((e) => e !== mode && e.getAttribute("aria-disabled") !== "true" &&
    !/upsell|locked/i.test(`${e.getAttribute("data-test-id") || ""} ${e.className}`));
  out.modes = modes.map((e) => ({ text: trim(e.innerText, 80), checked: isOn(e), disabled: e.getAttribute("aria-disabled") }));
  const modeText = mode && norm(mode.innerText), otherText = other && norm(other.innerText);
  const levels = await choices(button, true);
  const level = levels?.find(isOn);
  out.levels = levels && levels.map((e) => ({ text: trim(e.innerText, 80), checked: isOn(e) }));
  const levelText = level && norm(level.innerText);
  await closeAll("looked");

  if (otherText) await pickChoice(button, otherText, false, "another mode", steps);
  else note("switchTest: no other mode to pick");
  // After a mode change: which level does the new mode have?
  out.levelsAfterModeChange = (await choices(button, true))?.map((e) => ({ text: trim(e.innerText, 80), checked: isOn(e) })) ?? null;
  await closeAll("looked");
  if (modeText) await pickChoice(button, modeText, false, "the original mode", steps);
  const now = levels && await choices(button, true);
  const otherLevel = now?.find((e) => !isOn(e) && e.getAttribute("aria-disabled") !== "true");
  const otherLevelText = otherLevel && norm(otherLevel.innerText);
  await closeAll("looked");
  if (otherLevelText) await pickChoice(button, otherLevelText, true, "another thinking level", steps);
  else if (levels) note("switchTest: no other thinking level to pick");
  if (levelText) await pickChoice(button, levelText, true, "the original thinking level", steps);
  // Picking what's already picked: does the menu close, does anything change?
  if (modeText) await pickChoice(button, modeText, false, "the mode that's already on", steps);

  await closeAll("end of switchTest");
  out.final = modeState();
  out.restored = out.final?.aria === out.original?.aria && out.final?.text === out.original?.text;
  if (!out.restored) note(`switchTest: the mode is now ${JSON.stringify(out.final)}, it was ${JSON.stringify(out.original)}; set it back by hand`);
  save();
  return out;
}

// ---------------------------------------------------------------- opt-in: watching a run

// Records the mode button, notices and the answers' chrome whenever they change, for `seconds`.
// You send the message; this only reads.
async function watch(seconds = 180) {
  const log = [];
  report.watch = { seconds, startedAt: new Date().toISOString(), start: modeState(), log };
  let lastMode = JSON.stringify(modeState()), lastNotices = "", lastTurns = all(OLD.modelTurn).length, lastRunning = null, lastChrome = "";
  const sample = () => {
    const m = modeState(), ms_ = JSON.stringify(m);
    if (ms_ !== lastMode) { log.push({ at: ms(), mode: m }); console.log("[probe] mode", m); lastMode = ms_; }
    const n = notices(), ns = JSON.stringify(n);
    if (ns !== lastNotices) { log.push({ at: ms(), notices: n }); if (n.length) console.log("[probe] notices", n); lastNotices = ns; }
    const turns = all(OLD.modelTurn).length;
    if (turns !== lastTurns) { log.push({ at: ms(), answers: turns }); lastTurns = turns; }
    const running = !!first(OLD.stop);
    if (running !== lastRunning) { log.push({ at: ms(), running }); lastRunning = running; }
    const c = answerChrome(all(OLD.modelTurn).at(-1)), cs = JSON.stringify(c?.parts?.filter((p) => p.mentionsModel) || []);
    if (cs !== lastChrome) { log.push({ at: ms(), answerMentions: JSON.parse(cs) }); lastChrome = cs; }
  };
  const obs = new MutationObserver(sample);
  obs.observe(document.documentElement, { subtree: true, childList: true, attributes: true, characterData: true });
  const tick = setInterval(sample, 250);
  console.log(`[probe] watching for ${seconds} s: send your message now`);
  await sleep(seconds * 1000);
  obs.disconnect(); clearInterval(tick);
  report.watch.end = modeState();
  report.watch.lastAnswer = answerChrome(all(OLD.modelTurn).at(-1));
  report.watch.lastAnswerHtml = html(all(OLD.modelTurn).at(-1), 12000);
  step("watch done", { changes: log.length });
  save();
  return report.watch;
}

window.geminiProbe = { run, switchTest, watch, report };
run().catch((e) => { note(`failed: ${e?.stack || e}`); save(); });
})();
