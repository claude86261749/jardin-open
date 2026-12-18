// AI Studio finish probe: records how AI Studio shows that an answer is still coming and when it
// is finished, so Jardin's extension can tell (extension/content.js: running(), turnFinished()).
//
// Use it on an aistudio.google.com chat, ideally a Temporary chat:
//   1. Open the browser console (Firefox: Ctrl+Shift+K; it may ask you to type "allow pasting").
//   2. Paste this whole file and press Enter. It notes how the page looks now, then watches.
//   3. Run a message yourself, one that takes a while to answer (a long answer, or one with
//      thinking). The probe never clicks or types anything.
//   4. It stops by itself 20 seconds after the answer is over by every sign it knows, or after
//      10 minutes, and saves aistudio-finish-probe.json as a download. To stop sooner:
//      aistudioProbe.stop()
//
// It keeps no text of your messages or of the answers: only their lengths, and the page's own
// labels (buttons, "Thinking", run times). E-mail addresses are left out.
(() => {
"use strict";

// What the extension reads today (extension/content.js, Dec 2026).
const S = {
  run: "ms-run-button button",
  prompt: "textarea[formcontrolname=promptText], ms-prompt-box textarea",
  turn: "ms-chat-turn",
  modelTurn: ".chat-turn-container.model",
  userTurn: ".chat-turn-container.user",
  chunk: "ms-prompt-chunk",
  textChunk: "ms-text-chunk",
  cmark: "ms-cmark-node",
  thought: "ms-thought-chunk, [class*=thought], [class*=Thought]",
  runTime: ".model-run-time-pill",
  loading: "ms-chat-loading-indicator",
  tokenCount: "ms-token-count .v3-token-count-value",
  errors: "mat-snack-bar-container, .mat-mdc-snack-bar-container, simple-snack-bar, [role=alert], ms-callout, .error-message, .error-banner, ms-paid-api-key-callout, ms-global-banner",
};
// Where the answer's text is: its changes are counted, never recorded.
const TEXT = `${S.chunk}, ${S.textChunk}, ${S.cmark}, ms-thought-chunk, textarea, [contenteditable=true], .user-prompt-container, ${S.userTurn}`;
const MAX_MS = 10 * 60 * 1000, QUIET_MS = 20000;

const T0 = performance.now();
const now = () => Math.round(performance.now() - T0);
const norm = (s) => (s || "").replace(/\s+/g, " ").trim();
const visible = (el) => !!el && el.getClientRects().length > 0;
const redact = (s) => String(s ?? "").replace(/[\w.+-]+@[\w-]+(\.[\w-]+)+/g, "<email>")
  .replace(/\/prompts\/[\w-]{8,}/g, "/prompts/<chat>");
const trim = (s, n = 120) => { s = redact(norm(s)); return s.length > n ? `${s.slice(0, n)}…` : s; };
const $ = (sel, root = document) => root.querySelector(sel);
const $$ = (sel, root = document) => [...root.querySelectorAll(sel)];

const inText = (el) => !!el?.closest?.(TEXT);
// innerText without the answer's or a message's text.
function ownText(el) {
  if (!el || inText(el)) return "<text>";
  if (!el.querySelector(TEXT)) return el.innerText ?? el.textContent ?? "";
  const c = el.cloneNode(true);
  for (const p of c.querySelectorAll(TEXT)) p.textContent = " <text> ";
  return c.textContent;
}
const KEEP = /^(role|aria-.*|data-.*|class|id|type|disabled|tabindex|mattooltip|title|name|value|checked|selected)$/;
function attrs(el) {
  const out = {};
  for (const a of el?.attributes || []) if (KEEP.test(a.name)) out[a.name] = trim(a.value, a.name === "class" ? 200 : 120);
  return out;
}
// A short, stable name for where an element is: tags and their first classes, up to the turn.
function where(el) {
  const out = [];
  for (let e = el; e && e.nodeType === 1 && out.length < 7; e = e.parentElement) {
    const cls = [...(e.classList || [])].filter((c) => !/^ng-|^_ng|^mat-mdc-|^mdc-|^cdk-/.test(c)).slice(0, 2);
    const test = e.getAttribute("data-test-id");
    out.push(e.tagName.toLowerCase() + (test ? `[data-test-id=${test}]` : "") + (cls.length ? "." + cls.join(".") : ""));
    if (e.matches(`${S.turn}, ms-run-button, ms-prompt-box`)) break;
  }
  return out.join(" < ");
}
function shape(el, depth = 0, max = 10) {
  if (!el || el.nodeType !== 1) return null;
  const tag = el.tagName.toLowerCase();
  if (/^(script|style|path|svg)$/.test(tag)) return null;
  const node = { t: tag };
  const a = attrs(el);
  if (Object.keys(a).length) node.a = a;
  if (inText(el) && el.matches(TEXT)) { node.x = `<text: ${norm(el.innerText).length} chars>`; return node; }
  const own = [...el.childNodes].filter((n) => n.nodeType === 3).map((n) => n.textContent).join(" ");
  if (norm(own)) node.x = trim(own, 80);
  const kids = depth < max ? [...el.children].map((c) => shape(c, depth + 1, max)).filter(Boolean).slice(0, 30) : [];
  if (kids.length) node.c = kids;
  if (!visible(el)) node.hidden = true;
  return node;
}
function html(el, n = 20000) {
  if (!el) return null;
  const c = el.cloneNode(true);
  for (const p of c.querySelectorAll(TEXT)) p.textContent = "<text>";
  for (const s of c.querySelectorAll("svg, style, script")) s.replaceChildren();
  const h = redact(c.outerHTML.replace(/\s+/g, " "));
  return h.length > n ? `${h.slice(0, n)}…` : h;
}

// ---------------------------------------------------------------- what the extension sees

const button = () => $(S.run);
const runningNow = () => /\bstop\b/i.test(button()?.innerText || "");  // content.js running()
const modelTurns = () => $$(S.turn).filter((t) => $(S.modelTurn, t));
function turnFinished(turn) {                                            // content.js turnFinished()
  if (!turn || $(S.loading, turn)) return false;
  return !!norm($(S.runTime, turn)?.innerText);
}
// textContent, not innerText: no layout on every sample of a long answer.
const textLength = (turn) => $$(`${S.chunk}, ${S.textChunk}, ${S.cmark}`, turn)
  .filter((e) => !e.closest("ms-thought-chunk") && !e.parentElement?.closest(`${S.chunk}, ${S.textChunk}, ${S.cmark}`))
  .reduce((n, e) => n + norm(e.textContent).length, 0);
// The turn's elements outside its text, without walking into the text at all.
function chrome(turn) {
  const out = [];
  const w = document.createTreeWalker(turn, NodeFilter.SHOW_ELEMENT,
    { acceptNode: (n) => (n.matches(TEXT) ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT) });
  for (let n = w.nextNode(); n && out.length < 3000; n = w.nextNode()) out.push(n);
  return out;
}

function buttonState() {
  const b = button();
  if (!b) return null;
  return { text: trim(b.innerText, 40), aria: trim(b.getAttribute("aria-label"), 80), disabled: b.disabled || b.getAttribute("aria-disabled") === "true",
    class: trim(b.className, 160), icons: $$("mat-icon, .material-symbols-outlined, [fonticon]", b).map((i) => trim(i.getAttribute("fonticon") || i.textContent, 30)) };
}
// Everything near the last answer that could say "still coming" or "done": what the extension
// reads, and words the page shows outside the text (Thinking, Stop, a time, Running…).
function turnState(turn) {
  if (!turn) return null;
  const words = [];
  const els = chrome(turn);
  for (const el of els) {
    if (!visible(el) || el.children.length > 2) continue;
    const t = norm(el.innerText);
    if (t && t.length < 40 && /\d+(\.\d+)?\s*s\b|\bthinking\b|\bstop|\brunning|\bgenerat|\bcancel|\bwait|\bqueue|\bdone\b|\btokens?\b|^\d+m/i.test(t)) words.push(`${where(el)}: ${trim(t, 40)}`);
  }
  const BUSY = "[aria-busy=true], [role=progressbar], mat-progress-bar, mat-spinner, .loading, [class*=spinner], [class*=shimmer], [class*=streaming], [class*=pending], [class*=generating]";
  const busy = els.filter((e) => e.matches(BUSY) && visible(e)).map(where);
  return {
    loading: !!$(S.loading, turn), runTime: trim($(S.runTime, turn)?.innerText, 30) || null,
    finished: turnFinished(turn), textChars: textLength(turn), thoughts: $$("ms-thought-chunk", turn).length,
    turnClass: trim($(S.modelTurn, turn)?.className, 160), busy: [...new Set(busy)].slice(0, 8), words: [...new Set(words)].slice(0, 12),
  };
}
function pageState() {
  const turns = modelTurns();
  return { running: runningNow(), button: buttonState(), modelTurns: turns.length, turn: turnState(turns.at(-1)),
    tokens: trim($(S.tokenCount)?.innerText, 40) || null,
    errors: $$(S.errors).filter((e) => visible(e) && !e.closest(S.turn)).map((e) => trim(ownText(e), 200)).filter(Boolean),
    busyOutside: [...new Set($$("[role=progressbar], mat-progress-bar, mat-spinner, [aria-busy=true]").filter((e) => visible(e) && !e.closest(S.turn)).map(where))].slice(0, 6),
    hidden: document.hidden };
}

// ---------------------------------------------------------------- the report

const report = { probe: "aistudio-finish-probe", version: 1, at: new Date().toISOString(), url: redact(location.href),
  userAgent: navigator.userAgent, selectors: {}, before: null, timeline: [], changes: {}, text: { changes: 0, first: null, last: null },
  summary: null, after: null, notes: [] };
for (const [k, v] of Object.entries(S)) report.selectors[k] = { count: $$(v).length, visible: $$(v).filter(visible).length };
report.before = { state: pageState(), button: html(button()?.closest("ms-run-button") || button(), 4000),
  lastTurn: shape(modelTurns().at(-1)) };

function save() {
  window.__aistudioProbe = report;
  const blob = new Blob([JSON.stringify(report, null, 1)], { type: "application/json" });
  const a = Object.assign(document.createElement("a"), { href: URL.createObjectURL(blob), download: "aistudio-finish-probe.json" });
  document.body.append(a); a.click(); a.remove();
  setTimeout(() => URL.revokeObjectURL(a.href), 5000);
  console.log("[probe] saved aistudio-finish-probe.json; or: copy(JSON.stringify(__aistudioProbe))");
}

// The timeline: the page's state each time it differs from the last one written down.
let last = "";
function sample() {
  const st = pageState();
  const key = JSON.stringify({ ...st, turn: st.turn && { ...st.turn, textChars: st.turn.textChars > 0 } });
  if (key === last) return st;
  last = key;
  report.timeline.push({ at: now(), ...st });
  return st;
}

// Every other change near the answer or the Run button, grouped by where and what: whatever the
// page uses now to mark a running turn shows up here, whether the extension knows it or not.
let lastChange = null;
function noteChange(kind, el, detail) {
  lastChange = now();
  const k = `${kind} ${where(el)}${detail.attr ? ` @${detail.attr}` : ""}`;
  const c = report.changes[k] ||= { count: 0, first: now(), samples: [] };
  c.count++;
  c.last = now();
  if (c.samples.length < 6) c.samples.push({ at: now(), ...detail });
}
const relevant = (el) => !!el?.closest?.(`${S.turn}, ms-run-button, ms-prompt-box, ms-token-count, mat-snack-bar-container`);

const obs = new MutationObserver((records) => {
  for (const r of records) {
    const el = r.target.nodeType === 1 ? r.target : r.target.parentElement;
    if (!relevant(el)) continue;
    if (inText(el)) {
      report.text.changes++;
      report.text.first ??= now();
      report.text.last = now();
      continue;
    }
    if (r.type === "attributes") {
      const v = el.getAttribute(r.attributeName);
      if (r.attributeName === "style") continue;
      noteChange("attr", el, { attr: r.attributeName, from: trim(r.oldValue, 120), to: trim(v, 120) });
    } else if (r.type === "childList") {
      const tags = (nodes) => [...nodes].filter((n) => n.nodeType === 1 && !inText(n)).map((n) => n.tagName.toLowerCase() +
        (n.classList?.length ? "." + [...n.classList].filter((c) => !/^ng-/.test(c)).slice(0, 2).join(".") : ""));
      const added = tags(r.addedNodes), removed = tags(r.removedNodes);
      if (added.length || removed.length) noteChange("children", el, { added: added.slice(0, 6), removed: removed.slice(0, 6) });
    } else if (r.type === "characterData") {
      noteChange("text", el, { to: trim(r.target.textContent, 40) });
    }
  }
  schedule();
});
let pending = false;
function schedule() {
  if (pending) return;
  pending = true;
  setTimeout(() => { pending = false; tick(); }, 150);
}

let seenRun = false, quietSince = null, stopped = false;
const tickTimer = setInterval(() => tick(), 250);
function tick() {
  if (stopped) return;
  const st = sample();
  const turns = st.modelTurns > report.before.state.modelTurns;
  if (st.running || turns) seenRun = true;
  const changed = Math.max(report.text.last ?? 0, lastChange ?? 0);
  const over = seenRun && !st.running && !st.turn?.loading && now() - changed > QUIET_MS;
  if (over) quietSince ??= now(); else quietSince = null;
  if ((over && now() - quietSince > 1000) || now() > MAX_MS) stop();
}

// What happened, in the server's terms: when the answer would have been taken as done.
function summarize() {
  const tl = report.timeline;
  const firstAt = (f) => tl.find(f)?.at ?? null;
  const lastAt = (f) => [...tl].reverse().find(f)?.at ?? null;
  const ranAt = firstAt((s) => s.running);
  const stoppedAt = ranAt === null ? null : firstAt((s) => s.at > ranAt && !s.running);
  const loadingGone = lastAt((s) => s.turn?.loading) === null ? null : firstAt((s) => s.at > lastAt((x) => x.turn?.loading) && !s.turn?.loading);
  const runTimeAt = firstAt((s) => s.turn?.runTime && s.modelTurns > report.before.state.modelTurns);
  const finishedAt = firstAt((s) => s.turn?.finished && s.modelTurns > report.before.state.modelTurns);
  const textLast = report.text.last;
  // The server: done once not running, with text, unchanged for 1.5 s; where turns show run
  // times, it also waits (up to 30 s more) for the turn to be finished.
  const quiet = (stoppedAt !== null && textLast !== null) ? Math.max(stoppedAt, textLast + 1500) : null;
  report.summary = {
    runStartedAt: ranAt, runButtonStoppedAt: stoppedAt, loadingIndicatorGoneAt: loadingGone,
    runTimeShownAt: runTimeAt, finishedByExtensionAt: finishedAt, textFirstChangedAt: report.text.first, textLastChangedAt: textLast,
    serverWouldTakeTextAt: quiet, serverWouldWaitForRunTime: quiet !== null && (finishedAt === null || finishedAt > quiet),
    endState: tl.at(-1) || null,
  };
  if (ranAt === null) report.notes.push("the Run button never said Stop: running() saw no run");
  if (stoppedAt === null && ranAt !== null) report.notes.push("the Run button never went back from Stop");
  if (finishedAt === null) report.notes.push("turnFinished() never said the turn was finished");
}

function stop() {
  if (stopped) return;
  stopped = true;
  obs.disconnect();
  clearInterval(tickTimer);
  sample();
  summarize();
  const turn = modelTurns().at(-1);
  report.after = { button: html(button()?.closest("ms-run-button") || button(), 4000), lastTurn: shape(turn), lastTurnHtml: html(turn, 30000) };
  console.log("[probe] done", report.summary, report.notes);
  save();
}

obs.observe(document.documentElement, { subtree: true, childList: true, attributes: true, attributeOldValue: true, characterData: true });
window.aistudioProbe = { stop, report };
sample();
console.log("[probe] watching: run a message now. It stops by itself after the answer, or: aistudioProbe.stop()");
})();
