// Runs inside a Gemini app tab (gemini.google.com). Same action interface as content.js
// (AI Studio), so the server drives both the same way. Keeps no data.
//
// What the live page looks like (Dec 2026):
// - the prompt is a Quill editor: rich-textarea .ql-editor[contenteditable]
// - "Send message" / "Stop response" buttons; a response's .markdown has aria-busy="true"
//   while it's written; finished responses get a .response-footer.complete
// - Temporary chat: temp-chat-button ("Turn on/off temporary chat"); a temporary
//   conversation's chat-window has the class is-temporary-chat. A new chat starts with it
//   off again, and starting one asks "Create a new chat and delete this one?"
// - the mode picker (data-test-id=bard-mode-menu-button) lists gem-menu-item[role=menuitemradio]
//   "Auto", "Everyday help 4 Hydrogen", "Deeper analysis 4 Neon", "Code & complex work
//   4 Carbon" (an upsell on Pro), and a "Thinking level" submenu: Low, Medium, High
// - thoughts aren't shown; answers carry source chips (sources-carousel-inline)
//
// Never clicks feedback (thumbs) or anything in a response's action bar: feedback sends the
// chat to human reviewers and keeps it for years.
"use strict";

const PAGE_ID = Math.random().toString(36).slice(2) + Date.now().toString(36);
const SLOT_KEY = "aistudio-bridge-slot";

const G = {
  editor: "rich-textarea .ql-editor[contenteditable=true], rich-textarea [contenteditable=true]",
  send: 'button[aria-label="Send message"], button.send-button',
  stop: 'button[aria-label="Stop response"]',
  userTurn: "user-query",
  modelTurn: "model-response",
  markdown: "message-content .markdown, .markdown.markdown-main-panel",
  tempButton: "temp-chat-button button",
  chatWindow: "chat-window",
  modeButton: "[data-test-id=bard-mode-menu-button]",
  menuItem: "[role=menuitem], [role=menuitemradio], [role=menuitemcheckbox]",
  uploadButton: 'button[aria-label="Upload & tools"]',
  fileInput: "input.hidden-file-input",
  chip: "uploader-file-preview",
  dialog: "mat-dialog-container, [role=dialog], [role=alertdialog]",
  backdrop: ".cdk-overlay-backdrop",
  errors: "mat-snack-bar-container, .mat-mdc-snack-bar-container, simple-snack-bar, [role=alert]",
  thinking: "thinking-dots-animation",
  generatedImage: "generated-image img, single-image img",
  skip: "button, mat-icon, gem-icon, svg, style, script, source-footnote, sources-carousel-inline, " +
  "source-inline-chip, sources-list, .hide-from-message-actions, message-actions, .code-block-decoration, " +
  ".cdk-visually-hidden, .table-block-footer, .export-button",
};

// Inside an answer, never part of its text: source chips and footnotes, buttons, icons.

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const $ = (sel, root = document) => root.querySelector(sel);
const $$ = (sel, root = document) => [...root.querySelectorAll(sel)];
const norm = (s) => (s || "").replace(/\s+/g, " ").trim();
const lower = (s) => norm(s).toLowerCase();
const visible = (el) => !!el && el.getClientRects().length > 0;

class DriverError extends Error {
  constructor(kind, message) { super(`[${kind}] ${message}`); }
}
const pageError = (m) => new DriverError("page", m);
const configError = (m) => new DriverError("config", m);

async function until(fn, ms, onTimeout) {
  const end = Date.now() + ms;
  for (;;) {
    let v;
    try { v = await fn(); } catch { v = null; }
    if (v) return v;
    if (Date.now() > end) {
      if (onTimeout) throw onTimeout();
      return null;
    }
    await sleep(100);
  }
}

function slotMark() {
  try { return sessionStorage.getItem(SLOT_KEY); } catch { return null; }
}

// ------------------------------------------------------------------ page state

const editor = () => $$(G.editor).find(visible) || $(G.editor);
const stopButton = () => $$(G.stop).find(visible);
const modelTurns = () => $$(G.modelTurn);
const turns = () => $$(`${G.userTurn}, ${G.modelTurn}`);
const chips = () => $$(G.chip).filter(visible);

function markdownOf(turn) { return turn ? $(G.markdown, turn) : null; }

function turnBusy(turn) {
  if (!turn) return false;
  return markdownOf(turn)?.getAttribute("aria-busy") === "true" || !!$(G.thinking, turn);
}

function running() {
  return !!stopButton() || turnBusy(modelTurns().at(-1));
}

function turnComplete(turn) {
  return !!turn && !turnBusy(turn) && !!$(".response-footer.complete, message-actions", turn);
}

function temporaryState() {
  const win = $(G.chatWindow);
  if (win && /\bis-temporary-chat\b/.test(String(win.className))) return { state: "on", by: "window" };
  if ($$(".temporary-chat-header").some(visible)) return { state: "on", by: "header" };
  const b = $(G.tempButton);
  const label = lower(b?.getAttribute("aria-label"));
  if (/turn off temporary/.test(label)) return { state: "on", by: "button" };
  if (/turn on temporary/.test(label)) return { state: "off", by: "button", el: b };
  return { state: "unknown" };
}

function visibleErrors() {
  const seen = new Set();
  for (const el of $$(G.errors)) {
    if (!visible(el) || el.closest(G.modelTurn)) continue;
    const t = norm(el.innerText).slice(0, 400);
    if (t) seen.add(t);
  }
  return [...seen];
}

// Gemini answers a failure in the chat itself ("Something went wrong", a usage limit): a short
// answer in those words is an error, not an answer.
const ERROR_ANSWER = /^(something went wrong|i'm having a hard time|there was a problem|an error occurred|you've reached your|you have reached your|i couldn't complete|sorry, something went wrong|we're experiencing|gemini is (?:currently )?(?:unavailable|at capacity))/i;

function turnError(turn) {
  if (!turn) return null;
  for (const el of $$(".error-message, [class*=error-container], [class*=errorMessage]", turn)) {
    const t = norm(el.innerText);
    if (t) return t.slice(0, 400);
  }
  const t = norm(markdownOf(turn)?.innerText);
  if (t && t.length < 400 && ERROR_ANSWER.test(t)) return t;
  return null;
}

// Mode button: "Open mode picker, currently Neon High".
function modeLabel() {
  const b = $(G.modeButton);
  const m = (b?.getAttribute("aria-label") || "").match(/currently\s+(.*)$/i);
  return norm(m ? m[1] : b?.innerText);
}

const THINKING = ["Low", "Medium", "High"];

function currentMode() {
  const label = modeLabel();
  const words = label.split(" ");
  const thinking = THINKING.find((t) => words.includes(t)) || null;
  const name = words.filter((w) => w !== thinking).join(" ");
  return { id: modeId(name), name, thinking };
}

// "Deeper analysis 4 Neon" / "Neon" -> gemini-4-neon; "Auto" -> auto.
function modeId(text) {
  const t = lower(text);
  if (!t) return null;
  if (/^auto\b/.test(t)) return "auto";
  const m = t.match(/(\d+(?:\.\d+)?)\s+([a-z]+)\s*$/) || t.match(/^([a-z]+)$/);
  if (!m) return t.replace(/[^a-z0-9]+/g, "-");
  return m.length === 3 ? `gemini-${m[1]}-${m[2]}` : `gemini-4-${m[1]}`;
}

// ------------------------------------------------------------------ menus

function menuItems() {
  return $$(G.menuItem).filter(visible);
}

// Menus animate open and closed; a click while one is still closing can close the next one,
// so every open waits for the last menu to be gone and checks that its own menu appeared.
async function closeMenus() {
  for (let i = 0; i < 4 && (menuItems().length || $$(G.backdrop).length); i++) {
    const b = $$(G.backdrop).pop();
    if (b) b.click();
    else document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    await until(() => !menuItems().length && !$$(G.backdrop).length, 800);
  }
  await sleep(150);
}

async function openModeMenu() {
  const b = $(G.modeButton);
  if (!b) throw pageError("the mode picker isn't on the page");
  for (let attempt = 0; attempt < 3; attempt++) {
    await closeMenus();
    b.click();
    const items = await until(() => {
      const i = menuItems().filter((x) => x.getAttribute("role") === "menuitemradio" && !THINKING.some((t) => lower(x.innerText).startsWith(lower(t))));
      return i.length && menuItems();
    }, 2500);
    if (items) return items;
  }
  throw pageError("the mode picker didn't open");
}

function modeOptions(items) {
  return items.filter((i) => i.getAttribute("role") === "menuitemradio" && !THINKING.some((t) => lower(i.innerText).startsWith(lower(t))))
    .map((el) => {
      const text = norm(el.innerText);
      const lines = (el.innerText || "").split("\n").map(norm).filter(Boolean);
      const id = modeId(text);
      const name = id === "auto" ? "Auto" : lines.length > 1 ? `${lines.at(-1)} (${lines[0]})` : text;
      return { el, id, name,
        checked: el.getAttribute("aria-checked") === "true",
        locked: /upsell/i.test(el.getAttribute("data-test-id") || "") || el.getAttribute("aria-disabled") === "true" };
    });
}

function thinkingItems() {
  const s = menuItems().filter((i) => i.getAttribute("role") === "menuitemradio" && THINKING.some((x) => lower(i.innerText).startsWith(lower(x))));
  return s.length && s;
}

async function openThinkingMenu() {
  for (let attempt = 0; attempt < 3; attempt++) {
    const items = await openModeMenu();
    const t = items.find((i) => /thinking level/i.test(i.innerText));
    if (!t) { await closeMenus(); return null; }  // this mode has no thinking level
    for (const ev of ["pointerenter", "mouseenter", "mouseover", "mousemove"]) t.dispatchEvent(new MouseEvent(ev, { bubbles: true }));
    let sub = await until(thinkingItems, 1200);
    if (!sub && t.getAttribute("aria-expanded") !== "true") {
      t.click();
      sub = await until(thinkingItems, 2000);
    }
    if (sub) return sub;
  }
  throw pageError("the thinking level menu didn't open");
}

async function setMode(id) {
  if (!id || currentMode().id === id) return false;
  const opts = modeOptions(await openModeMenu());
  const o = opts.find((x) => x.id === id);
  if (!o) {
    await closeMenus();
    throw configError(`the Gemini app has no mode ${id} (it offers ${opts.map((x) => x.id).join(", ")})`);
  }
  if (o.locked) {
    await closeMenus();
    throw configError(`${o.name} isn't included in your plan in the Gemini app`);
  }
  o.el.click();
  await sleep(400);
  await closeMenus();
  await until(() => currentMode().id === id, 4000, () => pageError(`the mode didn't change to ${id}`));
  return true;
}

// The mode button names the level only when it isn't the lowest ("Neon High", but just
// "Neon" for Low), so the level is read from the submenu's checked item.
async function thinkingLevel() {
  const sub = await openThinkingMenu();
  if (!sub) return null;
  const on = sub.find((i) => i.getAttribute("aria-checked") === "true");
  await closeMenus();
  return on ? THINKING.find((t) => lower(on.innerText).startsWith(lower(t))) : null;
}

async function setThinking(level) {
  const want = THINKING.find((t) => lower(t) === lower(level));
  if (!want) throw configError(`thinking level "${level}" isn't one of ${THINKING.join(", ")}`);
  const shown = currentMode().thinking;
  if (shown === want || (!shown && await thinkingLevel() === want)) return false;
  const sub = await openThinkingMenu();
  if (!sub) throw configError("this mode has no thinking level");
  const o = sub.find((i) => lower(i.innerText).startsWith(lower(want)));
  if (!o) { await closeMenus(); throw configError(`thinking level ${want} isn't offered`); }
  o.click();
  await sleep(400);
  await closeMenus();
  if (await thinkingLevel() !== want) throw pageError(`thinking level didn't change to ${want}`);
  return true;
}

// ------------------------------------------------------------------ composer

function editorText() {
  const ed = editor();
  return ed ? (ed.innerText || "").replace(/\n$/, "") : "";
}

async function clearComposer() {
  for (let i = 0; i < 30 && chips().length; i++) {
    const x = $$("button, gem-icon-button", chips()[0]).find((b) => /close|remove|delete/.test(lower(b.getAttribute("aria-label") || b.className)));
    const btn = x?.tagName === "BUTTON" ? x : x?.querySelector("button") || x;
    if (!btn) throw pageError("an old attachment in the message box can't be removed");
    btn.click();
    await sleep(250);
  }
  const ed = editor();
  if (ed && norm(ed.innerText)) {
    ed.focus();
    document.execCommand("selectAll", false);
    document.execCommand("delete", false);
    await sleep(100);
  }
}

// Quill takes text through the browser's own editing commands, which keeps its model in step.
async function typeText(text) {
  const ed = editor();
  if (!ed) throw pageError("the message box isn't on the page");
  ed.focus();
  document.execCommand("selectAll", false);
  document.execCommand("insertText", false, text);
  await sleep(150);
  const got = norm(editorText()), want = norm(text);
  if (got !== want) {
    // Fall back to a paste, which Quill also handles.
    document.execCommand("selectAll", false);
    document.execCommand("delete", false);
    const dt = new DataTransfer();
    dt.setData("text/plain", text);
    ed.dispatchEvent(new ClipboardEvent("paste", { clipboardData: dt, bubbles: true, cancelable: true }));
    await sleep(300);
  }
  if (norm(editorText()) !== want) throw pageError("the message box didn't take the text");
}

function b64ToFile({ name, type, b64 }) {
  const bin = atob(b64);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  return new File([bytes], name, { type: type || "application/octet-stream" });
}

async function attach(files) {
  if (!files.length) return;
  const before = chips().length;
  const all = files.map(b64ToFile);
  const media = all.filter((f) => /^(image|video)\//.test(f.type));
  const docs = all.filter((f) => !/^(image|video)\//.test(f.type));
  const inputFor = async (wantMedia) => {
    const find = () => $$(G.fileInput).find((i) => wantMedia ? /image\/\*/.test(i.accept) : /\.txt|\.pdf/.test(i.accept)) || $(G.fileInput);
    let input = find();
    if (!input) {
      const b = $(G.uploadButton);
      if (!b) throw pageError("the upload button isn't on the page");
      b.click();
      input = await until(find, 3000, () => pageError("the file upload input didn't appear"));
    }
    return input;
  };
  for (const [group, isMedia] of [[docs, false], [media, true]]) {
    if (!group.length) continue;
    const input = await inputFor(isMedia);
    const dt = new DataTransfer();
    for (const f of group) dt.items.add(f);
    input.files = dt.files;
    input.dispatchEvent(new Event("change", { bubbles: true }));
    await sleep(300);
  }
  await closeMenus();
  await until(() => chips().length >= before + files.length, 60000,
    () => pageError(`the Gemini app took only ${chips().length - before} of ${files.length} files`));
  // Uploading chips show a progress indicator; Send stays disabled until they're done.
  await until(() => !chips().some((c) => $("mat-progress-spinner, mat-spinner, [role=progressbar], .loading", c)), 180000,
    () => pageError("files were still uploading after 3 minutes"));
}

// ------------------------------------------------------------------ answers

function isBlock(el) {
  const d = getComputedStyle(el).display;
  return d === "block" || d === "flex" || d === "grid" || d === "list-item" || d === "table";
}

const tidy = (s) => s.replace(/[ \t]+\n/g, "\n").replace(/\n{3,}/g, "\n\n").trim();

function toMarkdown(node, inPre = false) {
  if (node.nodeType === Node.TEXT_NODE) return inPre ? node.nodeValue : node.nodeValue.replace(/\s+/g, " ");
  if (node.nodeType !== Node.ELEMENT_NODE) return "";
  const el = node;
  // Terms the app links to an explanation: expansion-link > button.ec-anchor (Dec 2026).
  if (el.matches("expansion-link, button.ec-anchor")) return norm($(".ec-anchor-text", el)?.textContent || el.textContent.replace(/\?$/, ""));
  if (el.matches(G.skip)) return "";
  const math = mathOf(el);
  if (math !== null) return math;
  const tag = el.tagName.toLowerCase();
  const kids = () => [...el.childNodes].map((c) => toMarkdown(c, inPre)).join("");
  const emphasis = (mark) => {
    const [, lead, t, trail] = kids().match(/^(\s*)([\s\S]*?)(\s*)$/);
    const space = (w) => (w && !w.includes("\n") ? " " : "");
    return t ? `${space(lead)}${mark}${t.replace(/\s*\n\s*/g, " ")}${mark}${space(trail)}` : space(lead + trail);
  };
  if (tag === "code-block") {
    const pre = $("pre", el);
    if (!pre) return "";
    const lang = lower($(".code-block-decoration span", el)?.innerText || "");
    return `\n\n\`\`\`${lang}\n${pre.textContent.replace(/\n$/, "")}\n\`\`\`\n\n`;
  }
  if (tag === "pre") return `\n\n\`\`\`\n${el.textContent.replace(/\n$/, "")}\n\`\`\`\n\n`;
  if (tag === "code") return inPre ? el.textContent : "`" + el.textContent + "`";
  if (/^h[1-6]$/.test(tag)) return `\n\n${"#".repeat(Number(tag[1]))} ${norm(kids())}\n\n`;
  if (tag === "strong" || tag === "b") return emphasis("**");
  if (tag === "em" || tag === "i") return emphasis("*");
  if (tag === "a") { const t = kids(); const h = el.getAttribute("href"); return h && /^https?:/.test(h) ? `[${t}](${h})` : t; }
  if (tag === "br") return "\n";
  if (tag === "hr") return "\n\n---\n\n";
  if (tag === "img") return el.alt ? `[image: ${el.alt}]` : "[image]";
  if (tag === "ul" || tag === "ol") {
    const items = $$("li", el).filter((li) => li.parentElement.closest("ul, ol") === el);
    const start = Number(el.getAttribute("start") || 1);
    return "\n\n" + items.map((li, i) => {
      const body = tidy([...li.childNodes].map((c) => toMarkdown(c)).join("")).replace(/\n{3,}/g, "\n\n").replace(/\n/g, "\n   ");
      return (tag === "ol" ? `${start + i}. ` : "- ") + body;
    }).join("\n") + "\n\n";
  }
  if (tag === "blockquote") return "\n\n" + tidy(kids()).split("\n").map((l) => "> " + l).join("\n") + "\n\n";
  if (tag === "table") {
    const trs = $$("tr", el).filter((tr) => tr.closest("table") === el);
    const cellsOf = (tr) => $$("td, th", tr).filter((c) => c.closest("tr") === tr);
    const rows = trs.map((tr) => "| " + cellsOf(tr).map((td) => norm(toMarkdown(td)).replace(/\|/g, "\\|")).join(" | ") + " |");
    if (!rows.length) return "";
    const cols = Math.max(1, ...trs.map((tr) => cellsOf(tr).length));
    rows.splice(1, 0, "|" + " --- |".repeat(cols));
    return "\n\n" + rows.join("\n") + "\n\n";
  }
  const inner = kids();
  return isBlock(el) ? `\n\n${inner}\n\n` : inner;
}

// Formulas are rendered with KaTeX, which keeps three copies in the page: hidden MathML (with
// the TeX source as an annotation) and the visible boxes. The Gemini app also puts the TeX in
// data-math on span.math-inline / div.math-block (Dec 2026). Read each formula once, as TeX:
// $...$ inline, $$...$$ on its own.
function mathOf(el) {
  if (el.matches(".math-block[data-math]")) return `\n\n$$${el.getAttribute("data-math").trim()}$$\n\n`;
  if (el.matches(".math-inline[data-math]")) return `$${el.getAttribute("data-math").trim()}$`;
  if (el.classList.contains("katex") || el.classList.contains("katex-display")) {
    const tex = $('annotation[encoding="application/x-tex"]', el)?.textContent;
    if (tex == null) return null;
    return el.closest(".katex-display") || el.classList.contains("katex-display")
      ? `\n\n$$${tex.trim()}$$\n\n` : `$${tex.trim()}$`;
  }
  return null;
}

// A turn's reading, kept until the page changes the turn: while a long answer streams, the
// server asks often, and reading a turn copies all of it (its HTML, its Markdown).
const readings = new WeakMap();
function cachedRead(turn, read) {
  let e = readings.get(turn);
  if (!e) {
    e = { dirty: true, value: null, obs: new MutationObserver(() => { e.dirty = true; }) };
    e.obs.observe(turn, { subtree: true, childList: true, characterData: true, attributes: true });
    readings.set(turn, e);
  }
  if (e.obs.takeRecords().length) e.dirty = true;  // changes not yet handed to the observer
  if (e.dirty) { e.dirty = false; e.value = read(turn); }
  return e.value;
}

// A turn's HTML for the server, which reads the answer from it (server/pages.py).
function turnHtml(el) {
  // From the HTML text, not a copy of the elements: a copy of a huge answer is much bigger.
  return el.outerHTML.replace(/<!--[\s\S]*?-->/g, "").replace(/<(svg|style|script)\b[\s\S]*?<\/\1\s*>/gi, "")
    .replace(/ _ngcontent-[\w-]+=""/g, "").replace(/ _nghost-[\w-]+=""/g, "").replace(/ jslog="[^"]*"/g, "");
}

function answerOf(turn) {
  const md = markdownOf(turn);
  if (!md) return { text: "", plain: "", via: null };
  const text = tidy(toMarkdown(md));
  const m = text.match(/^```[\w+-]*\n([\s\S]*?)\n```$/);
  return { text, plain: m ? m[1] : text, via: "markdown" };
}

// Links Gemini cited (web search), kept apart from the answer text.
function sourcesOf(turn) {
  const out = [];
  for (const a of $$("sources-list a[href], source-inline-chip a[href], sources-carousel-inline a[href]", turn)) {
    const href = a.getAttribute("href");
    if (href && /^https?:/.test(href) && !out.some((s) => s.url === href)) out.push({ url: href, title: norm(a.innerText).slice(0, 120) });
  }
  return out;
}

// ------------------------------------------------------------------ actions

const actions = {
  status() {
    const t = temporaryState();
    return {
      pageId: PAGE_ID, url: location.href, title: document.title, provider: "gemini",
      ready: !!editor() && !!$(G.modeButton), running: running(),
      turns: turns().length, modelTurns: modelTurns().length,
      attachments: chips().length, hidden: document.hidden,
      temporary: t.state, errors: visibleErrors(), model: currentMode().id, slot: slotMark(),
    };
  },

  mark({ slot }) {
    try { sessionStorage.setItem(SLOT_KEY, slot); } catch { /* storage blocked */ }
    return true;
  },

  async models() {
    const opts = modeOptions(await openModeMenu());
    await closeMenus();
    return opts.filter((o) => !o.locked).map((o) => ({ id: o.id, name: o.name }));
  },

  async scan() {
    const opts = modeOptions(await openModeMenu());
    await closeMenus();
    const sub = await openThinkingMenu();
    const levels = (sub || []).map((i) => THINKING.find((t) => lower(i.innerText).startsWith(lower(t)))).filter(Boolean);
    const checkedLevel = (sub || []).find((i) => i.getAttribute("aria-checked") === "true");
    const checkedName = checkedLevel ? THINKING.find((t) => lower(checkedLevel.innerText).startsWith(lower(t))) : null;
    await closeMenus();
    const mode = currentMode();
    const level = checkedName || mode.thinking;
    const controls = levels.length ? [{ key: "select:Thinking level", kind: "select", label: "Thinking level",
      value: level || levels[0], options: levels }] : [];
    const locked = opts.filter((o) => o.locked).map((o) => o.name);
    return { model: { id: mode.id, name: mode.name }, system: null, controls, temporary: temporaryState().state,
      warnings: locked.length ? [`Not in your plan here: ${locked.join(", ")}`] : [] };
  },

  async apply(settings) {
    await closeMenus();
    if (running()) throw new DriverError("busy", "Gemini is answering; can't change settings now");
    const warnings = [], changed = [];
    if (settings.model && await setMode(settings.model)) changed.push("model");
    for (const [k, v] of Object.entries(settings.controls || {})) {
      if (v === null || v === undefined) continue;
      if (k === "select:Thinking level") {
        try { if (await setThinking(v)) changed.push("Thinking level"); }
        catch (e) { warnings.push(e.message.replace(/^\[\w+\]\s*/, "")); }
      } else {
        warnings.push(`"${k.split(":").slice(1).join(":")}" isn't a setting in the Gemini app`);
      }
    }
    return { warnings, changed, model: currentMode().id };
  },

  async ensureTemporary({ click = true } = {}) {
    let t = temporaryState();
    if (t.state === "off" && click && t.el) {
      if (turns().length) throw pageError("this conversation isn't temporary; start a new chat first");
      t.el.click();
      await until(() => temporaryState().state === "on", 4000);
      t = temporaryState();
    }
    return { state: t.state, found: t.state !== "unknown", label: "Temporary chat" };
  },

  async newChat() {
    await closeMenus();
    if (running()) {
      stopButton()?.click();
      await until(() => !running(), 10000, () => pageError("Gemini didn't stop answering"));
    }
    if (!turns().length && !chips().length) { await clearComposer(); return false; }
    const link = $$("a, button").find((e) => visible(e) && /^new chat$/i.test(norm(e.getAttribute("aria-label") || e.innerText)) &&
      !e.closest(G.dialog));
    if (!link) throw pageError("the New chat button isn't on the page");
    link.click();
    const dialog = await until(() => $$(G.dialog).find(visible), 2500);
    if (dialog) {
      // "Create a new chat and delete this one?" animates in; its buttons come a moment later.
      const go = await until(() => $$("button", dialog).find((b) => /^new chat$/i.test(norm(b.innerText)) && visible(b)), 3000);
      if (!go) throw pageError("the New chat confirmation has no New chat button");
      go.click();
    }
    await until(() => !turns().length, 10000, () => pageError("New chat didn't empty the conversation"));
    await until(() => !$$(G.dialog).some(visible), 3000);
    await until(() => editor() && $(G.modeButton), 5000);
    await clearComposer();
    return true;
  },

  async startRun({ text, files = [] }) {
    await closeMenus();
    if (running()) throw new DriverError("busy", "Gemini is already answering");
    await clearComposer();
    await attach(files);
    await typeText(text);
    const send = await until(() => {
      const b = $$(G.send).find(visible);
      return b && !b.disabled && b.getAttribute("aria-disabled") !== "true" && b;
    }, 15000, () => pageError("Send stays disabled"));
    const preErrors = visibleErrors();
    const before = modelTurns().length;
    const userBefore = $$(G.userTurn).length;
    send.click();
    const started = await until(() => running() || modelTurns().length > before || $$(G.userTurn).length > userBefore ||
      visibleErrors().some((e) => !preErrors.includes(e)), 20000);
    const errors = visibleErrors().filter((e) => !preErrors.includes(e));
    if (!started) throw pageError("Gemini didn't start answering within 20 seconds");
    return { pageId: PAGE_ID, before, preErrors, started: running() || modelTurns().length > before || $$(G.userTurn).length > userBefore, errors };
  },

  poll({ before }) {
    const list = modelTurns().slice(before);
    const reads = list.map((t) => cachedRead(t, (x) => ({ answer: answerOf(x), html: turnHtml(x),
      chars: norm(markdownOf(x)?.innerText).length })));
    const answers = reads.map((r) => r.answer).filter((a) => a.text);
    const last = list.at(-1);
    const text = answers.map((a) => a.text).join("\n\n");
    const err = list.map(turnError).find(Boolean) || null;
    return {
      pageId: PAGE_ID, running: running(), modelTurns: modelTurns().length,
      hasTurn: list.length > 0, newTurns: list.length,
      text: err && answers.length === 1 && norm(answers[0].text) === norm(err) ? "" : text,
      plain: answers.length === 1 ? answers[0].plain : text, via: answers.map((a) => a.via).join("+") || null,
      turnError: err, calls: [], awaitingResponse: false,
      turnChars: reads.reduce((n, r) => n + r.chars, 0), thoughtChars: 0,
      errors: visibleErrors(), hidden: document.hidden,
      finished: !!last && turnComplete(last), runTimes: false, queued: false,
      sources: last ? sourcesOf(last) : [],
      // The server reads the answer from these (server/pages.py); the fields above are a fallback.
      turns: reads.map((r) => r.html),
    };
  },

  thoughts() {
    return { text: "", expanded: 0, found: false };
  },

  // The usage page (gemini.google.com/usage): "Current usage · 5% used · Resets at 7:48 PM",
  // "Weekly limit · Resets Dec 8 at 11:48 PM · 0% used". Its classes are generated, so it is
  // read from its text: each heading with its "N% used" and "Resets …" lines. The server turns
  // the reset texts into times.
  async usage() {
    if (!/\/usage\b/.test(location.pathname)) throw pageError("this isn't the Gemini usage page");
    const text = await until(() => { const t = document.body.innerText || ""; return /\d+(?:\.\d+)?%\s*used/i.test(t) && t; }, 20000,
      () => pageError("the usage page didn't show any usage"));
    const lines = text.split("\n").map(norm).filter(Boolean);
    const start = lines.findIndex((l) => /^usage limits$/i.test(l));
    const body = lines.slice(start >= 0 ? start + 1 : 0);
    const limits = [];
    let cur = null;
    const push = () => { if (cur && cur.percent != null) limits.push(cur); cur = null; };
    for (const l of body) {
      const pct = l.match(/^(\d+(?:\.\d+)?)\s*%\s*used$/i);
      if (pct) { (cur ||= { name: "Usage" }).percent = Number(pct[1]); continue; }
      if (/^resets?\b/i.test(l)) { (cur ||= { name: "Usage" }).resets = l; continue; }
      if (/^(usage settings|extra usage)$/i.test(l)) { push(); break; }
      if (l.length < 40 && /(usage|limit)/i.test(l) && !/\b(get|upgrade|more)\b/i.test(l)) {
        if (cur?.percent != null) push();
        cur = { name: l };
      }
    }
    push();
    return { plan: body.find((l) => /^(plus|pro|ultra|free)$/i.test(l)) || null,
      updated: body.find((l) => /^updated\b/i.test(l)) || null, limits };
  },

  respond() {
    throw configError("the Gemini app has no function calling");
  },

  dump({ before }) {
    return {
      url: location.href, at: new Date().toISOString(), running: running(), errors: visibleErrors(),
      modelTurnsFromRun: modelTurns().slice(before).map((t) => ({ read: answerOf(t), turnError: turnError(t),
        html: t.outerHTML.slice(0, 300000) })),
    };
  },

  // Images the model made in its answer (image generation), as files for the server to save.
  // They're blob: images of the page: read the bytes, or draw them if that fails.
  async grabImages({ before = 0, selector } = {}) {
    const turn = modelTurns().slice(before).at(-1);
    if (!turn) return { images: [] };
    const out = [];
    for (const img of $$(selector || G.generatedImage, turn)) {
      if (!img.complete) await until(() => img.complete, 15000).catch(() => {});
      let blob = null;
      try { blob = await (await fetch(img.currentSrc || img.src)).blob(); } catch { blob = null; }
      if (!blob || !blob.size) {
        try {
          const c = document.createElement("canvas");
          c.width = img.naturalWidth; c.height = img.naturalHeight;
          c.getContext("2d").drawImage(img, 0, 0);
          blob = await new Promise((res) => c.toBlob(res, "image/png"));
        } catch { blob = null; }
      }
      if (!blob) continue;
      const b64 = await new Promise((res) => { const r = new FileReader(); r.onload = () => res(String(r.result).split(",")[1]); r.readAsDataURL(blob); });
      out.push({ type: blob.type || "image/png", b64, alt: img.alt || "", width: img.naturalWidth, height: img.naturalHeight });
    }
    return { images: out };
  },

  // Clicks something in the last answer the server names (e.g. "Try again without interactive
  // quiz"), so what to click stays a server matter.
  async clickInTurn({ before = 0, selector, text } = {}) {
    const turn = modelTurns().slice(before).at(-1);
    const el = turn && $$(selector, turn).find((e) => !text || norm(e.innerText).includes(text));
    if (!el) return { clicked: false };
    // Never feedback, whatever the server asks: nothing in the action bar, no thumbs.
    const label = `${el.getAttribute("aria-label") || ""} ${el.getAttribute("mattooltip") || ""} ${el.closest("[data-test-id]")?.getAttribute("data-test-id") || ""}`;
    if (el.closest("message-actions, .response-footer") || /thumb|feedback|good response|bad response|report|share/i.test(label)) {
      return { clicked: false, refused: "That is in the answer's action bar or is feedback, which is never clicked" };
    }
    el.click();
    return { clicked: true };
  },

  async stop() {
    if (!running()) return false;
    stopButton()?.click();
    await until(() => !running(), 10000, () => pageError("Gemini didn't stop answering"));
    return true;
  },

  probe() {
    const d = (el) => ({ tag: el.tagName.toLowerCase(), aria: el.getAttribute("aria-label"),
      test: el.getAttribute("data-test-id"), text: norm(el.innerText).slice(0, 80) });
    return {
      url: location.href, pageId: PAGE_ID, provider: "gemini",
      counts: Object.fromEntries(Object.entries(G).map(([k, v]) => [k, $$(v).length])),
      temporary: (({ el, ...r }) => r)(temporaryState()), mode: currentMode(), errors: visibleErrors(),
      buttons: $$("button").filter(visible).filter((b) => !b.closest(G.modelTurn)).slice(0, 60).map(d),
      lastTurnHTML: modelTurns().at(-1)?.outerHTML.slice(0, 6000) || null,
    };
  },
};

// The server can override any entry of G (page-config.json): a renamed element on the page then
// needs no new extension.
const BUILT_IN = { ...G };
function configure(cfg) {
  Object.assign(G, BUILT_IN);  // an override that's gone takes the built-in value again
  for (const [k, v] of Object.entries(cfg?.gemini?.selectors || {})) if (typeof v === "string") G[k] = v;
  return true;
}
browser.runtime.sendMessage({ type: "get-config" }).then(configure).catch(() => {});
actions.configure = configure;

browser.runtime.onMessage.addListener((msg) => {
  const fn = actions[msg?.action];
  if (!fn) return Promise.reject(new Error(`[config] unknown action: ${msg?.action}`));
  return Promise.resolve()
    .then(() => fn(msg.args ?? {}))
    .catch((e) => {
      const m = String(e?.message ?? e);
      throw new Error(/^\[\w+\]/.test(m) ? m : `[page] ${m}`);
    });
});

browser.runtime.sendMessage({
  type: "event", event: "page_loaded",
  data: { pageId: PAGE_ID, url: location.href, title: document.title, provider: "gemini" },
}).catch(() => {});
