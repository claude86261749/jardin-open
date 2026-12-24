// Jardin: the UI. All data comes from and goes to the local server; drafts are
// also kept in this browser (localStorage) so nothing you type is lost.
"use strict";

// ------------------------------------------------------------------ helpers

function h(tag, attrs = {}, ...children) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v === null || v === undefined || v === false) continue;
    if (k === "class") el.className = v;
    else if (k === "html") el.innerHTML = v; // only ever used with MD.render output or icons
    else if (k.startsWith("on")) el.addEventListener(k.slice(2), v);
    else if (k === "value") el.value = v;
    else if (k === "checked") el.checked = !!v;
    else el.setAttribute(k, v === true ? "" : v);
  }
  for (const c of children.flat(Infinity)) {
    if (c === null || c === undefined || c === false) continue;
    el.append(c instanceof Node ? c : String(c));
  }
  // Stacked list rows keep the actual desktop column labels.
  if (tag === "table" && el.matches(".list:not(.usage-table)") && el.tHead?.rows.length) {
    const labels = [...el.tHead.rows[0].cells].map((th) => th.textContent.trim());
    for (const body of el.tBodies) for (const row of body.rows) {
      for (const cell of row.cells) cell.dataset.column = labels[cell.cellIndex] || "";
    }
    el.classList.add("stackable");
  }
  return el;
}
const $ = (sel, root = document) => root.querySelector(sel);
const $$ = (sel, root = document) => [...root.querySelectorAll(sel)];

function fill(el, ...kids) {
  el.replaceChildren(...kids.flat(Infinity).filter((k) => k !== null && k !== undefined && k !== false));
}

const ICONS = {
  plus: "M19 13h-6v6h-2v-6H5v-2h6V5h2v6h6z",
  alarm: "M22 5.72l-4.6-3.86-1.29 1.53 4.6 3.86L22 5.72zM7.88 3.39L6.6 1.86 2 5.71l1.29 1.53 4.59-3.85zM12.5 8H11v6l4.75 2.85.75-1.23-4-2.37V8zM12 4c-4.97 0-9 4.03-9 9s4.02 9 9 9c4.97 0 9-4.03 9-9s-4.03-9-9-9zm0 16c-3.87 0-7-3.13-7-7s3.13-7 7-7 7 3.13 7 7-3.13 7-7 7z",
  send: "M4 12l1.41 1.41L11 7.83V20h2V7.83l5.58 5.59L20 12l-8-8-8 8z",
  stop: "M7 7h10v10H7z",
  copy: "M16 1H4a2 2 0 0 0-2 2v14h2V3h12V1zm3 4H8a2 2 0 0 0-2 2v14c0 1.1.9 2 2 2h11a2 2 0 0 0 2-2V7a2 2 0 0 0-2-2zm0 16H8V7h11v14z",
  check: "M9 16.2L4.8 12l-1.4 1.4L9 19 21 7l-1.4-1.4L9 16.2z",
  refresh: "M17.65 6.35A7.96 7.96 0 0 0 12 4a8 8 0 1 0 7.73 10h-2.08A6 6 0 1 1 12 6c1.66 0 3.14.69 4.22 1.78L13 11h7V4l-2.35 2.35z",
  edit: "M3 17.25V21h3.75L17.81 9.94l-3.75-3.75L3 17.25zM20.71 7.04a1 1 0 0 0 0-1.41l-2.34-2.34a1 1 0 0 0-1.41 0l-1.83 1.83 3.75 3.75 1.83-1.83z",
  trash: "M6 19a2 2 0 0 0 2 2h8a2 2 0 0 0 2-2V7H6v12zM19 4h-3.5l-1-1h-5l-1 1H5v2h14V4z",
  attach: "M16.5 6v11.5a4 4 0 0 1-8 0V5a2.5 2.5 0 0 1 5 0v10.5a1 1 0 0 1-2 0V6H10v9.5a2.5 2.5 0 0 0 5 0V5a4 4 0 0 0-8 0v12.5a5.5 5.5 0 0 0 11 0V6h-1.5z",
  close: "M19 6.41L17.59 5 12 10.59 6.41 5 5 6.41 10.59 12 5 17.59 6.41 19 12 13.41 17.59 19 19 17.59 13.41 12z",
  spark: "M12 2c.4 4.9 5.1 9.6 10 10-4.9.4-9.6 5.1-10 10-.4-4.9-5.1-9.6-10-10 4.9-.4 9.6-5.1 10-10z",
  tune: "M3 17v2h6v-2H3zM3 5v2h10V5H3zm10 16v-2h8v-2h-8v-2h-2v6h2zM7 9v2H3v2h4v2h2V9H7zm14 4v-2H11v2h10zm-6-4h2V7h4V5h-4V3h-2v6z",
  menu: "M3 18h18v-2H3v2zm0-5h18v-2H3v2zm0-7v2h18V6H3z",
  down: "M20 12l-1.41-1.41L13 16.17V4h-2v12.17l-5.58-5.59L4 12l8 8 8-8z",
  file: "M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8l-6-6zm4 18H6V4h7v5h5v11z",
  fork: "M14 4l2.29 2.29-2.88 2.88 1.42 1.42 2.88-2.88L20 10V4h-6zm-4 0H4v6l2.29-2.29 4.71 4.7V20h2v-8.41l-5.29-5.3L10 4z",
  upload: "M5 20h14v-2H5v2zm0-10h4v6h6v-6h4l-7-7-7 7z",
  download: "M19 9h-4V3H9v6H5l7 7 7-7zM5 18v2h14v-2H5z",
  school: "M5 13.18v4L12 21l7-3.82v-4L12 17l-7-3.82zM12 3L1 9l11 6 9-4.91V17h2V9L12 3z",
  article: "M19 3H5c-1.1 0-2 .9-2 2v14c0 1.1.9 2 2 2h14c1.1 0 2-.9 2-2V5c0-1.1-.9-2-2-2zm-5 14H7v-2h7v2zm3-4H7v-2h10v2zm0-4H7V7h10v2z",
  sun: "M12 7a5 5 0 1 0 0 10 5 5 0 0 0 0-10zM2 13h2a1 1 0 0 0 0-2H2a1 1 0 0 0 0 2zm18 0h2a1 1 0 0 0 0-2h-2a1 1 0 0 0 0 2zM11 2v2a1 1 0 0 0 2 0V2a1 1 0 0 0-2 0zm0 18v2a1 1 0 0 0 2 0v-2a1 1 0 0 0-2 0zM5.99 4.58a1 1 0 0 0-1.41 1.41l1.06 1.06a1 1 0 0 0 1.41-1.41L5.99 4.58zm12.37 12.37a1 1 0 0 0-1.41 1.41l1.06 1.06a1 1 0 0 0 1.41-1.41l-1.06-1.06zm1.06-10.96a1 1 0 0 0-1.41-1.41l-1.06 1.06a1 1 0 0 0 1.41 1.41l1.06-1.06zM7.05 18.36a1 1 0 0 0-1.41-1.41l-1.06 1.06a1 1 0 0 0 1.41 1.41l1.06-1.06z",
  moon: "M12 3a9 9 0 1 0 9 9c0-.46-.04-.92-.1-1.36a5.39 5.39 0 0 1-4.4 2.26 5.4 5.4 0 0 1-3.14-9.8c-.44-.06-.9-.1-1.36-.1z",
  contrast: "M12 22a10 10 0 1 0 0-20 10 10 0 0 0 0 20zm1-17.93a8 8 0 0 1 0 15.86V4.07z",
  reader: "M21 4H3a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2h18a2 2 0 0 0 2-2V6a2 2 0 0 0-2-2zm0 15h-9V6h9v13zm-8-9.5h7V11h-7V9.5zm0 2.5h7v1.5h-7V12zm0 2.5h7V16h-7v-1.5z",
  tab: "M19 19H5V5h7V3H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14c1.1 0 2-.9 2-2v-7h-2v7zM14 3v2h3.59l-9.83 9.83 1.41 1.41L19 6.41V10h2V3h-7z",
};
function icon(name) {
  const s = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  s.setAttribute("viewBox", "0 0 24 24");
  s.setAttribute("aria-hidden", "true");
  const p = document.createElementNS("http://www.w3.org/2000/svg", "path");
  p.setAttribute("d", ICONS[name]);
  s.append(p);
  return s;
}
function iconButton(name, title, onclick, cls = "") {
  return h("button", { class: `icon ${cls}`, title, "aria-label": title, onclick }, icon(name));
}

// Every URL of the app is relative to the page (api/..., static/..., ws/...), never to the
// site's root: so the app works the same at http://127.0.0.1:8787/ and behind a proxy that
// serves it under a path of its own, such as https://example.com/studio/.
function wsUrl(path) {
  const u = new URL(path, location.href);
  u.protocol = u.protocol === "https:" ? "wss:" : "ws:";
  u.hash = "";
  return u.href;
}

async function api(method, path, body, raw = false, signal) {
  const opts = { method, headers: {}, signal };
  if (body !== undefined) {
    opts.headers["Content-Type"] = "application/json";
    opts.body = JSON.stringify(body);
  }
  let res;
  try { res = await fetch(path, opts); }
  catch { throw new Error("The local server isn't reachable. Is it running?"); }
  if (raw) return res;
  const text = await res.text();
  let data = null;
  try { data = text ? JSON.parse(text) : null; } catch { data = { detail: text }; }
  if (!res.ok) throw new Error(data?.detail || `${res.status} ${res.statusText}`);
  return data;
}

function toast(text, { bad = false, ms = 3200 } = {}) {
  const t = h("div", { class: `toast${bad ? " bad" : ""}`, role: "status" }, text);
  $("#toasts").append(t);
  setTimeout(() => { t.classList.add("out"); setTimeout(() => t.remove(), 250); }, ms);
}
function fail(e) { console.error(e); toast(e.message || String(e), { bad: true, ms: 6000 }); }

function ago(ts) {
  const s = Math.max(0, Math.round(Date.now() / 1000 - ts));
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m ${String(s % 60).padStart(2, "0")}s`;
  return `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`;
}

function store(key, value) {
  try {
    if (value === undefined) return JSON.parse(localStorage.getItem(key) ?? "null");
    if (value === null) localStorage.removeItem(key);
    else localStorage.setItem(key, JSON.stringify(value));
  } catch { return null; }
  return value;
}

// A debounced call that can also be run at once (before leaving a page, say).
function debounce(fn, ms) {
  let t = null, args = null;
  const run = () => { const a = args; t = null; args = null; if (a) return fn(...a); };
  const d = (...a) => { args = a; clearTimeout(t); t = setTimeout(run, ms); };
  d.flush = () => { clearTimeout(t); return run(); };
  return d;
}

async function copyText(text) {
  try { await navigator.clipboard.writeText(text); }
  catch {
    const ta = h("textarea", { value: text, style: "position:fixed;opacity:0" });
    document.body.append(ta); ta.select(); document.execCommand("copy"); ta.remove();
  }
}

// ------------------------------------------------------------------ state

const S = {
  chats: new Map(),
  batches: new Map(),
  providers: {},          // provider -> {label, capabilities, defaults}
  runner: {},
  runnerDefaults: {},
  status: {},
  view: { kind: "new", id: null },
  chat: null,             // the open chat (for a new chat: {id: null, ...}), with messages
  cache: new Map(),       // chat id -> chat with messages, for instant switching
  partials: {},
  partialCalls: {},
  functions: { functions: [], errors: [], folder: "", toolsets: [] },
  editing: null,          // id of the user message being edited
  expanded: new Set(store("expandedBatches") || []),
  search: "",
};

const PROVIDER_LABEL = { aistudio: "AI Studio", gemini: "Gemini app" };
const STATE_LABEL = {
  running: "Running", retrying: "Retrying", queued: "Queued", done: "Done",
  failed: "Failed", cancelled: "Cancelled", empty: "Empty", held: "Not started",
};
const FUNCTION_SWITCH = "Function calling";
const TEXT_SWITCHES = { "Structured outputs": "JSON schema", [FUNCTION_SWITCH]: "Function declarations (JSON)" };

const providerOf = (settings) => (settings?.provider === "gemini" ? "gemini" : "aistudio");
const capsOf = (p) => S.providers[p]?.capabilities || null;
const defaultsOf = (p) => S.providers[p]?.defaults || null;

function modelName(id, provider) {
  if (!id) return provider === "gemini" ? "Gemini" : "Model";
  const m = (capsOf(provider)?.models || []).find((x) => x.id === id);
  const name = (m?.name || "").replace(/\s*\(.*\)$/, "").replace(id, "").trim();
  if (name) return provider === "gemini" && /^\d/.test(name) ? `Gemini ${name}` : name;
  if (id === "auto") return "Gemini (Auto)";
  return id.replace(/^gemini-/, "Gemini ").replace(/-/g, " ").replace(/\b([a-z])/g, (c) => c.toUpperCase());
}

// ------------------------------------------------------------------ drafts (never lost)

const Drafts = {
  key: (id) => `draft:${id || "new"}`,
  get(id) { const d = store(this.key(id)); return { text: d?.text || "", files: d?.files || [] }; },
  set(id, d) { store(this.key(id), d.text || d.files.length ? { text: d.text, files: d.files } : null); },
};

function newChatSettings() {
  const saved = store("newSettings");
  if (saved) return saved;
  const p = store("lastProvider") || "aistudio";
  return freshSettings(p);
}

function freshSettings(p, keep = {}) {
  const d = structuredClone(defaultsOf(p) || {});
  return { provider: p, model: d.model ?? null, system: keep.system ?? d.system ?? "",
    controls: d.controls || {}, texts: d.texts || {}, functions: d.functions || [] };
}

// ------------------------------------------------------------------ boot & live updates

function applyBootstrap(b) {
  S.chats = new Map(b.chats.map((c) => [c.id, c]));
  S.batches = new Map(b.batches.map((x) => [x.id, x]));
  S.providers = b.providers || { aistudio: { label: "AI Studio", capabilities: b.capabilities, defaults: b.defaults } };
  S.runner = b.runner;
  S.runnerDefaults = b.runnerDefaults;
  S.status = b.status;
  S.functions = b.functions || S.functions;
  S.skills = b.skills || [];
}

async function boot() {
  applyBootstrap(await api("GET", "api/bootstrap"));
  renderSidebar();
  await route();
}

// After the connection comes back: refresh everything, but keep what's on screen (and typed).
async function refresh() {
  applyBootstrap(await api("GET", "api/bootstrap"));
  renderSidebar();
  renderTopbar();
  renderSettings();
  if (S.view.kind === "chat" && S.view.id) await loadChat(S.view.id);
}

let wsDown = false;
let wsRetryDelay = 1500;
function connect() {
  const ws = new WebSocket(wsUrl("ws/ui"));
  ws.onopen = () => {
    wsRetryDelay = 1500;
    if (wsDown) { wsDown = false; S.status = { ...S.status, serverDown: false }; refresh().catch(fail); }
  };
  ws.onmessage = (ev) => { try { onEvent(JSON.parse(ev.data)); } catch (e) { console.error(e); } };
  ws.onclose = () => {
    if (!wsDown) { wsDown = true; S.status = { ...S.status, serverDown: true }; renderTopbar(); }
    const delay = wsRetryDelay;
    wsRetryDelay = Math.min(15000, Math.round(wsRetryDelay * 1.8));
    setTimeout(connect, delay);
  };
}

// Touch screens: Enter makes a new line (there's no Shift), the button sends; a long press
// shows what a button does (its tooltip).
const TOUCH = window.matchMedia("(pointer: coarse)").matches;
const phone = matchMedia("(max-width: 600px)");
phone.addEventListener("change", () => { closePopover(); renderTopbar(); });
// iOS resizes the visual viewport, not 100dvh, when its keyboard appears.
if (window.visualViewport) {
  const vv = window.visualViewport;
  const fit = () => {
    const style = document.documentElement.style;
    if (vv.scale !== 1 || (!TOUCH && !phone.matches)) {
      style.removeProperty("--visible-h"); style.removeProperty("--visible-y"); return;
    }
    style.setProperty("--visible-h", `${vv.height}px`);
    style.setProperty("--visible-y", `${vv.offsetTop}px`);
  };
  vv.addEventListener("resize", fit);
  vv.addEventListener("scroll", fit);
  fit();
}
if (TOUCH) {
  document.documentElement.classList.add("touch");
  let pressTimer = 0;
  document.addEventListener("touchstart", (e) => {
    const el = e.target.closest?.("[title], [aria-label]");
    clearTimeout(pressTimer);
    if (!el || el.matches("input, textarea")) return;
    pressTimer = setTimeout(() => toast(el.getAttribute("title") || el.getAttribute("aria-label"), { ms: 2200 }), 550);
  }, { passive: true });
  for (const t of ["touchend", "touchmove", "touchcancel"]) document.addEventListener(t, () => clearTimeout(pressTimer), { passive: true });
}

function onEvent(e) {
  switch (e.type) {
    case "status": {
      const was = `${S.status.state}|${S.status.current}`;
      S.status = e.status;
      updateStatusPill();
      renderSidebarSoon();
      if (`${S.status.state}|${S.status.current}` !== was) renderMessages();
      if (S.view.kind === "chat" || S.view.kind === "new") renderTopbarSoon();
      break;
    }
    case "chat":
      S.chats.set(e.chat.id, e.chat);
      renderSidebarSoon();
      if (S.chat?.id === e.chat.id && S.chat.title !== e.chat.title) { S.chat.title = e.chat.title; renderTopbar(); }
      break;
    case "chats":
      S.chats = new Map(e.chats.map((c) => [c.id, c]));
      renderSidebarSoon();
      break;
    case "chat_deleted":
      S.chats.delete(e.id);
      S.cache.delete(e.id);
      store(Drafts.key(e.id), null);
      renderSidebarSoon();
      if (S.chat?.id === e.id) location.hash = "#new";
      break;
    case "chat_reload":
      if (S.chat?.id === e.id) loadChat(e.id).catch(fail);
      break;
    case "message": {
      const m = e.message;
      if (m.status !== "running") { delete S.partials[m.id]; delete S.partialCalls[m.id]; }
      const c = S.cache.get(m.chat_id);
      if (c) {
        const i = c.messages.findIndex((x) => x.id === m.id);
        if (i >= 0) c.messages[i] = m; else c.messages.push(m);
        c.messages.sort((a, b) => a.seq - b.seq);
      }
      if (S.chat?.id === m.chat_id) renderMessages();
      if (S.view.kind === "usage" && ["done", "failed", "cancelled"].includes(m.status)) reloadUsageSoon();
      break;
    }
    case "partial":
      S.partials[e.id] = e.text;
      S.partialCalls[e.id] = e.calls || [];
      updatePartial(e.id);
      break;
    case "caps":
      if (e.providers) S.providers = e.providers;
      renderSettings();
      break;
    case "runner":
      S.runner = e.runner;
      updateStatusPill();
      break;
    case "batch":
      S.batches.set(e.batch.id, e.batch);
      renderSidebarSoon();
      if (S.view.kind === "batch" && S.view.id === e.batch.id) refreshBatchSoon();
      break;
    case "functions":
      S.functions = e.functions;
      renderSettings();
      renderTools();
      break;
    case "skills":
      S.skills = e.skills;
      renderSettings();
      break;
    case "files":
      S.recentFiles = null;  // fetched again when the attach menu opens
      break;
    case "code": case "code_deleted": case "code_accounts": case "code_projects": case "github": case "colab": case "google":
      if (typeof Code !== "undefined") Code.onEvent(e);
      break;
    case "batch_deleted":
      S.batches.delete(e.id);
      renderSidebarSoon();
      if (S.view.kind === "batch" && S.view.id === e.id) location.hash = "#new";
      break;
  }
}

// ------------------------------------------------------------------ routing

async function route() {
  flushPending();
  const [kind, id] = location.hash.replace(/^#\/?/, "").split("/");
  document.getElementById("app").classList.remove("show-side");
  if (window.innerWidth <= 780) toggleSettings(false);
  closePopover();
  S.editing = null;
  if (typeof Code !== "undefined") {
    if (Code.VIEWS.has(kind)) { store("lastCodeHash", location.hash); return Code.route(kind, id); }
    CodeChat.leave();
    Code.closeTerminal();
    if (kind !== "usage") Code.setMode("chat");
  }
  if (kind === "chat" && id) return openChat(id);
  if (kind === "batch" && id) return openBatch(id);
  if (kind === "usage") return openUsage();
  if (kind === "tools" || kind === "settings") {
    // Old links: open Settings over the previous page.
    history.replaceState(null, "", S.lastHash || "#new");
    if (!S.lastHash) { S.lastHash = "#new"; await openNew(); }
    return openPrefs(kind === "tools" ? "tools" : id);
  }
  S.lastHash = location.hash;
  return openNew();
}

window.addEventListener("hashchange", () => { closeReader(false); route().catch(fail); });

function flushPending() {
  saveSettingsSoon.flush();
  saveBatchSoon.flush();
  saveDefaultsSoon.flush();
  saveDraftSoon.flush();
}
window.addEventListener("beforeunload", flushPending);
document.addEventListener("visibilitychange", () => { if (document.hidden) flushPending(); });

// ------------------------------------------------------------------ sidebar

const renderSidebarSoon = debounce(() => renderSidebar(), 80);

function hotTabs() {
  const map = {};
  for (const t of S.status.tabs || []) if (t.chat_id) map[t.chat_id] = t.id;
  return map;
}

function stateIcon(state) {
  if (state === "running") return h("span", { class: "state-icon", title: "Running" }, h("span", { class: "spinner", style: "width:12px;height:12px" }));
  if (["queued", "retrying", "failed", "held"].includes(state)) return h("span", { class: "state-icon", title: STATE_LABEL[state] }, h("span", { class: `dot ${state}` }));
  return null;
}

function chatItem(c, sub = false) {
  const active = S.view.kind === "chat" && S.view.id === c.id;
  return h("button", {
    class: `chat-item${active ? " active" : ""}${sub ? " sub" : ""}`,
    title: `${c.title} · ${PROVIDER_LABEL[c.provider] || "AI Studio"} · ${STATE_LABEL[c.state] || c.state}`,
    onclick: () => { location.hash = `#chat/${c.id}`; },
  },
  h("span", { class: "title" }, c.title),
  c.provider === "gemini" ? h("span", { class: "tag gemini" }, "Gemini") : null,
  stateIcon(c.state));
}

function dayGroup(ts) {
  const d = new Date(ts * 1000), now = new Date();
  const start = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime() / 1000;
  if (ts >= start) return "Today";
  if (ts >= start - 86400) return "Yesterday";
  if (ts >= start - 7 * 86400) return "Previous 7 days";
  if (ts >= start - 30 * 86400) return "Previous 30 days";
  return d.toLocaleDateString(undefined, { month: "long", year: "numeric" });
}

function renderSidebar() {
  document.getElementById("open-usage")?.classList.toggle("active", S.view.kind === "usage");
  if (typeof Code !== "undefined" && Code.mode() === "code") return Code.renderSidebar();
  const list = document.getElementById("chat-list");
  const q = S.search.trim().toLowerCase();
  const chats = [...S.chats.values()].filter((c) => !q || c.title.toLowerCase().includes(q));
  const own = chats.filter((c) => !c.batch_id).sort((a, b) => (b.updated || b.created) - (a.updated || a.created));
  const nodes = [];
  let group = null;
  for (const c of own) {
    const g = dayGroup(c.updated || c.created || 0);
    if (g !== group) { group = g; nodes.push(h("div", { class: "group-title" }, g)); }
    nodes.push(chatItem(c));
  }
  if (!own.length) {
    nodes.push(q || S.chats.size ? h("div", { class: "list-empty" }, q ? "No chats match" : "Your chats appear here")
      : h("div", { class: "list-empty" }, "No chats yet. Your chats appear here."));
  }

  const batches = [...S.batches.values()].sort((a, b) => b.created - a.created);
  if (batches.length) nodes.push(h("div", { class: "group-title" }, "Batches"));
  for (const b of batches) {
    const subs = chats.filter((c) => c.batch_id === b.id).sort((x, y) => (x.batch_conv || "").localeCompare(y.batch_conv || ""));
    if (q && !subs.length && !b.title.toLowerCase().includes(q)) continue;
    const open = S.expanded.has(b.id) || (q && subs.length);
    const active = S.view.kind === "batch" && S.view.id === b.id;
    nodes.push(h("button", {
      class: `batch-head${active ? " active" : ""}`,
      onclick: (ev) => {
        if (ev.target.closest(".caret") || active) {
          S.expanded.has(b.id) ? S.expanded.delete(b.id) : S.expanded.add(b.id);
          store("expandedBatches", [...S.expanded]);
          renderSidebar();
        }
        if (!ev.target.closest(".caret")) location.hash = `#batch/${b.id}`;
      },
    },
    h("span", { class: `caret${open ? " open" : ""}` }, "›"),
    h("span", { class: "title", style: "flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap" }, b.title),
    stateIcon(batchState(b)),
    h("span", { class: "count" }, `${b.counts.done || 0}/${b.counts.total}`)));
    if (open) nodes.push(subs.map((c) => chatItem(c, true)));
  }
  const scroll = list.scrollTop;
  fill(list, ...nodes.flat());
  list.scrollTop = scroll;
}

function batchState(b) {
  const c = b.counts;
  if (c.running) return "running";
  if (c.queued || c.retrying) return "queued";
  if (c.held) return "held";
  if (c.failed) return "failed";
  return "done";
}

// ------------------------------------------------------------------ top bar & status

const renderTopbarSoon = debounce(() => renderTopbar(), 100);

function statusInfo() {
  const st = S.status || {};
  if (st.serverDown) return { cls: "bad", text: "Server not reachable", detail: "Reconnecting…" };
  if (!st.bridge) return { cls: "bad", text: "Extension not connected", detail: "Start Firefox with the extension (nix run .#plugin)." };
  if (st.state === "running") return { cls: "busy", text: "Running", detail: st.detail };
  if (st.state === "queued") return { cls: "warn busy", text: "Queued by AI Studio", detail: st.detail };
  if (st.state === "scanning") return { cls: "busy", text: "Reading settings", detail: st.detail };
  if (st.state === "paused") return { cls: "warn", text: "Queue paused", detail: "Nothing runs until you resume." };
  const limited = Object.entries(st.limits || {});
  if (limited.length) return { cls: "warn", text: `Usage limit · ${limited.map(([p]) => PROVIDER_LABEL[p]).join(", ")}`,
    detail: limited.map(([p, l]) => `${PROVIDER_LABEL[p]} resets ${l.when}`).join("; ") };
  if (st.state === "cooldown" || st.state === "waiting") return { cls: "warn", text: "Waiting to retry", detail: st.detail };
  return { cls: "", text: "Ready", detail: st.detail || "" };
}

function updateStatusPill() {
  const el = $("#status-pill");
  if (!el) return renderTopbar();
  const i = statusInfo();
  el.className = `status-pill ${i.cls}`;
  el.title = i.detail || "";
  fill(el, h("span", { class: "lamp" }), i.text);
  if ($(".popover.status")) showStatus(true);
}

function renderTopbar() {
  const bar = document.getElementById("topbar");
  const nodes = [iconButton("menu", "Chats", () => document.getElementById("app").classList.toggle("show-side"), "menu-btn")];
  const v = S.view.kind;
  if (v === "chat" && S.chat) {
    const title = h("h1", { class: "title", title: "Rename", tabindex: "0", onclick: () => renameChat(title),
      onkeydown: (e) => { if (e.key === "Enter") renameChat(title); } }, S.chat.title);
    nodes.push(title);
  } else if (v === "new") {
    nodes.push(h("h1", { class: "title", style: "cursor:default" }, "New chat"));
  } else if (v === "usage") {
    nodes.push(h("h1", { class: "title", style: "cursor:default" }, "Usage"));
  } else if (v === "tools") {
    nodes.push(h("h1", { class: "title", style: "cursor:default" }, "Tools"));
  } else if (v === "batch") {
    nodes.push(h("h1", { class: "title", style: "cursor:default" }, S.batch?.title || "Batch"));
  } else if (typeof Code !== "undefined" && Code.VIEWS.has(v)) {
    Code.topbar(nodes);
  }
  if ((v === "chat" || v === "new") && S.chat) {
    const p = providerOf(S.chat.settings);
    nodes.push(h("button", { class: "chip", title: "Run settings", onclick: () => toggleSettings(true) },
      `${PROVIDER_LABEL[p]} · ${modelName(S.chat.settings.model, p)}`,
      (S.chat.settings.skills || []).length ? ` · ${skillNames(S.chat.settings.skills)}` : ""));
  }
  nodes.push(h("span", { class: "grow" }));
  if ((v === "chat" || v === "new") && S.status?.account && (S.status.accounts || []).length > 1) {
    const a = S.status.account;
    const limited = Object.keys((S.status.accounts.find((x) => x.n === a.n) || {}).limits || {}).length;
    nodes.push(h("button", { class: `chip account-chip${limited ? " warn" : ""}`, title: `Chats run as ${accountLabel(a)}${limited ? ", which has reached a usage limit" : ""}. Click to switch.`,
      onclick: () => showStatus() }, a.label));
  }
  const i = statusInfo();
  // The browser extension status belongs to chat runs, not a Code session's
  // agent. Keep the warning only when the local server itself is down.
  const codeView = typeof Code !== "undefined" && Code.VIEWS.has(v);
  if (!codeView || i.text === "Server not reachable") {
    nodes.push(h("button", { id: "status-pill", class: `status-pill ${i.cls}`, title: i.detail || i.text, "aria-label": `Status: ${i.text}`, onclick: () => showStatus() },
      h("span", { class: "lamp" }), i.text));
  }
  if (v === "chat" && S.chat) {
    const id = S.chat.id;
    const actions = [];
    if (hotTabs()[id] !== undefined) actions.push(["tab", "Show the tab holding this chat", () => api("POST", `api/tab/focus?chat=${id}`).catch(fail)]);
    actions.push(["article", "Copy the conversation as Markdown", copyConversation], ["trash", "Delete chat", deleteChat]);
    if (phone.matches) {
      nodes.push(h("button", { class: "icon chat-more", "aria-label": "Chat actions", onclick: () => {
        const close = modal("Chat actions", actions.map(([ic, label, run]) => h("button", {
          class: `chat-action${ic === "trash" ? " danger" : ""}`,
          onclick: () => { close(); if (S.chat?.id === id) run(); },
        }, icon(ic), label)), (done) => [h("button", { onclick: done }, "Cancel")]);
      } }, "⋯"));
    } else for (const [ic, label, run] of actions) nodes.push(iconButton(ic, label, run));
  }
  if (typeof Code !== "undefined" && Code.VIEWS.has(v)) { Code.topbarEnd(nodes); fill(bar, nodes); return; }
  nodes.push(iconButton("tune", "Run settings", () => toggleSettings()));
  fill(bar, nodes);
}

let popoverClose = null;
function closePopover() { popoverClose?.(); }

function showStatus(update = false) {
  const existing = $(".popover.status");
  if (existing && !update) return closePopover();
  if (!existing && update) return;
  const st = S.status || {};
  const i = statusInfo();
  const q = st.queue || {};
  const tabs = st.tabs || [];
  const body = [
    h("h3", {}, i.text),
    i.detail ? h("p", { class: "help", style: "margin:0 0 10px" }, i.detail) : null,
    h("dl", { class: "kv" },
      h("dt", {}, "Queue"), h("dd", {}, Object.entries(q).map(([k, n]) => `${n} ${STATE_LABEL[k]?.toLowerCase() || k}`).join(", ") || "empty"),
      h("dt", {}, "Extension"), h("dd", {}, st.bridge ? "connected" : "not connected")),
    accountSwitch(),
    limitNotices(),
    h("p", { class: "help", style: "margin:10px 0 0" }, h("button", { class: "link", onclick: () => { closePopover(); location.hash = "#usage"; } }, "Usage and limits…")),
    tabs.length ? h("ul", { class: "tabs-list" }, tabs.map((t) => h("li", {},
      h("span", { class: `tag${t.provider === "gemini" ? " gemini" : ""}` }, PROVIDER_LABEL[t.provider] || "AI Studio"),
      h("span", { style: "flex:1" }, `Tab ${t.id} · ${t.ready ? "ready" : "loading"} · Temporary ${t.temporary}`),
      t.chat_id ? h("a", { href: `#chat/${t.chat_id}` }, S.chats.get(t.chat_id)?.title?.slice(0, 24) || "chat") : null)))
      : h("p", { class: "help" }, "Tabs open by themselves when a message is sent."),
    h("div", { class: "row" },
      h("button", { class: "small", onclick: togglePause }, st.paused ? "Resume queue" : "Pause queue"),
      h("button", { class: "small", onclick: () => { closePopover(); diagnostics(); } }, "Diagnostics")),
  ];
  if (phone.matches) body.unshift(iconButton("close", "Close status", closePopover, "sheet-close"));
  if (existing) { fill(existing, body); return; }
  closePopover();
  const pill = $("#status-pill");
  const r = pill.getBoundingClientRect(), mr = $("#main").getBoundingClientRect();
  const pop = h("div", { class: "popover status", style: `top:${r.bottom - mr.top + 6}px;right:${Math.max(8, mr.right - r.right)}px` }, body);
  $("#main").append(pop);
  const away = (e) => { if (!pop.contains(e.target) && !pill.contains(e.target)) closePopover(); };
  watchPopover(pop, away);
}

function watchPopover(pop, away) {
  const esc = (e) => { if (e.key === "Escape" && !$("#modal-root").childElementCount) closePopover(); };
  document.addEventListener("pointerdown", away);
  document.addEventListener("keydown", esc);
  popoverClose = () => { pop.remove(); document.removeEventListener("pointerdown", away); document.removeEventListener("keydown", esc); popoverClose = null; };
}

// ------------------------------------------------------------------ Google accounts for chats

// The account chats run as (Settings › Accounts): a select of them, each with its limits now.
function accountLabel(a) {
  return `${a.label} (u/${a.n})`;
}

async function setChatAccount(n) {
  try {
    S.runner = await api("PUT", "api/runner-settings", { chat_account: n });
    const a = (S.runner.chat_accounts || []).find((x) => x.n === n);
    toast(a ? `Chats run as ${a.label} now` : "Chats run on the addresses in Settings › Runner now");
    updateStatusPill();
  } catch (e) { fail(e); }
}

function accountSwitch() {
  const accts = S.status?.accounts || [];
  if (!accts.length) return null;
  const cur = S.status?.account?.n ?? -1;
  const limitText = (a) => Object.entries(a.limits || {}).map(([p, l]) => `${PROVIDER_LABEL[p]} limit, resets ${l.when}`).join("; ");
  const sel = h("select", { "aria-label": "Google account chats run as", onchange: () => setChatAccount(Number(sel.value)) },
    accts.map((a) => h("option", { value: String(a.n), selected: a.n === cur || null },
      accountLabel(a) + (limitText(a) ? ` · ${limitText(a)}` : ""))),
    cur < 0 ? h("option", { value: "-1", selected: true }, "None chosen (the addresses in Settings › Runner)") : null);
  return h("div", { class: "account-switch", style: "margin-top:10px" },
    h("label", { class: "field", style: "margin-top:0" }, "Chats run as"), sel,
    h("p", { class: "help", style: "margin:4px 0 0" }, "The Google account in Firefox the tabs use. Usage limits are each account's own."));
}

function chatAccountsPanel() {
  let rows = (S.runner?.chat_accounts || []).map((a) => ({ ...a }));
  let active = S.runner?.chat_account ?? -1;
  const box = h("div");
  const draw = () => {
    const free = () => { for (let n = 0; n < 100; n++) if (!rows.some((r) => r.n === n)) return n; return 0; };
    fill(box,
      rows.length ? h("table", { class: "list accounts-table" },
        h("thead", {}, h("tr", {}, h("th", {}, "Chats run as"), h("th", {}, "Number (u/N)"), h("th", {}, "Name"), h("th", {}, ""))),
        h("tbody", {}, rows.map((r, i) => h("tr", {},
          h("td", {}, h("input", { type: "radio", name: "chat-account", checked: r.n === active || null, "aria-label": `Chats run as ${r.label || `account ${r.n}`}`,
            onchange: () => { active = r.n; } })),
          h("td", {}, h("input", { type: "number", min: "0", max: "99", value: r.n, style: "width:5em",
            onchange: (e) => { const was = r.n; r.n = Number(e.target.value); if (active === was) active = r.n; } })),
          h("td", {}, h("input", { type: "text", value: r.label || "", placeholder: "you@example.com, Work, ...", oninput: (e) => { r.label = e.target.value; } })),
          h("td", {}, h("button", { class: "small danger", onclick: () => { if (active === r.n) active = -1; rows.splice(i, 1); draw(); } }, "Remove")))))) : null,
      h("div", { class: "row", style: "gap:8px;margin-top:8px;flex-wrap:wrap" },
        h("button", { class: "small", onclick: () => { rows.push({ n: free(), label: "" }); if (rows.length === 1) active = rows[0].n; draw(); } }, icon("plus"), "Add a Google account"),
        rows.length ? h("label", { class: "check" }, h("input", { type: "radio", name: "chat-account", checked: active < 0 || null, onchange: () => { active = -1; } }),
          h("span", {}, "None: the addresses in Settings › Runner decide")) : null,
        h("span", { class: "grow" }),
        h("button", { class: "primary small", onclick: async () => {
          try {
            S.runner = await api("PUT", "api/runner-settings", { chat_accounts: rows.map((r) => ({ n: r.n, label: (r.label || "").trim() })), chat_account: active });
            rows = S.runner.chat_accounts.map((a) => ({ ...a }));
            active = S.runner.chat_account;
            toast("Google accounts saved");
            updateStatusPill();
            draw();
          } catch (e) { fail(e); }
        } }, "Save")));
  };
  draw();
  return h("section", { class: "card" },
    h("h3", { style: "margin-top:0" }, "Chat: Google accounts"),
    h("p", { class: "help" }, "Accounts you're signed in to in Firefox, for AI Studio and the Gemini app. Its number is the one in Google's addresses: ",
      h("span", { class: "mono" }, "/u/0/"), " is the first account you signed in to Firefox, ", h("span", { class: "mono" }, "/u/1/"),
      " the second, and so on (Google's account menu lists them in that order). The account chosen here is the one every chat runs on; switch it here or in the status pill at the top. A usage limit is the account's own: messages waiting for one run at once on another account."),
    box);
}

// The sites' usage: the Gemini app's limits and any limit a site has reported.
function limitNotices() {
  const rows = [];
  for (const [p, l] of Object.entries(S.status?.limits || {})) {
    rows.push(h("div", { class: "notice warn", style: "margin:8px 0 0;padding:8px 10px" },
      h("b", {}, `${PROVIDER_LABEL[p]}: usage limit reached`), h("div", { class: "help" }, `Resets ${l.when}. Its messages wait until then; the other site keeps running.`),
      h("div", { class: "row", style: "margin-top:6px" }, h("button", { class: "small", onclick: async () => {
        try { await api("POST", `api/limits/${p}/clear`); toast("Cleared; waiting messages run now"); } catch (e) { fail(e); }
      } }, "Try now anyway"))));
  }
  return rows.length ? h("div", { style: "margin-top:12px" }, rows) : null;
}

// The Gemini app's plan limits, as read from its usage page.
function geminiMeters() {
  const g = S.status?.usage?.gemini;
  return h("div", { class: "usage" },
    h("div", { class: "usage-head" }, h("b", {}, "Gemini app usage"),
      g?.at ? h("span", { class: "help", style: "margin:0" }, ` · read ${ago(g.at)} ago`) : null,
      h("button", { class: "link", style: "margin-left:auto", onclick: refreshUsage }, g ? "Refresh" : "Read now")),
    g?.limits?.length ? g.limits.map((x) => h("div", { class: "meter" },
      h("div", { class: "meter-label" }, h("span", {}, x.name), h("span", {}, `${x.percent}%`)),
      h("div", { class: "meter-bar" }, h("span", { style: `width:${Math.min(100, x.percent)}%`, class: x.percent >= 90 ? "high" : "" })),
      x.resets ? h("div", { class: "help", style: "margin:2px 0 0" }, x.resets) : null))
      : h("p", { class: "help", style: "margin:4px 0 0" }, g ? "No limits shown." : "Not read yet. It's read after Gemini runs, at most every 10 minutes."));
}

async function refreshUsage() {
  toast("Reading the Gemini app's usage…");
  try {
    const r = await api("GET", "api/usage?refresh=1");
    S.status = { ...S.status, usage: { gemini: r.gemini }, limits: r.limits, accounts: r.accounts || S.status?.accounts };
    updateStatusPill();
    renderSettings();
    if (S.view.kind === "usage") renderUsage();
  } catch (e) { fail(e); }
}

async function togglePause() {
  try { S.runner = await api("PUT", "api/runner-settings", { paused: !S.status.paused }); } catch (e) { fail(e); }
}

function toggleSettings(show) {
  const app = document.getElementById("app");
  const hide = show === true ? false : show === false ? true : !app.classList.contains("no-settings");
  app.classList.toggle("no-settings", hide);
  if (window.innerWidth > 780) store("settingsHidden", hide);
}

function renameChat(title) {
  const input = h("input", { type: "text", class: "title-edit", value: S.chat.title, "aria-label": "Chat title" });
  let done = false;
  const save = async () => {
    if (done) return;
    done = true;
    const t = input.value.trim();
    if (t && t !== S.chat.title) {
      S.chat.title = t;
      try { await api("PATCH", `api/chats/${S.chat.id}`, { title: t }); } catch (e) { fail(e); }
    }
    renderTopbar();
  };
  input.addEventListener("keydown", (e) => {
    if (e.key === "Enter") save();
    if (e.key === "Escape") { done = true; renderTopbar(); }
  });
  input.addEventListener("blur", save);
  title.replaceWith(input);
  input.focus();
  input.select();
}

// The conversation as Markdown: your messages and the answers, with file names, but without
// reasoning, function call details or failed tries.
function conversationMarkdown(chat) {
  const p = providerOf(chat.settings);
  const parts = [`# ${chat.title}`];
  for (const m of chat.messages || []) {
    const files = (m.role === "user" ? m.files : m.outputs) || [];
    const fileLine = files.length ? `\n\n*${m.role === "user" ? "Attached" : "Files"}: ${files.map((f) => f.name).join(", ")}*` : "";
    if (m.role === "user") {
      parts.push(`**You**\n\n${m.text || ""}${fileLine}`.trim());
    } else if (m.text && (m.status === "done" || m.status === "cancelled")) {
      const who = modelName(m.meta?.model || chat.settings.model, m.meta?.provider || p);
      parts.push(`**${who}**${m.status === "cancelled" ? " *(stopped)*" : ""}\n\n${m.text}${fileLine}`);
    }
  }
  return parts.join("\n\n---\n\n") + "\n";
}

async function copyConversation() {
  if (!S.chat?.messages?.length) return toast("The chat is empty");
  await copyText(conversationMarkdown(S.chat));
  toast(`Copied the conversation (${S.chat.messages.length} messages) as Markdown`);
}

async function deleteChat() {
  const c = S.chat;
  if (!await confirmDialog("Delete this chat?", `“${c.title}” and its messages are deleted from this computer. This can't be undone.`, "Delete", true)) return;
  try { await api("DELETE", `api/chats/${c.id}`); location.hash = "#new"; toast("Chat deleted"); } catch (e) { fail(e); }
}

// ------------------------------------------------------------------ conversation view

function mountConversation() {
  const key = S.chat.id || "new";
  if ($("#messages") && $("#view").dataset.mounted === key) return false;
  const box = h("div", { id: "messages" }, h("div", { class: "msgs-inner" }));
  const jump = h("button", { class: "jump", onclick: () => scrollBottom(true) }, icon("down"), "Latest");
  box.addEventListener("scroll", () => updateRailSoon(), { passive: true });
  const view = $("#view");
  fill(view, box, mountRail(box), jump, buildComposer());
  // A chat follows its answer while you're at its end.
  S.keep?.stop();
  S.keep = steadyScroll(box, box.firstElementChild, { follow: () => true, onNote: (end, far) => jump.classList.toggle("show", far) });
  view.dataset.mounted = key;
  return true;
}

function openNew() {
  S.view = { kind: "new", id: null };
  S.chat = { id: null, title: "New chat", settings: newChatSettings(), messages: [] };
  mountConversation();
  renderMessages(true);
  renderTopbar();
  renderSidebar();
  renderSettings();
  if (!TOUCH) setTimeout(() => $("#composer-text")?.focus());
}

async function openChat(id) {
  S.view = { kind: "chat", id };
  const cached = S.cache.get(id);
  if (cached) {
    S.chat = cached;
    const fresh = mountConversation();
    renderMessages(fresh);
    renderTopbar();
    renderSettings();
  } else {
    S.chat = { id, title: S.chats.get(id)?.title || "Chat", settings: { provider: S.chats.get(id)?.provider }, messages: [], loading: true };
    mountConversation();
    fill($(".msgs-inner"), h("div", { style: "padding-top:20px" }, [70, 90, 55].map((w) => h("div", { class: "skeleton", style: `width:${w}%` }))));
    renderTopbar();
  }
  renderSidebar();
  if (!TOUCH) setTimeout(() => $("#composer-text")?.focus({ preventScroll: true }));
  await loadChat(id, !cached);
}

async function loadChat(id, scroll = false) {
  let chat;
  try { chat = await api("GET", `api/chats/${id}`); }
  catch (e) {
    if (/no such chat/i.test(e.message)) { S.cache.delete(id); location.hash = "#new"; toast("That chat no longer exists"); return; }
    throw e;
  }
  for (const m of chat.messages) {
    if (m.partial) S.partials[m.id] = m.partial;
    if (m.partial_calls) S.partialCalls[m.id] = m.partial_calls;
  }
  S.cache.set(id, chat);
  if (S.view.kind !== "chat" || S.view.id !== id) return;
  const settingsChanged = JSON.stringify(S.chat?.settings) !== JSON.stringify(chat.settings);
  S.chat = chat;
  if (scroll) $(".msgs-inner")?.replaceChildren();
  renderMessages(scroll);
  renderTopbar();
  if (settingsChanged || scroll) renderSettings();
}

function nearBottom(el, px = 90) { return el.scrollHeight - el.scrollTop - el.clientHeight < px; }

// ------------------------------------------------------------------ steady scrolling
// A conversation that changes while you read it (an answer coming in, an image loading, a card
// appearing under it, the message box growing) keeps still: the paragraph at the top of the view
// stays where it is on screen. At the end, with follow() true, it stays at the end instead.
// The browsers' own scroll anchoring is off on these boxes (overflow-anchor: none); this does
// it the same in every browser, and settle() after each change, and a ResizeObserver for
// what changes on its own (images, fonts), apply it before the page is drawn.
function steadyScroll(box, list, { follow = () => false, slack = 90, onNote = null } = {}) {
  const keyOf = (n) => n?.dataset?.key || n?.dataset?.id || null;
  let fine = null, fineOff = 0, coarse = null, coarseOff = 0, atEnd = true;
  const top = () => box.getBoundingClientRect().top;
  // The first of `kids` still in view at the top.
  const firstShown = (kids, y) => {
    for (const n of kids) {
      if (n.nodeType !== 1) continue;
      const r = n.getBoundingClientRect();
      if (r.height > 0 && r.bottom > y + 1) return n;
    }
    return null;
  };
  const note = () => {
    const y = top();
    atEnd = box.scrollHeight - box.scrollTop - box.clientHeight < slack;
    coarse = firstShown(list.children, y);
    coarseOff = coarse ? coarse.getBoundingClientRect().top - y : 0;
    // Into it while it starts above the view: a long answer is anchored by the paragraph you
    // see, not by its top.
    fine = coarse;
    for (let depth = 0; fine && depth < 8 && fine.getBoundingClientRect().top < y; depth++) {
      const inner = firstShown(fine.children, y);
      if (!inner) break;
      fine = inner;
    }
    fineOff = fine ? fine.getBoundingClientRect().top - y : 0;
    onNote?.(atEnd, !nearBottom(box, 200));
  };
  const settle = () => {
    if (atEnd && follow()) { box.scrollTop = box.scrollHeight; return note(); }
    let a = fine, off = fineOff;
    if (!a?.isConnected) {
      const k = keyOf(coarse);
      a = coarse?.isConnected ? coarse : k ? [...list.children].find((n) => keyOf(n) === k) : null;
      off = coarseOff;
    }
    if (a) {
      const d = a.getBoundingClientRect().top - top() - off;
      if (Math.abs(d) >= 0.5) box.scrollTop += d;
    }
    note();
  };
  box.addEventListener("scroll", note, { passive: true });
  const ro = new ResizeObserver(() => { if (box.isConnected) settle(); });
  ro.observe(box);
  ro.observe(list);
  note();
  return {
    settle,
    note,
    stop() { ro.disconnect(); box.removeEventListener("scroll", note); },
    toEnd(smooth = false) { box.scrollTo({ top: box.scrollHeight, behavior: smooth ? "smooth" : "auto" }); note(); },
    get atEnd() { return atEnd; },
  };
}

// Puts `nodes` in `parent`, in order, moving nothing that's already in place: a node that stays
// keeps what's drawn in it (its own scroll, a selection, a loaded image).
function patchChildren(parent, nodes) {
  const keep = new Set(nodes.filter(Boolean));
  for (const c of [...parent.childNodes]) if (!keep.has(c)) c.remove();
  let cur = parent.firstChild;
  for (const n of nodes) {
    if (!n) continue;
    if (n === cur) { cur = cur.nextSibling; continue; }
    parent.insertBefore(n, cur);
  }
}

// Markdown that grows (an answer being written): the blocks that haven't changed keep their
// nodes, and only the changed end is drawn again. A "File:" line and its code block are one
// card, so they're drawn again together.
function streamMd(el, text, files = true, opts = undefined) {
  const tpl = document.createElement("template");
  tpl.innerHTML = MD.render(text || "", opts);
  const fresh = [...tpl.content.childNodes];
  const raws = fresh.map((n) => (n.nodeType === 1 ? n.outerHTML : n.textContent));
  if (!el._blocks) el.replaceChildren();
  const old = el._blocks || [];
  let k = 0;
  while (k < old.length && k < raws.length && old[k].raw === raws[k]) k++;
  while (k > 0 && old[k - 1].label) k--;
  for (const b of old.slice(k)) for (const n of b.nodes) n.remove();
  const blocks = old.slice(0, k);
  for (let i = k; i < fresh.length; i++) {
    const n = fresh[i];
    blocks.push({ raw: raws[i], label: files && n.nodeType === 1 && n.tagName === "P" && FILE_LABEL.test(n.textContent.trim()), node: n, nodes: [] });
    el.append(n);
  }
  enhance(el, files);
  // What each new block became (a code block in its frame, a file card, or nothing: a "File:"
  // line went into its card).
  for (const b of blocks.slice(k)) {
    let n = b.node;
    while (n && n.parentNode !== el) n = n.parentNode;
    b.nodes = n ? [n] : [];
  }
  el._blocks = blocks;
}
function scrollBottom(smooth = false) {
  const box = $("#messages");
  if (box) box.scrollTo({ top: box.scrollHeight, behavior: smooth ? "smooth" : "auto" });
}

function welcome() {
  const p = providerOf(S.chat.settings);
  return h("div", { class: "welcome fade-in", "data-id": "welcome" },
    h("h1", {}, "What should we work on?"),
    h("p", {}, p === "gemini"
      ? "Runs in a Temporary chat in the Gemini app, with your Google AI plan. The chat is kept here, on this computer."
      : "Runs in a Temporary chat in Google AI Studio. The chat is kept here, on this computer."),
    h("div", { class: "facts" },
      h("button", { class: "chip", onclick: () => toggleSettings(true) }, `${PROVIDER_LABEL[p]} · ${modelName(S.chat.settings.model, p)}`),
      h("span", { class: "chip" }, "Temporary chats only")));
}

// What a message looks like on screen depends on these; a node is rebuilt only when they change.
function signature(m, isLast) {
  const st = S.status || {};
  return JSON.stringify([m.status, m.text, m.error, m.tries, m.next_try_at, m.updated, isLast,
    m.meta?.thoughts?.length || 0, (m.meta?.calls || []).length, (m.attachments || []).join(),
    m.status === "running" && st.current === m.id ? st.state : null]);
}

function renderMessages(forceBottom = false) {
  const box = $("#messages");
  if (!box || !S.chat) return;
  const inner = box.firstElementChild;
  const msgs = S.chat.messages || [];
  if (S.chat.loading && !msgs.length) return;
  if (!msgs.length) {
    if (!inner.querySelector('[data-id="welcome"]')) fill(inner, welcome());
    return;
  }
  inner.querySelector('[data-id="welcome"]')?.remove();
  for (const n of [...inner.children]) if (!n.dataset.id) n.remove();
  const lastModel = [...msgs].reverse().find((m) => m.role === "model")?.id;
  const existing = new Map([...inner.children].map((n) => [n.dataset.id, n]));
  let prev = null;
  for (const m of msgs) {
    // Editing is part of the signature; the text being edited is kept in localStorage.
    const sig = signature(m, m.id === lastModel) + (S.editing === m.id ? "#editing" : "");
    let node = existing.get(m.id);
    existing.delete(m.id);
    if (!node) {
      node = buildTurn(m, m.id === lastModel);
      node.dataset.sig = sig;
      node.classList.add("fade-in");
    } else if (node.dataset.sig !== sig) {
      const fresh = buildTurn(m, m.id === lastModel);
      fresh.dataset.sig = sig;
      keepOpen(node, fresh);
      node.replaceWith(fresh);
      node = fresh;
    }
    const want = prev ? prev.nextSibling : inner.firstChild;
    if (want !== node) inner.insertBefore(node, want);
    prev = node;
  }
  for (const n of existing.values()) n.remove();
  if (forceBottom) S.keep?.toEnd(); else S.keep?.settle();
  updateRailSoon(true);
}

// ------------------------------------------------------------------ timeline rail
// Like AI Studio's (its narrow version), on the right next to the scrollbar: a dash for each
// of your messages, close together and centred; it shows while the chat scrolls or under the
// pointer, the dashes near the pointer grow, and hovering or dragging along it previews a turn
// (your message and the start of the answer); a click or letting go goes there. Keys: Up/Down,
// Home/End, Enter, Escape; Alt+Up/Down from anywhere.

let railFrame = 0, railMarks = false;
function updateRailSoon(marks = false) {
  railMarks ||= marks;
  if (railFrame) return;
  railFrame = requestAnimationFrame(() => { railFrame = 0; const m = railMarks; railMarks = false; updateRail(m); });
}

const RAIL = { step: 14, magnify: 1.3, reach: 24 };
let railScrollTimer = 0;

function mountRail(box) {
  const track = h("div", { class: "rail-track" });
  const preview = h("div", { class: "rail-preview", hidden: true });
  const rail = h("div", { class: "rail", role: "toolbar", "aria-orientation": "vertical", "aria-label": "Conversation turns" }, track, preview);
  const markAt = (y) => {
    const ms = $$(".rail-mark", track);
    let best = null, bd = Infinity;
    for (const m of ms) { const d = Math.abs(Number(m.dataset.y) - y); if (d < bd) { bd = d; best = m; } }
    return best;
  };
  const trackY = (e) => e.clientY - track.getBoundingClientRect().top;
  const magnify = (y) => {
    for (const m of $$(".rail-mark", track)) {
      const d = y === null ? Infinity : Math.abs(Number(m.dataset.y) - y);
      m.style.setProperty("--magnify", String(1 + (RAIL.magnify - 1) * Math.max(0, 1 - d / RAIL.reach)));
    }
  };
  const show = (m) => {
    for (const x of $$(".rail-mark.previewed", track)) if (x !== m) x.classList.remove("previewed");
    if (!m) { preview.hidden = true; rail.classList.remove("previewing"); return; }
    m.classList.add("previewed");
    const msgs = S.chat?.messages || [];
    const i = msgs.findIndex((x) => x.id === m.dataset.id);
    const user = msgs[i], reply = msgs.slice(i + 1).find((x) => x.role === "model");
    fill(preview, h("div", { class: "rail-preview-prompt" }, m.dataset.label),
      reply?.text ? h("div", { class: "rail-preview-reply" }, plainExcerpt(reply.text)) : null);
    void user;
    const y = track.offsetTop + Number(m.dataset.y);
    preview.classList.toggle("below", y < 90);
    preview.style.top = `${y}px`;
    if (preview.hidden) { preview.hidden = false; preview.style.animation = "none"; void preview.offsetWidth; preview.style.animation = ""; }
    rail.classList.add("previewing");
  };
  let scrubbing = false;
  track.addEventListener("pointermove", (e) => { const y = trackY(e); magnify(y); show(markAt(y)); });
  track.addEventListener("pointerleave", () => { if (!scrubbing) { magnify(null); show(null); } });
  track.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    e.preventDefault();
    scrubbing = true;
    track.setPointerCapture(e.pointerId);
    rail.classList.add("scrubbing");
    show(markAt(trackY(e)));
  });
  // A tap (touch) previews a turn; a second tap on the same one goes there.
  let tapped = null, tapTimer = 0;
  const end = (e, go) => {
    if (!scrubbing) return;
    scrubbing = false;
    rail.classList.remove("scrubbing");
    const m = go ? markAt(trackY(e)) : null;
    if (e.pointerType === "touch") {
      clearTimeout(tapTimer);
      if (m && m === tapped) { tapped = null; goToTurn(m.dataset.id); magnify(null); show(null); return; }
      tapped = m;
      magnify(m ? Number(m.dataset.y) : null);
      show(m);
      rail.classList.add("previewing");
      tapTimer = setTimeout(() => { tapped = null; magnify(null); show(null); }, 3500);
      return;
    }
    if (m) goToTurn(m.dataset.id);
    if (!track.matches(":hover")) { magnify(null); show(null); }
  };
  track.addEventListener("pointerup", (e) => end(e, true));
  track.addEventListener("pointercancel", (e) => end(e, false));
  rail.addEventListener("keydown", (e) => {
    const ms = $$(".rail-mark", track);
    let i = ms.indexOf(document.activeElement);
    if (["ArrowUp", "ArrowDown", "Home", "End"].includes(e.key)) {
      e.preventDefault();
      i = e.key === "Home" ? 0 : e.key === "End" ? ms.length - 1 : Math.max(0, Math.min(ms.length - 1, i + (e.key === "ArrowUp" ? -1 : 1)));
      ms[i]?.focus();
      show(ms[i]);
    } else if (e.key === "Enter" && ms[i]) { e.preventDefault(); goToTurn(ms[i].dataset.id); }
    else if (e.key === "Escape") { show(null); $("#composer-text")?.focus(); }
  });
  rail.addEventListener("focusout", (e) => { if (!rail.contains(e.relatedTarget)) show(null); });
  box.addEventListener("scroll", () => {
    rail.classList.add("scrolling");
    clearTimeout(railScrollTimer);
    railScrollTimer = setTimeout(() => rail.classList.remove("scrolling"), 900);
  }, { passive: true });
  new ResizeObserver(() => updateRailSoon(true)).observe(box);
  return rail;
}

// The start of an answer as plain text: no Markdown marks, table rules, code fences or links.
function plainExcerpt(md) {
  return md.split("\n")
    .filter((l) => !/^\s*\|?[\s:|-]+\|?\s*$/.test(l) && !/^\s*(```|~~~)/.test(l))
    .map((l) => l.replace(/^\s*(#+|>|[-*+]|\d+\.)\s+/, "").replace(/\[([^\]]*)\]\([^)]*\)/g, "$1").replace(/\s*\|\s*/g, " · ").replace(/^ · | · $/g, "").replace(/[*_`]/g, ""))
    .join(" ").replace(/\s+/g, " ").trim().slice(0, 300);
}

function goToTurn(id, smooth = true) {
  const box = $("#messages"), node = box && $(`.turn[data-id="${CSS.escape(id)}"]`, box);
  if (node) box.scrollTo({ top: Math.max(0, node.offsetTop - 16), behavior: smooth ? "smooth" : "auto" });
}

function updateRail(marks) {
  const box = $("#messages"), rail = $(".rail");
  if (!box || !rail) return;
  rail.style.top = `${box.offsetTop}px`;
  rail.style.height = `${box.clientHeight}px`;
  const users = (S.chat?.messages || []).filter((m) => m.role === "user");
  rail.classList.toggle("on", UI.get("turnsRail") && (users.length > 1 || box.scrollHeight > box.clientHeight + 4));
  // The message of yours that the screen is at.
  const nodes = $$(".turn.user", box);
  const cur = nodes.filter((n) => n.offsetTop <= box.scrollTop + box.clientHeight * 0.35).at(-1)?.dataset.id || nodes[0]?.dataset.id;
  const track = $(".rail-track", rail);
  if (marks || track.childElementCount !== users.length) {
    const step = Math.max(4, Math.min(RAIL.step, (box.clientHeight - 48) / Math.max(1, users.length)));
    track.style.height = `${step * users.length}px`;
    fill(track, users.map((m, i) => {
      const first = (m.text || "").trim().split("\n")[0] || (m.files?.length ? m.files.map((f) => f.name).join(", ") : "(empty)");
      return h("button", { class: "rail-mark", "data-id": m.id, "data-y": String(step * i + step / 2), "data-label": first,
        style: `top:${step * i + step / 2}px`, tabindex: "-1", "aria-label": `Jump to: ${first.slice(0, 120)}`,
        onclick: (e) => { if (e.detail === 0) goToTurn(m.id); } });
    }));
  }
  for (const m of $$(".rail-mark", track)) {
    const on = m.dataset.id === cur;
    m.classList.toggle("current", on);
    m.tabIndex = on ? 0 : -1;
    if (on) m.setAttribute("aria-current", "location"); else m.removeAttribute("aria-current");
  }
}

function jumpTurn(dir) {
  const box = $("#messages");
  if (!box) return;
  const users = $$(".turn.user", box);
  const at = box.scrollTop + 20;
  const target = dir < 0 ? users.filter((n) => n.offsetTop < at - 4).at(-1) : users.find((n) => n.offsetTop > at + 4);
  if (target) goToTurn(target.dataset.id);
  else if (dir > 0) scrollBottom(true);
}

// Keeps expanded sections (reasoning, function calls, failed tries) expanded across a rebuild.
function keepOpen(from, to) {
  const was = $$("details", from).map((d) => d.open);
  $$("details", to).forEach((d, i) => { if (was[i] !== undefined) d.open = was[i]; });
}

function buildTurn(m, isLast) {
  return m.role === "user" ? userTurn(m) : modelTurn(m, isLast);
}

function renderMd(text, cls = "md", files = true, opts = undefined) {
  const el = h("div", { class: cls });
  el.innerHTML = MD.render(text || "", opts);
  enhance(el, files);
  return el;
}

function enhance(root, files = true) {
  enhanceCode(root);
  if (files) fileCards(root);
  renderMath(root);
}

// Files an answer writes: a line "File: `name`" and a code block with the whole content
// (server/house.py asks for them; the runner saves them). Each becomes a file card: its
// name, type, lines and size, Copy and Download (and Open for a web page), and the content,
// folded when long. linkOutputs() then points Download and Open at the saved file.
const FILE_LABEL = /^(?:[-*]\s*)?(?:file|filename)\s*:\s*`?([^`\n]+?)`?\s*$/i;
const FILE_FOLD = 14;  // lines shown of a longer file until "Show all"
const FILE_KIND = { html: "Web page", htm: "Web page", svg: "SVG image", md: "Markdown", py: "Python", js: "JavaScript",
  ts: "TypeScript", json: "JSON", csv: "CSV", tsv: "TSV", txt: "Text", css: "CSS", sh: "Shell script", yaml: "YAML",
  yml: "YAML", toml: "TOML", xml: "XML", sql: "SQL", tex: "LaTeX", r: "R", rs: "Rust", go: "Go", java: "Java",
  c: "C", h: "C header", cpp: "C++", ini: "INI", nix: "Nix", ipynb: "Notebook" };

function fileCards(root) {
  for (const code of $$(".code", root)) {
    const label = code.previousElementSibling;
    const m = label?.tagName === "P" && label.textContent.trim().match(FILE_LABEL);
    if (!m) continue;
    const path = m[1].trim(), name = path.split("/").pop();
    const pre = $("pre", code);
    const text = pre.textContent.replace(/\n$/, "");
    const lines = text ? text.split("\n").length : 0;
    const ext = (name.match(/\.([\w]+)$/) || [])[1]?.toLowerCase() || "";
    const kind = FILE_KIND[ext] || (ext ? ext.toUpperCase() : "File");
    const long = lines > FILE_FOLD;
    const copy = h("button", { class: "small", title: `Copy the content of ${name}`, onclick: async () => {
      await copyText(text + "\n"); fill(copy, icon("check"), "Copied"); setTimeout(() => fill(copy, icon("copy"), "Copy"), 1500);
    } }, icon("copy"), "Copy");
    // Until the file is saved (while the answer is being written), Download makes it here.
    const download = h("a", { class: "button small", "data-role": "download", download: name, title: `Download ${name}`,
      onclick: (e) => { if (!e.currentTarget.dataset.saved) { e.currentTarget.href = URL.createObjectURL(new Blob([text + "\n"], { type: "text/plain" })); } } },
      icon("download"), "Download");
    const toggle = long ? h("button", { class: "file-toggle", onclick: () => {
      const open = card.classList.toggle("open");
      toggle.textContent = open ? "Show less" : `Show all ${lines} lines`;
      if (!open) card.scrollIntoView({ block: "nearest" });
    } }, `Show all ${lines} lines`) : null;
    const card = h("div", { class: `file-card${long ? " long" : ""}`, "data-name": name, "data-ext": ext },
      h("div", { class: "file-head" },
        h("span", { class: "file-icon" }, icon("file")),
        h("div", { class: "file-title" },
          h("b", { title: path }, name),
          h("span", { class: "file-meta" }, [kind, `${lines} line${lines === 1 ? "" : "s"}`, fmtSize(new Blob([text]).size)].join(" · "))),
        h("div", { class: "file-actions" }, h("span", { "data-role": "open" }), copy, download)),
      h("div", { class: "file-body" }, pre),
      toggle);
    label.remove();
    code.replaceWith(card);
  }
}

let katexLoading = null;
function loadKatex() {
  if (window.katex) return Promise.resolve();
  if (katexLoading) return katexLoading;
  katexLoading = new Promise((resolve, reject) => {
    if (!document.querySelector('link[href="static/katex/katex.min.css"]')) {
      const link = document.createElement("link");
      link.rel = "stylesheet";
      link.href = "static/katex/katex.min.css";
      document.head.append(link);
    }
    const script = document.createElement("script");
    script.src = "static/katex/katex.min.js";
    script.onload = () => resolve();
    script.onerror = (e) => { katexLoading = null; reject(e); };
    document.head.append(script);
  });
  return katexLoading;
}

// Formulas ($...$, $$...$$) arrive as TeX; KaTeX draws them on demand when a page has maths.
function renderMath(root) {
  const nodes = $$(".math[data-tex]:not([data-drawn])", root);
  if (!nodes.length) return;
  if (!window.katex) {
    loadKatex().then(() => renderMath(document)).catch(() => {});
    return;
  }
  for (const el of nodes) {
    try {
      katex.render(el.dataset.tex, el, { displayMode: el.classList.contains("display"), throwOnError: false, output: "htmlAndMathml" });
      el.title = el.dataset.tex;
      el.dataset.drawn = "";
    } catch { /* keep the TeX */ }
  }
}

// Code blocks get a header with their language and a copy button.
function enhanceCode(root) {
  for (const pre of $$("pre", root)) {
    if (pre.parentElement.classList.contains("code")) continue;
    const code = pre.querySelector("code");
    const lang = (code?.className.match(/language-([\w+-]+)/) || [])[1] || "";
    const btn = h("button", { class: "small", onclick: async () => {
      await copyText(code ? code.textContent : pre.textContent);
      fill(btn, icon("check"), "Copied");
      setTimeout(() => fill(btn, icon("copy"), "Copy"), 1500);
    } }, icon("copy"), "Copy");
    const wrap = h("div", { class: "code" }, h("div", { class: "code-head" }, h("span", {}, lang || "code"), btn));
    pre.replaceWith(wrap);
    wrap.append(pre);
  }
}

function since(ts) {
  const s = Math.max(0, Date.now() / 1000 - ts);
  if (s < 60) return "just now";
  if (s < 3600) return `${Math.floor(s / 60)} min ago`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ago`;
  const d = Math.floor(s / 86400);
  return d < 14 ? `${d} day${d > 1 ? "s" : ""} ago` : new Date(ts * 1000).toLocaleDateString();
}

function fmtSize(n) {
  if (n == null) return "";
  return n < 1024 ? `${n} B` : n < 1048576 ? `${(n / 1024).toFixed(n < 10240 ? 1 : 0)} KB` : `${(n / 1048576).toFixed(1)} MB`;
}

function fileChips(files, remove, cls = "") {
  if (!files?.length) return null;
  return h("div", { class: `files ${cls}` }, files.map((f) => f.uploading
    ? h("span", { class: "file-chip uploading" }, h("span", { class: "spinner" }), h("span", {}, f.name))
    : f.forgotten
    ? h("span", { class: "file-chip forgotten", title: `${f.name} was forgotten: it's no longer on this computer` }, icon("file"), h("span", {}, f.name),
      remove ? h("button", { title: "Remove", "aria-label": `Remove ${f.name}`, onclick: () => remove(f) }, icon("close")) : null)
    : h("a", { class: "file-chip", href: `api/files/${f.id}`, target: "_blank", title: `${f.name} · ${fmtSize(f.size)}` },
      icon("file"), h("span", {}, f.name),
      remove ? h("button", { title: "Remove", "aria-label": `Remove ${f.name}`, onclick: (e) => { e.preventDefault(); remove(f); } }, icon("close")) : null)));
}

function copyAction(text, label = "Copy") {
  const b = iconButton("copy", label, async () => {
    await copyText(text);
    fill(b, icon("check"));
    setTimeout(() => fill(b, icon("copy")), 1400);
  });
  return b;
}

function userTurn(m) {
  const node = h("div", { class: "turn user", "data-id": m.id });
  if (S.editing === m.id) { fill(node, editBox(m)); return node; }
  fill(node,
    h("div", { class: "bubble" }, m.text || h("em", { class: "muted" }, "(files only)")),
    fileChips(m.files),
    h("div", { class: "actions" },
      iconButton("edit", "Edit and resend", () => { S.editing = m.id; rebuild(m.id); }),
      iconButton("fork", "Edit in a new chat (this chat stays as it is)", () => forkAt(m)),
      copyAction(m.text),
      m.text ? readerButton(m) : null));
  return node;
}

// A new chat with the conversation up to here. At an answer it ends with that answer; at your
// own message it ends before it, and the message becomes the new chat's draft.
async function forkAt(m) {
  try {
    saveDraftSoon.flush();
    const r = await api("POST", `api/messages/${m.id}/fork`);
    if (!r.chat) {  // the first message: a new chat, created when it's sent
      store("newSettings", r.settings);
      Drafts.set("new", r.draft);
      location.hash = "#new";
      if (S.view.kind === "new") await route();
      toast("New chat: change the message and send it");
      setTimeout(() => $("#composer-text")?.focus(), 300);
      return;
    }
    if (!S.chats.has(r.chat.id)) S.chats.set(r.chat.id, { ...r.chat, provider: providerOf(r.chat.settings), state: "done", count: 0 });
    if (r.draft) Drafts.set(r.chat.id, r.draft);
    location.hash = `#chat/${r.chat.id}`;
    toast(r.draft ? "New chat: change the message and send it" : "Forked into a new chat");
    if (r.draft) setTimeout(() => $("#composer-text")?.focus(), 300);
  } catch (e) { fail(e); }
}

function rebuild(id) {
  const node = $(`.turn[data-id="${CSS.escape(id)}"]`);
  if (node) node.dataset.sig = "";
  renderMessages();
}

function editBox(m) {
  const key = `edit:${m.id}`;
  const ta = h("textarea", { rows: 4, value: store(key)?.text ?? m.text, "aria-label": "Edit message",
    oninput: () => store(key, { text: ta.value }) });
  const cancel = () => { S.editing = null; store(key, null); rebuild(m.id); };
  const save = async (btn) => {
    if (!ta.value.trim() && !m.attachments?.length) return toast("The message is empty", { bad: true });
    btn.disabled = true;
    try {
      await api("POST", `api/messages/${m.id}/edit`, { text: ta.value, attachments: m.attachments });
      store(key, null);
      S.editing = null;
      await loadChat(S.chat.id);
    } catch (e) { fail(e); btn.disabled = false; }
  };
  ta.addEventListener("keydown", (e) => {
    if (e.key === "Escape") cancel();
    if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) save($(".edit-box .primary"));
  });
  setTimeout(() => { ta.focus(); ta.setSelectionRange(ta.value.length, ta.value.length); });
  return h("div", { class: "edit-box" }, ta, h("div", { class: "row" },
    h("span", { class: "help", style: "flex:1" }, "Everything after this message is replaced by a new answer."),
    h("button", { onclick: cancel }, "Cancel"),
    h("button", { class: "primary", onclick: (e) => save(e.currentTarget) }, "Send")));
}

function attemptsList(m) {
  const a = m.meta?.attempts || [];
  if (!a.length) return null;
  return h("details", { class: "attempts" }, h("summary", {}, `${a.length} failed ${a.length === 1 ? "try" : "tries"}`),
    h("ul", {}, a.map((x) => h("li", {}, `${new Date(x.at * 1000).toLocaleTimeString()} · ${x.kind} · ${x.error}`))));
}

const KIND_HINT = {
  rate_limit: "The site's rate limit or quota. It waits longer before the next try.",
  unavailable: "The site or the model had a problem.",
  network: "The connection to the tab dropped.",
  timeout: "The run took too long.",
  blocked: "The answer was blocked.",
  page: "The page wasn't in the expected state.",
  tab: "Waiting for a usable tab.",
  offline: "Waiting for the Firefox extension.",
  config: "A setting couldn't be applied; retrying won't help until it's changed.",
  unreadable: "The answer is on the page but couldn't be read; it wasn't retried, to save quota.",
  model_switched: "The site switched to another model than the one picked, by itself. The answer was discarded and not retried; send it again, or pick the mode the site went to.",
  functions: "The model kept calling functions. Raise \"Function call rounds per answer\" in Settings › Runner, or change the prompt.",
  busy: "The site was busy with another run.",
  limit: "Your plan's usage limit on this site. It waits for the reset without using up tries; the other site keeps running.",
};

async function act(path) {
  try { await api("POST", path); } catch (e) { fail(e); }
}

function modelTurn(m, isLast) {
  const meta = m.meta || {};
  const provider = meta.provider || providerOf(S.chat.settings);
  const name = modelName(meta.model || S.chat.settings.model, provider);
  const st = S.status || {};
  const busy = ["running", "queued"].includes(m.status);
  const head = h("div", { class: "who" },
    h("span", { class: `spark${busy ? " busy" : ""}` }, icon("spark")),
    h("b", {}, name), h("span", {}, `· ${PROVIDER_LABEL[provider]}`));
  const body = h("div", { class: "body" });
  const actions = h("div", { class: "actions" });
  let warnings = null;

  if (m.status === "done") {
    fill(body,
      meta.thoughts ? h("details", { class: "reasoning" }, h("summary", {}, "Thoughts"), renderMd(meta.thoughts, "md", false)) : null,
      callsBlock(meta.calls),
      renderMd(m.text),
      meta.sources?.length ? h("div", { class: "sources" }, meta.sources.slice(0, 8).map((s) =>
        h("a", { href: s.url, target: "_blank", rel: "noopener noreferrer", title: s.url }, s.title || new URL(s.url).hostname))) : null);
    const bits = [meta.ms && `${(meta.ms / 1000).toFixed(1)} s`,
      meta.queued_ms >= 1000 && `${Math.round(meta.queued_ms / 1000)} s queued`,
      meta.thinking && `thinking ${meta.thinking.toLowerCase()}`,
      meta.tokens && `${fmtInt(meta.tokens.input)} in · ${fmtInt(meta.tokens.output)} out tokens`,
      meta.account?.label && `as ${meta.account.label}`,
      m.tries > 1 && `${m.tries} tries`, meta.replayed && "history replayed",
      meta.nudged && "asked to go on after its function calls",
      meta.repaired && "completed from the page afterwards",
      meta.widget_retried?.length && "asked again without the app's widget",
      meta.hidden && "tab was hidden"].filter(Boolean);
    const md = $(".md:not(.reasoning .md)", body);
    const shown = md && m.outputs?.length ? linkOutputs(md, m.outputs) : new Set();
    // Files not shown in the answer itself (cards, generated images) are listed under it.
    const rest = (m.outputs || []).filter((f) => !shown.has(f.id) && !/^image\//.test(f.type || ""));
    if (rest.length) body.append(h("div", { class: "outputs" }, h("span", { class: "help" }, "Files from this answer, also in the attach menu:"), fileChips(rest, null, "left")));
    fill(actions, copyAction(m.text, "Copy answer"),
      isLast ? iconButton("refresh", "Regenerate", () => act(`api/messages/${m.id}/regenerate`)) : null,
      iconButton("fork", "Fork: continue from here in a new chat", () => forkAt(m)),
      readerButton(m),
      h("span", { class: "meta" }, bits.join(" · ")));
  } else if (m.status === "running" || m.status === "queued") {
    const queuedAtSite = m.status === "running" && st.current === m.id && st.state === "queued";
    const label = m.status === "queued" ? "Waiting for its turn" : queuedAtSite ? "Queued by AI Studio" : "Thinking";
    const partial = S.partials[m.id];
    fill(body,
      h("div", { "data-partial-calls": m.id }, callsBlock(S.partialCalls[m.id], true)),
      h("div", { class: "md partial", "data-partial": m.id }),
      h("div", { class: "thinking", "data-thinking": m.id, hidden: partial ? true : null },
        h("span", { class: "shimmer" }, label),
        m.status === "running" ? h("span", { "data-elapsed": m.updated }, ago(m.updated)) : null,
        m.tries > 1 ? h("span", {}, `· try ${m.tries}`) : null));
    if (partial) streamMd($("[data-partial]", body), partial);
    const stopBtn = h("button", { class: "small", onclick: () => { stopBtn.disabled = true; fill(stopBtn, h("span", { class: "spinner" }), "Stopping…"); act(`api/messages/${m.id}/cancel`); } },
      icon("stop"), m.status === "queued" ? "Cancel" : "Stop");
    fill(actions, stopBtn,
      queuedAtSite ? h("span", { class: "meta" }, "AI Studio shows “Thinking” while a request waits in its queue") : null);
  } else if (m.status === "held") {
    fill(body, h("div", { class: "notice" }, "Not started: this batch hasn't been started yet."));
  } else if (m.status === "retrying") {
    const waiting = ["tab", "offline", "limit"].includes(m.error_kind);
    fill(body, h("div", { class: `notice ${waiting && m.error_kind !== "limit" ? "" : "warn"}` },
      h("div", {}, h("b", {}, m.error_kind === "limit" ? "Usage limit: " : waiting ? "Waiting: " : `Try ${m.tries} failed: `), m.error),
      h("div", { class: "help" }, KIND_HINT[m.error_kind] || "", " ",
        h("span", { "data-until": m.next_try_at }, m.next_try_at ? `Trying again in ${Math.max(0, Math.round(m.next_try_at - Date.now() / 1000))} s.` : "")),
      h("div", { class: "row" },
        h("button", { class: "small tonal", onclick: () => act(`api/messages/${m.id}/retry`) }, "Retry now"),
        h("button", { class: "small", onclick: () => act(`api/messages/${m.id}/cancel`) }, "Cancel")),
      attemptsList(m)));
  } else if (m.status === "cancelled" && m.text) {
    fill(body, renderMd(m.text), h("div", { class: "notice", style: "margin-top:12px" }, h("b", {}, "Stopped"),
      h("div", { class: "row" }, h("button", { class: "small tonal", onclick: () => act(`api/messages/${m.id}/retry`) }, icon("refresh"), "Try again"))));
    fill(actions, copyAction(m.text, "Copy answer"), iconButton("fork", "Fork: continue from here in a new chat", () => forkAt(m)), readerButton(m));
  } else {
    const cancelled = m.status === "cancelled";
    fill(body, h("div", { class: `notice ${cancelled ? "" : "bad"}` },
      h("div", {}, h("b", {}, cancelled ? "Stopped" : `Failed after ${m.tries} ${m.tries === 1 ? "try" : "tries"}: `), cancelled ? "" : m.error),
      !cancelled ? h("div", { class: "help" }, KIND_HINT[m.error_kind] || "") : null,
      h("div", { class: "row" }, h("button", { class: "small tonal", onclick: () => act(`api/messages/${m.id}/retry`) }, icon("refresh"), "Try again")),
      attemptsList(m)));
  }
  if ((meta.warnings || []).length) {
    warnings = h("details", { class: "warnings" }, h("summary", {}, `${meta.warnings.length} setting${meta.warnings.length > 1 ? "s" : ""} not applied`),
      h("ul", {}, meta.warnings.map((w) => h("li", {}, w))));
  }
  return h("div", { class: "turn model", "data-id": m.id }, head, body, warnings ? h("div", { class: "body" }, warnings) : null,
    actions.childNodes.length ? actions : null);
}

// The files an answer wrote, in the answer: generated images in place, file cards linked to
// the saved files. Returns the ids of the files shown as cards.
function linkOutputs(md, outputs) {
  // Generated images take the place of their "[Generated image]" marks, in order.
  const images = outputs.filter((f) => /^image\//.test(f.type || "") && !f.forgotten);
  const marks = $$("p", md).filter((p) => p.textContent.trim() === "[Generated image]");
  const pictures = images.map((f) => h("a", { class: "gen-image", href: `api/files/${f.id}`, target: "_blank", title: f.name },
    h("img", { src: `api/files/${f.id}`, alt: "Generated image", loading: "lazy" })));
  marks.forEach((p, i) => { if (pictures[i]) p.replaceWith(pictures[i]); });
  if (pictures.length > marks.length) md.append(h("div", { class: "gen-images" }, pictures.slice(marks.length)));
  // File cards get the saved file: Download from here, and Open for a web page or SVG.
  const byName = new Map(outputs.map((f) => [f.name, f]));
  const shown = new Set();
  for (const card of $$(".file-card", md)) {
    const f = byName.get(card.dataset.name);
    if (!f) continue;
    shown.add(f.id);
    const dl = $("[data-role=download]", card);
    if (f.forgotten) {
      dl.replaceWith(h("span", { class: "file-forgotten", title: "Forgotten: no longer on this computer (Copy still works)" }, "forgotten"));
      continue;
    }
    dl.dataset.saved = "1";
    dl.href = `api/files/${f.id}?download=1`;
    if (["html", "htm", "svg"].includes(card.dataset.ext)) {
      $("[data-role=open]", card).replaceWith(h("a", { class: "button small", href: `api/files/${f.id}`, target: "_blank", rel: "noopener",
        title: "Open in a new tab. It runs sandboxed: it can't reach this app or your login." }, icon("tab"), "Open"));
    }
  }
  return shown;
}

function callsBlock(calls, open = false) {
  if (!calls?.length) return null;
  const n = calls.length;
  const failed = calls.filter((c) => c.error).length;
  return h("details", { class: "calls", open: open || null },
    h("summary", {}, `${n} function call${n > 1 ? "s" : ""}${failed ? ` · ${failed} failed` : ""}`),
    calls.map((c) => h("div", { class: `call${c.error ? " bad" : ""}` },
      h("div", { class: "mono" }, `${c.name}(${JSON.stringify(c.args ?? {})})`,
        c.ms != null ? h("span", { class: "took" }, ` · ${c.ms < 1000 ? `${c.ms} ms` : `${(c.ms / 1000).toFixed(1)} s`}`) : null),
      responseView(c.response), filesBlock(c.files))));
}

const partialFrames = {};
function updatePartial(id) {
  if (partialFrames[id]) return;
  partialFrames[id] = requestAnimationFrame(() => {
    delete partialFrames[id];
    const el = document.querySelector(`[data-partial="${CSS.escape(id)}"]`);
    if (!el) return;
    // The function calls so far, drawn again only when they change (keeping what you opened).
    const calls = document.querySelector(`[data-partial-calls="${CSS.escape(id)}"]`);
    const sig = JSON.stringify(S.partialCalls[id] || []);
    if (calls && calls.dataset.sig !== sig) {
      const next = h("div", {}, callsBlock(S.partialCalls[id], true));
      keepOpen(calls, next);
      fill(calls, ...next.childNodes);
      calls.dataset.sig = sig;
    }
    streamMd(el, S.partials[id] || "");
    const th = document.querySelector(`[data-thinking="${CSS.escape(id)}"]`);
    if (th) th.hidden = !!S.partials[id];
    S.keep?.settle();
  });
}

setInterval(() => {
  for (const el of $$("[data-elapsed]")) el.textContent = ago(Number(el.dataset.elapsed));
  for (const el of $$("[data-until]")) {
    const s = Math.max(0, Math.round(Number(el.dataset.until) - Date.now() / 1000));
    el.textContent = s >= 3600 ? `Trying again in ${Math.floor(s / 3600)} h ${Math.floor((s % 3600) / 60)} min.`
      : s >= 120 ? `Trying again in ${Math.floor(s / 60)} min.` : `Trying again in ${s} s.`;
  }
}, 1000);

// ------------------------------------------------------------------ composer

const saveDraftSoon = debounce((key, d) => Drafts.set(key, d), 250);

function buildComposer() {
  const key = S.chat.id || "new";
  const draft = Drafts.get(key);
  const uploading = [];
  const ta = h("textarea", { id: "composer-text", rows: 1, placeholder: "Ask anything", "aria-label": "Message", value: draft.text });
  const fileInput = h("input", { type: "file", multiple: true, hidden: true });
  const chips = h("div", { class: "chips" });
  const send = h("button", { class: "send-btn", title: "Send (Enter)", "aria-label": "Send" }, icon("send"));
  const hint = h("span", { class: "hint" });
  let sending = false;

  const persist = () => saveDraftSoon(key, draft);
  const refresh = () => {
    fill(chips, fileChips([...draft.files, ...uploading], (f) => { draft.files = draft.files.filter((x) => x !== f); persist(); refresh(); }) || []);
    hint.textContent = uploading.length ? `Uploading ${uploading.length} file${uploading.length > 1 ? "s" : ""}…`
      : draft.files.length && providerOf(S.chat.settings) === "aistudio" ? "AI Studio saves attached files to your Google Drive" : "";
    send.disabled = sending || uploading.length > 0 || (!draft.text.trim() && !draft.files.length);
  };
  const grow = () => { ta.style.height = "auto"; ta.style.height = `${Math.min(ta.scrollHeight, window.innerHeight * 0.4)}px`; };
  const attachMenu = (anchor) => showAttachMenu(anchor, () => fileInput.click(), (f) => {
    if (draft.files.some((x) => x.id === f.id)) return;
    draft.files.push(f); persist(); refresh();
  });
  const addFiles = async (list) => {
    for (const file of list) {
      const u = { name: file.name, uploading: true };
      uploading.push(u);
      refresh();
      try {
        const res = await fetch("api/files", { method: "POST", body: file,
          headers: { "Content-Type": file.type || "application/octet-stream", "X-Filename": encodeURIComponent(file.name) } });
        if (!res.ok) throw new Error(`Uploading ${file.name} failed`);
        draft.files.push(await res.json());
        persist();
      } catch (e) { fail(e); }
      uploading.splice(uploading.indexOf(u), 1);
      refresh();
    }
  };
  const submit = async () => {
    if (send.disabled) return;
    sending = true;
    refresh();
    const text = draft.text, files = [...draft.files];
    const body = { text, attachments: files.map((f) => f.id) };
    try {
      let chatId = S.chat.id;
      if (!chatId) {
        // A new chat exists on the server only from its first message.
        saveSettingsSoon.flush();
        const first = text.trim().split("\n")[0] || files[0]?.name || "New chat";
        const c = await api("POST", "api/chats", { title: first.length > 60 ? `${first.slice(0, 60)}…` : first, settings: S.chat.settings });
        chatId = c.id;
        const r = await api("POST", `api/chats/${chatId}/messages`, body);
        S.cache.set(chatId, { ...c, title: r.user.text ? c.title : c.title, messages: [r.user, r.answer] });
        // Live updates may have arrived first (it may be running already): never overwrite them.
        if (!S.chats.has(chatId)) S.chats.set(chatId, { ...c, provider: providerOf(c.settings), state: "queued", count: 2 });
        store("lastProvider", providerOf(c.settings));
        Drafts.set("new", { text: "", files: [] });
        store("newSettings", null);
        location.hash = `#chat/${chatId}`;
        return;
      }
      const r = await api("POST", `api/chats/${chatId}/messages`, body);
      for (const m of [r.user, r.answer]) {
        if (!S.chat.messages.some((x) => x.id === m.id)) S.chat.messages.push(m);
      }
      draft.text = ""; draft.files = [];
      Drafts.set(key, draft);
      ta.value = "";
      grow();
      renderMessages(true);
    } catch (e) { fail(e); }
    finally { sending = false; refresh(); }
  };

  ta.addEventListener("input", () => { draft.text = ta.value; persist(); grow(); refresh(); });
  ta.addEventListener("keydown", (e) => {
    if (e.key === "Enter" && !e.shiftKey && !e.isComposing && !TOUCH) { e.preventDefault(); submit(); }
  });
  ta.addEventListener("paste", (e) => {
    const files = [...(e.clipboardData?.files || [])];
    if (files.length) { e.preventDefault(); addFiles(files); return; }
    // Long text: offer to attach it as a file instead of filling the message with it.
    const text = e.clipboardData?.getData("text/plain") || "";
    if (!UI.get("askLongPaste") || (text.length < LONG_PASTE_CHARS && text.split("\n").length < LONG_PASTE_LINES)) return;
    e.preventDefault();
    const start = ta.selectionStart, end = ta.selectionEnd;
    askLongPaste(text).then((choice) => {
      if (choice === "file") {
        const stamp = new Date().toISOString().slice(0, 19).replace(/[-:]/g, "").replace("T", "-");
        addFiles([new File([text], `pasted-${stamp}.txt`, { type: "text/plain" })]);
      } else if (choice === "text") {
        ta.focus();
        ta.setRangeText(text, start, end, "end");
        ta.dispatchEvent(new Event("input"));
      }
    });
  });
  fileInput.addEventListener("change", () => { addFiles([...fileInput.files]); fileInput.value = ""; });
  send.addEventListener("click", submit);

  const card = h("div", { class: "composer-card" }, chips, ta,
    h("div", { class: "bar" },
      iconButton("attach", "Attach files: upload, or pick a recent one", (e) => attachMenu(e.currentTarget)),
      hint, h("span", { class: "grow" }), send), fileInput);
  let depth = 0;
  card.addEventListener("dragenter", (e) => { e.preventDefault(); depth++; card.classList.add("drop"); });
  card.addEventListener("dragover", (e) => e.preventDefault());
  card.addEventListener("dragleave", () => { if (--depth <= 0) { depth = 0; card.classList.remove("drop"); } });
  card.addEventListener("drop", (e) => { e.preventDefault(); depth = 0; card.classList.remove("drop"); addFiles([...e.dataTransfer.files]); });
  setTimeout(() => { grow(); refresh(); });
  return h("div", { class: "composer" }, card,
    h("div", { class: "composer-note" }, TOUCH ? "Runs in a Temporary chat; the history stays on this computer"
      : "Enter to send · Shift+Enter for a new line · Runs in a Temporary chat; the history stays on this computer"));
}

// The attach menu: upload, or pick one of your recent files (uploads and files answers wrote),
// all kept on this computer. Forget deletes a file from it.
async function showAttachMenu(anchor, upload, pick) {
  if ($(".popover.attach")) return closePopover();
  closePopover();
  const list = h("div", { class: "recent" }, h("div", { class: "help" }, "Loading…"));
  const search = h("input", { type: "search", placeholder: "Search recent files", "aria-label": "Search recent files" });
  const pop = h("div", { class: "popover attach" },
    h("button", { class: "upload-row", onclick: () => { closePopover(); upload(); } }, icon("upload"), "Upload from this computer…"),
    h("h3", {}, "Recent files"), search, list);
  const main = $("#main"), r = anchor.getBoundingClientRect(), mr = main.getBoundingClientRect();
  pop.style.bottom = `${mr.bottom - r.top + 8}px`;
  pop.style.left = `${Math.max(8, r.left - mr.left - 8)}px`;
  main.append(pop);
  const away = (e) => { if (!pop.contains(e.target) && !anchor.contains(e.target) && !e.target.closest("#modal-root")) closePopover(); };
  watchPopover(pop, away);
  const draw = () => {
    const q = search.value.trim().toLowerCase();
    const files = (S.recentFiles || []).filter((f) => !q || f.name.toLowerCase().includes(q));
    fill(list, files.length ? files.slice(0, 60).map((f) => h("div", { class: "recent-row" },
      h("button", { class: "pick", title: `Attach ${f.name}`, onclick: () => { pick(f); closePopover(); } },
        icon("file"), h("span", { class: "name" }, f.name),
        h("span", { class: "sub" }, [f.origin === "output" ? "from an answer" : "uploaded", fmtSize(f.size), since(f.used || f.created)].join(" · "))),
      h("a", { class: "icon button", href: `api/files/${f.id}`, target: "_blank", title: "Open", "aria-label": `Open ${f.name}` }, icon("tab")),
      iconButton("trash", "Forget: delete it from this computer", async () => {
        if (!await confirmDialog("Forget this file?", `${f.name} is deleted from this computer. Chats that had it show it as forgotten, and it can't be sent again.`, "Forget", true)) return;
        try { await api("DELETE", `api/files/${f.id}`); S.recentFiles = S.recentFiles.filter((x) => x.id !== f.id); draw(); toast(`Forgot ${f.name}`); }
        catch (e) { fail(e); }
      })))
      : h("div", { class: "help" }, q ? "No file matches." : "Files you upload and files answers write show up here."));
  };
  search.addEventListener("input", draw);
  try { S.recentFiles = await api("GET", "api/files"); } catch (e) { fail(e); S.recentFiles = []; }
  draw();
  if (!TOUCH) search.focus();
}

const LONG_PASTE_CHARS = 4000, LONG_PASTE_LINES = 80;

function askLongPaste(text) {
  const lines = text.split("\n").length;
  return new Promise((resolve) => {
    let done = false;
    const finish = (v, close) => { if (!done) { done = true; resolve(v); } close(); };
    const preview = text.slice(0, 400) + (text.length > 400 ? "…" : "");
    const close = modal("Attach the pasted text as a file?",
      h("div", {},
        h("p", {}, `You're pasting ${text.length.toLocaleString()} characters (${lines.toLocaleString()} lines). As a file, the model gets it whole and your message stays short; as text, it becomes part of the message.`),
        h("pre", { class: "paste-preview" }, preview)),
      (c) => [
        h("button", { onclick: () => finish(null, c) }, "Cancel"),
        h("button", { onclick: () => finish("text", c) }, "Paste as text"),
        h("button", { class: "primary", onclick: () => finish("file", c) }, "Attach as file")]);
    // Esc or a click outside cancels.
    close.onclose = () => { if (!done) { done = true; resolve(null); } };
  });
}

// ------------------------------------------------------------------ settings panel

const saveSettingsSoon = debounce(async (chatId, settings) => {
  try { await api("PATCH", `api/chats/${chatId}`, { settings }); } catch (e) { fail(e); }
}, 400);
const saveBatchSoon = debounce(async (bid, settings) => {
  try { await api("PATCH", `api/batches/${bid}`, { settings }); } catch (e) { fail(e); }
}, 400);
const saveDefaultsSoon = debounce(async (settings) => {
  try { await api("PUT", "api/defaults", settings); } catch (e) { fail(e); }
}, 400);

function settingsTarget() {
  if (S.view.kind === "batch" && S.batch) return { kind: "batch", settings: S.batch.settings };
  if (S.view.kind === "chat" && S.chat && !S.chat.loading) return { kind: "chat", settings: S.chat.settings };
  if (S.view.kind === "new" && S.chat) return { kind: "new", settings: S.chat.settings };
  return null;
}

function changeSetting(mutate, rerender = false) {
  const t = settingsTarget();
  if (!t) return;
  t.settings.controls ||= {};
  t.settings.texts ||= {};
  mutate(t.settings);
  if (t.kind === "chat") { saveSettingsSoon(S.chat.id, t.settings); S.cache.set(S.chat.id, S.chat); }
  else if (t.kind === "batch") saveBatchSoon(S.batch.id, t.settings);
  else if (t.kind === "new") store("newSettings", t.settings);
  if (rerender) renderSettings();
  renderTopbarSoon();
}

function controlsFor(provider, model) {
  const by = capsOf(provider)?.by_model || {};
  if (model && by[model]) return { controls: by[model].controls, from: model, exact: true };
  const last = capsOf(provider)?.last_model;
  if (last && by[last]) return { controls: by[last].controls, from: last, exact: false };
  const any = Object.keys(by)[0];
  return any ? { controls: by[any].controls, from: any, exact: false } : { controls: [], from: null, exact: false };
}

// Re-rendering the panel keeps whatever has focus focused, with its cursor and scroll.
function renderSettings() {
  const panel = document.getElementById("settings");
  const active = document.activeElement;
  const focusKey = panel.contains(active) ? active.dataset.key : null;
  const sel = focusKey && "selectionStart" in active ? [active.selectionStart, active.selectionEnd] : null;
  const scroll = panel.scrollTop;
  const open = Object.fromEntries($$("details[data-key]", panel).map((d) => [d.dataset.key, d.open]));
  fill(panel, settingsNodes(open));
  panel.scrollTop = scroll;
  if (focusKey) {
    const el = panel.querySelector(`[data-key="${CSS.escape(focusKey)}"]`);
    if (el) { el.focus({ preventScroll: true }); if (sel) try { el.setSelectionRange(...sel); } catch { /* not text */ } }
  }
}

function section(key, title, open, ...kids) {
  return h("details", { class: "section", "data-key": key, open: open ?? true }, h("summary", {}, title), kids);
}

function settingsNodes(open) {
  // A code session has its own details there (code.js).
  const session = typeof Code !== "undefined" ? Code.sessionPanel() : null;
  if (session) return session;
  const t = settingsTarget();
  const head = h("div", { class: "set-head" }, h("h2", {}, "Run settings"),
    h("div", { style: "display:flex;gap:2px" },
      t ? iconButton("refresh", "Read the options again from the site", () => scan(providerOf(t.settings), t.settings.model, true)) : null,
      iconButton("close", "Hide run settings", () => toggleSettings(false))));
  if (!t) return [head, h("p", { class: "set-sub" }, "Open a chat to change its settings.")];
  const s = t.settings;
  s.controls ||= {};
  s.texts ||= {};
  const p = providerOf(s);
  const caps = capsOf(p);
  const models = caps?.models || [];
  const { controls, from, exact } = controlsFor(p, s.model);
  const nodes = [head, h("p", { class: "set-sub" }, {
    chat: "For this chat. Applied before each run.",
    batch: "For every chat in this batch.",
    new: "For the new chat. Your choices are remembered.",
  }[t.kind])];

  // Site
  nodes.push(h("div", { class: "card" },
    h("label", { class: "field" }, "Run on"),
    t.kind === "batch" ? h("div", {}, PROVIDER_LABEL[p]) : h("div", { class: "seg", role: "radiogroup", "aria-label": "Site" },
      ["aistudio", "gemini"].map((x) => h("button", { class: p === x ? "on" : "", role: "radio", "aria-checked": String(p === x), onclick: () => {
        if (x === p) return;
        changeSetting((st) => { Object.assign(st, freshSettings(x, { system: st.system, skills: st.skills })); }, true);
        if (t.kind === "chat" && S.chat.messages.length) toast(`The next message runs in the ${PROVIDER_LABEL[x]}; the conversation is replayed there`);
        renderMessages();
      } }, PROVIDER_LABEL[x]))),
    p === "gemini" ? h("p", { class: "help" }, "Temporary chats in the Gemini app, with your Google AI plan. It has no tools, and system instructions lead the first message.") : null,
    S.status?.limits?.[p] ? h("p", { class: "help", style: "color:var(--warn)" }, `Usage limit reached; resets ${S.status.limits[p].when}.`) : null,
    p === "gemini" && S.status?.usage?.gemini?.limits?.length ? h("p", { class: "help" },
      S.status.usage.gemini.limits.map((x) => `${x.name}: ${x.percent}%`).join(" · "), " ",
      h("button", { class: "link", onclick: () => { location.hash = "#usage"; } }, "Details")) : null));

  if (!caps) {
    nodes.push(h("div", { class: "card" },
      h("p", { class: "help", style: "margin:0" }, `${PROVIDER_LABEL[p]}'s options haven't been read yet. They're read once a tab is ready, or now:`),
      h("div", { class: "set-actions", style: "margin-top:10px" }, h("button", { class: "small tonal", onclick: () => scan(p, null, true) }, "Read options now"))));
  }

  // Model and system instructions
  const modelSel = h("select", { id: "set-model", "data-key": "model", onchange: (e) => changeSetting((x) => { x.model = e.target.value || null; }, true) },
    h("option", { value: "" }, "As the site has it"),
    models.map((m) => h("option", { value: m.id, selected: m.id === s.model ? "selected" : null }, m.name && m.name !== m.id ? m.name : m.id)),
    s.model && !models.some((m) => m.id === s.model) ? h("option", { value: s.model, selected: "selected" }, s.model) : null);
  nodes.push(h("div", { class: "card" },
    h("label", { class: "field", for: "set-model" }, "Model"), modelSel,
    s.model && from && !exact && p === "aistudio" ? h("p", { class: "help" }, `Options below were read for ${from}. `,
      h("button", { class: "link", onclick: () => scan(p, s.model, false) }, `Read them for ${s.model}`)) : null,
    h("label", { class: "field", for: "set-system" }, "System instructions"),
    h("textarea", { id: "set-system", "data-key": "system", rows: 4, value: s.system ?? "", placeholder: "Optional tone and style instructions",
      oninput: (e) => changeSetting((x) => { x.system = e.target.value; }) })));

  if (t.kind !== "batch") nodes.push(skillsCard(t, s));

  const switches = controls.filter((c) => c.kind === "switch");
  const others = controls.filter((c) => ["select", "number", "range", "chips"].includes(c.kind));
  const safety = controls.filter((c) => c.kind === "safety" || c.kind === "safety-select");

  if (others.length) nodes.push(section("gen", "Generation", open.gen, h("div", { class: "card", style: "margin-top:0" }, others.map((c) => controlInput(c, s)))));

  if (switches.length && p === "aistudio") {
    const rows = [];
    for (const c of switches) {
      const on = s.controls[c.key] ?? c.value;
      const set = s.controls[c.key] !== undefined;
      rows.push(h("div", { class: `switch-row${on ? "" : " off"}` },
        h("span", { class: "lbl" }, c.label, set ? null : h("span", { class: "unset" }, " · as AI Studio has it")),
        h("label", { class: "toggle", title: c.disabled ? "AI Studio showed this as unavailable for the scanned model" : null },
          h("input", { type: "checkbox", checked: on, "aria-label": c.label, "data-key": c.key,
            onchange: (e) => changeSetting((x) => { x.controls[c.key] = e.target.checked; }, true) }),
          h("span"))));
      if (on && c.label === FUNCTION_SWITCH) rows.push(functionPicker(s));
      const textLabel = (c.label === FUNCTION_SWITCH && S.functions.functions.length ? "More declarations (JSON, optional)" : null) ||
        TEXT_SWITCHES[c.label] || (c.editable ? `${c.label} text` : null);
      if (on && textLabel) {
        const err = h("div", { class: "help" });
        const ta = h("textarea", { rows: 6, class: "mono", value: s.texts[c.label] ?? "", "data-key": `text:${c.label}`,
          placeholder: c.label === "Structured outputs" ? '{"type": "object", "properties": {...}}' : "",
          "aria-label": textLabel, oninput: (e) => { changeSetting((x) => { x.texts[c.label] = e.target.value; }); checkJson(e.target, err); } });
        rows.push(h("label", { class: "field" }, textLabel), ta, err);
        checkJson(ta, err);
      }
    }
    nodes.push(section("tools", "Tools", open.tools, h("div", { class: "card", style: "margin-top:0" }, rows)));
  }

  if (p === "aistudio") {
    nodes.push(section("safety", "Safety settings", open.safety ?? false, h("div", { class: "card", style: "margin-top:0" },
      h("p", { class: "help", style: "margin:0" }, "Always Off: every filter is set to its least restrictive level before each new chat."),
      safety.length ? h("p", { class: "help" }, safety.map((c) => c.label).join(", ")) : null)));
  }

  const known = new Set(controls.map((c) => c.key));
  const extra = Object.keys(s.controls).filter((k) => !known.has(k) && !k.startsWith("safety:"));
  if (extra.length) {
    nodes.push(section("extra", "Other saved settings", open.extra ?? false, h("div", { class: "card", style: "margin-top:0" },
      extra.map((k) => h("div", { class: "switch-row" }, h("span", { class: "lbl mono" }, `${k.split(":").slice(1).join(":")} = ${JSON.stringify(s.controls[k])}`),
        h("button", { class: "small", onclick: () => changeSetting((x) => { delete x.controls[k]; }, true) }, "Remove"))))));
  }

  if (t.kind === "chat" || t.kind === "new") {
    nodes.push(h("div", { class: "set-actions" },
      h("button", { class: "small", onclick: async () => {
        try { await api("PUT", "api/defaults", { ...s, provider: p }); toast(`Saved as the default for new ${PROVIDER_LABEL[p]} chats`); } catch (e) { fail(e); }
      } }, "Save as default"),
      h("button", { class: "small", onclick: () => {
        if (!defaultsOf(p)) return toast("No defaults yet");
        changeSetting((x) => { Object.assign(x, freshSettings(p)); }, true);
      } }, "Reset to default")));
  }
  const at = capsOf(p)?.by_model?.[from]?.scanned_at;
  if (at) nodes.push(h("p", { class: "help" }, `Options read from ${PROVIDER_LABEL[p]} ${ago(at)} ago.`));
  for (const w of caps?.warnings || []) nodes.push(h("p", { class: "help" }, w));
  return nodes;
}

// Skills: chosen when a chat starts, then fixed (the chat keeps a copy of their text).
const skillId = (x) => (typeof x === "string" ? x : x?.id);
function skillNames(list) {
  return (list || []).map((x) => (typeof x === "string" ? S.skills.find((k) => k.id === x)?.name || x : x.name || x.id)).join(", ");
}

function skillsCard(t, s) {
  const chosen = (s.skills || []).map(skillId);
  if (t.kind === "chat") {
    return h("div", { class: "card" }, h("label", { class: "field" }, "Skills"),
      chosen.length ? h("div", { class: "skill-chosen" }, (s.skills || []).map((x) => h("span", { class: "skill-chip", title: x.description || "" }, icon("school"), x.name || skillId(x))))
        : h("p", { class: "help", style: "margin:0" }, "None."),
      h("p", { class: "help" }, "Chosen when the chat started; they can't be changed. To change them, fork the chat or start a new one."));
  }
  const upload = h("input", { type: "file", accept: ".md,text/markdown,text/plain", hidden: true, onchange: async () => {
    const f = upload.files[0];
    upload.value = "";
    if (!f) return;
    try {
      const res = await fetch("api/skills", { method: "POST", body: f, headers: { "Content-Type": "text/markdown", "X-Filename": encodeURIComponent(f.name) } });
      const data = await res.json();
      if (!res.ok) throw new Error(data.detail || "Adding the skill failed");
      S.skills = await api("GET", "api/skills");
      changeSetting((x) => { x.skills = [...new Set([...(x.skills || []).map(skillId), data.id])]; }, true);
      toast(`Added the skill ${data.name}`);
    } catch (e) { fail(e); }
  } });
  return h("div", { class: "card" }, h("label", { class: "field" }, "Skills"),
    S.skills.length ? S.skills.map((k) => h("div", { class: "skill-row" },
      h("label", { class: "toggle" }, h("input", { type: "checkbox", checked: chosen.includes(k.id), "aria-label": k.name,
        onchange: (e) => changeSetting((x) => {
          const ids = new Set((x.skills || []).map(skillId));
          e.target.checked ? ids.add(k.id) : ids.delete(k.id);
          x.skills = [...ids];
        }, true) }), h("span")),
      h("div", { class: "skill-text" }, h("div", { class: "skill-name" }, k.name), k.description ? h("div", { class: "help skill-desc", title: k.description }, k.description) : null),
      iconButton("trash", `Delete the skill ${k.name}`, async () => {
        if (!await confirmDialog("Delete this skill?", `${k.name} is deleted from this computer. Chats and code sessions that started with it keep their copy.`, "Delete", true)) return;
        try { await api("DELETE", `api/skills/${k.id}`); S.skills = S.skills.filter((x) => x.id !== k.id); changeSetting((x) => { x.skills = (x.skills || []).map(skillId).filter((i) => i !== k.id); }, true); }
        catch (e) { fail(e); }
      })))
      : h("p", { class: "help", style: "margin:0" }, "No skills yet."),
    h("p", { class: "help" }, "Switched on for the whole chat when it starts, and fixed after that; code sessions can pick from the same library (their Skills card), keeping a copy from when they start. A skill is a Markdown file (a SKILL.md) with its name and description at the top."),
    h("div", { class: "set-actions" }, h("button", { class: "small tonal", onclick: () => upload.click() }, icon("upload"), "Add a skill…"), upload));
}

function functionPicker(s) {
  const sets = (S.functions.toolsets || []).map((t) => ({ ...t, functions: t.functions.filter((f) => f.enabled) }))
    .filter((t) => t.functions.length);
  const known = new Set(sets.flatMap((t) => t.functions.map((f) => f.name)));
  const chosen = new Set(s.functions || []);
  const set = (names, yes) => {
    changeSetting((x) => {
      const now = new Set(x.functions || []);
      for (const n of names) yes ? now.add(n) : now.delete(n);
      x.functions = [...now];
    }, true);
  };
  const missing = [...chosen].filter((n) => !known.has(n));
  return [
    h("label", { class: "field" }, "Functions this computer answers"),
    h("p", { class: "help" }, "Ticked functions are declared in AI Studio. When the model calls one, the server runs it and sends back the result. ",
      h("a", { href: "#settings/tools", onclick: (e) => { e.preventDefault(); openPrefs("tools"); } }, "Manage tools")),
    sets.map((t) => {
      const names = t.functions.map((f) => f.name);
      const n = names.filter((x) => chosen.has(x)).length;
      const box = h("input", { type: "checkbox", checked: n === names.length, onchange: (e) => set(names, e.target.checked) });
      box.indeterminate = n > 0 && n < names.length;
      return h("details", { class: "fn-group", open: (n > 0 && n < names.length) || null },
        h("summary", {}, h("label", { class: "fn-row", onclick: (e) => e.stopPropagation() }, box,
          h("span", {}, h("b", {}, t.title), h("span", { class: "desc" }, ` · ${n}/${names.length}`),
            t.status && !t.status.ok ? h("div", { class: "desc", style: "color:var(--bad)" }, t.status.detail) : null))),
        t.functions.map((f) => h("label", { class: "fn-row sub", title: f.description },
          h("input", { type: "checkbox", checked: chosen.has(f.name), onchange: (e) => set([f.name], e.target.checked) }),
          h("span", { class: "mono" }, f.name))));
    }),
    missing.map((n) => h("label", { class: "fn-row" },
      h("input", { type: "checkbox", checked: true, onchange: () => set([n], false) }),
      h("span", {}, h("span", { class: "mono" }, n), h("div", { class: "desc", style: "color:var(--bad)" }, "Turned off or not on the server any more")))),
  ];
}

function checkJson(ta, out) {
  const v = ta.value.trim();
  if (!v) { out.textContent = ""; return; }
  try { JSON.parse(v); out.textContent = "Valid JSON"; out.style.color = "var(--ok)"; }
  catch (e) { out.textContent = `Not valid JSON: ${e.message}`; out.style.color = "var(--bad)"; }
}

function controlInput(c, s) {
  const id = `ctl-${c.key.replace(/[^\w]/g, "_")}`;
  const set = s.controls[c.key] !== undefined;
  const value = s.controls[c.key] ?? c.value;
  const label = h("label", { class: "field", for: id }, c.label, set ? null : h("span", { class: "unset" }, " · as the site has it"));
  const save = (v) => changeSetting((x) => { x.controls[c.key] = v; });
  if (c.kind === "select" || c.kind === "safety-select") {
    const opts = [...new Set([...(c.options || []), value].filter((x) => x !== null && x !== undefined && x !== ""))];
    return [label, h("select", { id, "data-key": c.key, onchange: (e) => { save(e.target.value); renderSettings(); }, disabled: c.disabled || null },
      opts.map((o) => h("option", { value: o, selected: o === value ? "selected" : null }, o)))];
  }
  if (c.kind === "number") {
    return [label, h("input", { id, "data-key": c.key, type: "number", value: value ?? "", min: c.min ?? null, max: c.max ?? null, step: c.step ?? null,
      onchange: (e) => save(e.target.value === "" ? null : Number(e.target.value)) })];
  }
  if (c.kind === "range" || c.kind === "safety") {
    const out = h("span", { class: "val" }, value === c.value && c.valueText ? c.valueText : String(value));
    return [label, h("div", { class: "range-row" },
      h("input", { id, "data-key": c.key, type: "range", min: c.min, max: c.max, step: c.step || 1, value,
        oninput: (e) => { out.textContent = e.target.value; }, onchange: (e) => save(Number(e.target.value)) }), out)];
  }
  if (c.kind === "chips") {
    return [h("label", { class: "field", for: id }, `${c.label} (one per line)`),
      h("textarea", { id, "data-key": c.key, rows: 2, value: (value || []).join("\n"),
        onchange: (e) => save(e.target.value.split("\n").map((x) => x.trim()).filter(Boolean)) })];
  }
  return [];
}

async function scan(provider, model, models) {
  toast(model ? `Reading ${PROVIDER_LABEL[provider]}'s options for ${model}…` : `Reading ${PROVIDER_LABEL[provider]}'s options…`);
  try {
    const r = await api("POST", "api/scan", { provider, model: model || null, models: !!models });
    if (r.providers) S.providers = r.providers;
    const t = settingsTarget();
    if (t && providerOf(t.settings) === provider && !t.settings.model && r.defaults?.model && t.kind === "new") {
      Object.assign(t.settings, freshSettings(provider, { system: t.settings.system }));
      store("newSettings", t.settings);
    }
    renderSettings();
    renderTopbar();
    toast(`Options read from ${PROVIDER_LABEL[provider]}`);
  } catch (e) { fail(e); }
}

// ------------------------------------------------------------------ tools view

async function reloadTools() {
  S.functions = await api("GET", "api/tools");
  renderTools();
}

const TOOL_TESTS = {};

function exampleArgs(f) {
  const out = {};
  for (const [k, v] of Object.entries(f.parameters?.properties || {})) {
    if (!(f.parameters.required || []).includes(k)) continue;
    out[k] = v.enum ? v.enum[0] : { string: "", integer: 0, number: 0, boolean: false, array: [] }[v.type] ?? "";
  }
  return JSON.stringify(out, null, 1);
}

async function saveToolConfig(patch) {
  try { S.functions = await api("PUT", "api/tools/config", patch); renderTools(); } catch (e) { fail(e); renderTools(); }
}

function settingInput(t, spec) {
  const value = t.settings[spec.key];
  const save = (v) => saveToolConfig({ settings: { [t.id]: { [spec.key]: v } } });
  const id = `ts-${t.id}-${spec.key}`;
  if (spec.type === "bool") {
    return h("div", { class: "switch-row" }, h("span", { class: "lbl" }, spec.label, spec.help ? h("div", { class: "help" }, spec.help) : null),
      h("label", { class: "toggle" }, h("input", { type: "checkbox", id, checked: !!value, onchange: (e) => save(e.target.checked) }), h("span")));
  }
  const input = spec.type === "select"
    ? h("select", { id, onchange: (e) => save(e.target.value) }, spec.options.map(([v, l]) => h("option", { value: v, selected: v === value ? "selected" : null }, l)))
    : h("input", { id, type: spec.type === "number" ? "number" : "text", value: value ?? "", min: spec.min ?? null, max: spec.max ?? null,
      step: spec.type === "number" ? "any" : null, onchange: (e) => save(spec.type === "number" ? Number(e.target.value) : e.target.value) });
  return h("div", {}, h("label", { class: "field", for: id }, spec.label), input, spec.help ? h("p", { class: "help" }, spec.help) : null);
}

function responseView(resp) {
  if (!resp || typeof resp !== "object" || Array.isArray(resp)) return h("pre", {}, JSON.stringify(resp, null, 2));
  const short = {}, long = [];
  for (const [k, v] of Object.entries(resp)) {
    if (typeof v === "string" && (v.includes("\n") || v.length > 160)) long.push([k, v]);
    else short[k] = v;
  }
  return h("div", { class: "resp" },
    Object.keys(short).length ? h("pre", {}, JSON.stringify(short, null, 2)) : null,
    long.map(([k, v]) => h("div", {}, h("div", { class: "resp-key" }, k), h("pre", {}, v))));
}

function filesBlock(files) {
  if (!files?.length) return null;
  return h("div", { class: "call-files" }, files.map((f) => (f.type || "").startsWith("image/")
    ? h("a", { href: `api/files/${f.id}`, target: "_blank", title: f.name }, h("img", { src: `api/files/${f.id}`, alt: f.name, loading: "lazy" }))
    : h("a", { class: "file-chip", href: `api/files/${f.id}`, target: "_blank" }, f.name)));
}

function toolTest(f) {
  const st = TOOL_TESTS[f.name] ||= { args: exampleArgs(f) };
  const ta = h("textarea", { class: "mono", rows: Math.min(8, st.args.split("\n").length + 1), value: st.args, "aria-label": `Arguments for ${f.name}`,
    oninput: (e) => { st.args = e.target.value; } });
  const run = async () => {
    let args;
    try { args = st.args.trim() ? JSON.parse(st.args) : {}; } catch (e) { st.result = { error: `The arguments aren't valid JSON: ${e.message}` }; renderTools(); return; }
    st.running = true; renderTools();
    try { st.result = await api("POST", "api/tools/test", { name: f.name, args }); } catch (e) { st.result = { error: e.message }; }
    st.running = false; renderTools();
  };
  const r = st.result;
  return h("div", { class: "tool-test" },
    h("label", { class: "field" }, "Arguments (JSON)"), ta,
    h("div", { class: "row" }, h("button", { class: "small primary", onclick: run, disabled: st.running || null }, st.running ? "Running…" : "Run"),
      h("span", { class: "help", style: "margin:0" }, "Runs in a test session of its own (its own browser and sandbox folder).")),
    r ? h("div", { class: `call${r.error ? " bad" : ""}` },
      r.ms != null ? h("div", { class: "took" }, `${r.ms} ms`) : null,
      responseView(r.response ?? { error: r.error }), filesBlock(r.files)) : null);
}

// The Tools tab of Settings (drawn again whenever the tools change).
function renderTools() {
  const panel = $("#prefs-tools");
  if (!panel) return;
  const F = S.functions;
  const disabled = new Set((F.toolsets || []).flatMap((t) => t.functions.filter((f) => !f.enabled).map((f) => f.name)));
  const setEnabled = (names, on) => {
    for (const n of names) on ? disabled.delete(n) : disabled.add(n);
    saveToolConfig({ disabled: [...disabled] });
  };
  const sections = (F.toolsets || []).map((t) => {
    const names = t.functions.map((f) => f.name);
    const on = names.filter((n) => !disabled.has(n)).length;
    return h("section", { class: "toolset" },
      h("div", { class: "toolset-head" },
        h("h2", {}, t.title), h("span", { class: "pill" }, t.builtin ? "built-in" : "your file"),
        t.status ? h("span", { class: `pill ${t.status.ok ? "ok" : "bad"}`, title: t.status.detail }, t.status.ok ? "ready" : "not available") : null,
        h("span", { style: "flex:1" }),
        names.length ? h("button", { class: "small", onclick: () => setEnabled(names, on < names.length) }, on < names.length ? "Turn all on" : "Turn all off") : null,
        !t.builtin ? h("button", { class: "small", onclick: () => editToolFile(t.title) }, "Edit") : null,
        !t.builtin ? h("button", { class: "small danger", onclick: async () => {
          if (!await confirmDialog(`Delete ${t.title}?`, "Its functions go away for every chat.", "Delete", true)) return;
          try { S.functions = await api("DELETE", `api/tools/files/${encodeURIComponent(t.title)}`); renderTools(); } catch (e) { fail(e); }
        } }, "Delete") : null),
      t.description ? h("p", { class: "help" }, t.description) : null,
      t.status ? h("p", { class: "help" }, t.status.detail) : null,
      t.error ? h("div", { class: "notice bad", style: "margin-top:8px" }, t.error) : null,
      t.settings_spec?.length ? h("details", { class: "toolset-settings" }, h("summary", {}, "Settings"),
        h("div", { class: "grid2" }, t.settings_spec.map((spec) => settingInput(t, spec)))) : null,
      h("div", { class: "fn-table" }, t.functions.map((f) => {
        const st = TOOL_TESTS[f.name];
        return h("div", { class: `fn-item${f.enabled ? "" : " off"}` },
          h("div", { class: "fn-line" },
            h("label", { class: "toggle", title: f.enabled ? "On: chats can use it" : "Off: never declared or run" },
              h("input", { type: "checkbox", checked: f.enabled, "aria-label": `${f.name} on`, onchange: (e) => setEnabled([f.name], e.target.checked) }), h("span")),
            h("span", { class: "mono name" }, f.name),
            h("span", { class: "desc" }, f.description.split("\n")[0]),
            h("button", { class: "small", onclick: () => { TOOL_TESTS[f.name] = { ...(st || { args: exampleArgs(f) }), open: !st?.open }; renderTools(); } },
              st?.open ? "Hide test" : "Test")),
          st?.open ? h("details", { class: "fn-schema" }, h("summary", {}, "Declaration"),
            h("pre", {}, JSON.stringify({ name: f.name, description: f.description, parameters: f.parameters }, null, 2))) : null,
          st?.open ? toolTest(f) : null);
      })));
  });
  const scroller = panel.closest(".prefs-panel");
  const scroll = scroller?.scrollTop || 0;
  fill(panel, h("div", { class: "tools-view" },
    h("div", { class: "page-head" }, h("p", { class: "help", style: "flex:1;margin:0;min-width:240px" },
      "Functions the model can call in AI Studio. A chat uses the ones ticked in its run settings (under Function calling); a function turned off here is never declared or run. Saved in ",
      h("span", { class: "mono" }, F.config || ""), " and ", h("span", { class: "mono" }, F.folder || ""), "."),
      h("button", { class: "small primary", onclick: newToolFile }, icon("plus"), "New tool file"),
      h("button", { class: "small", onclick: () => reloadTools().catch(fail) }, "Reload")),
    sections));
  if (scroller) scroller.scrollTop = scroll;
}

async function newToolFile() {
  let name = await promptDialog("New tool file", "Letters, digits, _ and -.", "my_tools");
  if (!name) return;
  name = name.trim().replace(/\.py$/, "") + ".py";
  try {
    await api("PUT", `api/tools/files/${encodeURIComponent(name)}`, {});
    S.functions = await api("GET", "api/tools");
    renderTools();
    editToolFile(name);
  } catch (e) { fail(e); }
}

async function editToolFile(name) {
  let file;
  try { file = await api("GET", `api/tools/files/${encodeURIComponent(name)}`); } catch (e) { return fail(e); }
  const ta = h("textarea", { class: "mono code-editor", rows: 28, value: file.source, spellcheck: "false", "aria-label": `Source of ${name}` });
  const out = h("div", { class: "help" });
  const save = async (closeAfter) => {
    try {
      const r = await api("PUT", `api/tools/files/${encodeURIComponent(name)}`, { source: ta.value });
      S.functions = r.tools;
      renderTools();
      if (r.error) { out.textContent = `Saved, but it doesn't load: ${r.error}`; out.style.color = "var(--bad)"; return; }
      out.textContent = `Saved. Functions: ${r.functions.join(", ") || "none"}`;
      out.style.color = "var(--ok)";
      if (closeAfter) close();
    } catch (e) { out.textContent = e.message; out.style.color = "var(--bad)"; }
  };
  ta.addEventListener("keydown", (e) => {
    if (e.key === "Tab" && !e.shiftKey) { e.preventDefault(); ta.setRangeText("    ", ta.selectionStart, ta.selectionEnd, "end"); }
    if (e.key === "s" && (e.ctrlKey || e.metaKey)) { e.preventDefault(); save(false); }
  });
  const close = modal(`Edit ${name}`, [
    h("p", { class: "help" }, "Every top-level function becomes a tool (names starting with _ don't). Type hints and the docstring's Args: make the declaration. Saving applies it at once. Ctrl+S saves."),
    ta, out,
  ], (closeIt) => [
    h("button", { onclick: closeIt }, "Close"),
    h("button", { onclick: () => save(false) }, "Save"),
    h("button", { class: "primary", onclick: () => save(true) }, "Save and close"),
  ], true);
}

// ------------------------------------------------------------------ usage view
// The sites' limits (the Gemini app's usage page, and limits a site reported), and our own use,
// from what each answer recorded: real running time, AI Studio's own token counts, and the
// characters sent and received where a site shows no tokens (the Gemini app).

const USAGE_PERIODS = [[1, "Today"], [7, "7 days"], [30, "30 days"]];
const reloadUsageSoon = debounce(() => { if (S.view.kind === "usage") loadUsage().catch(fail); }, 1500);

async function openUsage() {
  S.view = { kind: "usage", id: null };
  S.chat = null;
  delete $("#view").dataset.mounted;
  fill($("#view"), h("div", { class: "page" }, h("div", { class: "inner" }, [70, 90, 60].map((w) => h("div", { class: "skeleton", style: `width:${w}%` })))));
  renderTopbar();
  renderSidebar();
  renderSettings();
  await loadUsage();
}

async function loadUsage() {
  S.usage = await api("GET", `api/stats?days=${store("usageDays") || 7}`);
  S.status = { ...S.status, usage: S.usage.usage, limits: S.usage.limits };
  renderUsage();
}

const fmtInt = (n) => Math.round(n || 0).toLocaleString();
function fmtDuration(ms) {
  const s = Math.round((ms || 0) / 1000);
  if (s < 60) return `${s} s`;
  if (s < 3600) return `${Math.floor(s / 60)} min ${s % 60 ? `${s % 60} s` : ""}`.trim();
  return `${Math.floor(s / 3600)} h ${Math.floor((s % 3600) / 60)} min`;
}
function fmtCompact(n) {
  n = n || 0;
  return n >= 1e6 ? `${(n / 1e6).toFixed(n >= 1e7 ? 0 : 1)}M` : n >= 1e4 ? `${Math.round(n / 1e3)}k` : n >= 1e3 ? `${(n / 1e3).toFixed(1)}k` : String(Math.round(n));
}

function renderUsage() {
  if (S.view.kind !== "usage" || !S.usage) return;
  const u = S.usage;
  const days = store("usageDays") || 7;
  const metric = store("usageMetric") || "time";
  const t = u.totals || {};
  const sum = (k) => Object.values(t).reduce((n, x) => n + (x[k] || 0), 0);
  const as = t.aistudio || {}, gm = t.gemini || {};

  const period = h("div", { class: "seg usage-seg", role: "radiogroup", "aria-label": "Period" },
    USAGE_PERIODS.map(([d, l]) => h("button", { class: d === days ? "on" : "", role: "radio", "aria-checked": String(d === days),
      onclick: () => { store("usageDays", d); loadUsage().catch(fail); } }, l)));

  const tiles = h("div", { class: "stats" },
    h("div", { class: "stat" }, h("b", {}, fmtInt(sum("answers"))), h("span", {}, `answers${sum("failed") ? ` · ${sum("failed")} failed` : ""}`)),
    h("div", { class: "stat" }, h("b", {}, fmtDuration(sum("ms"))), h("span", {}, "running")),
    sum("queued_ms") >= 1000 ? h("div", { class: "stat" }, h("b", {}, fmtDuration(sum("queued_ms"))), h("span", {}, "in a site's queue")) : null,
    h("div", { class: "stat" }, h("b", {}, `${fmtCompact(as.tokens_in)} / ${fmtCompact(as.tokens_out)}`),
      h("span", {}, "AI Studio tokens in / out"), as.answers && as.tokens_known < as.answers ? h("span", { class: "sub" }, `counted for ${as.tokens_known} of ${as.answers} answers`) : null),
    h("div", { class: "stat" }, h("b", {}, `${fmtCompact(gm.chars_in)} / ${fmtCompact(gm.chars_out)}`),
      h("span", {}, "Gemini app characters in / out"), h("span", { class: "sub" }, "it shows no token counts")));

  // Daily columns, stacked by site.
  const val = (x) => (metric === "time" ? x.ms : metric === "tokens" ? (x.tokens_in || 0) + (x.tokens_out || 0) : x.answers) || 0;
  const fmtVal = metric === "time" ? fmtDuration : metric === "tokens" ? fmtCompact : fmtInt;
  const max = Math.max(1, ...u.by_day.map((d) => Object.values(d.providers).reduce((n, x) => n + val(x), 0)));
  const chart = h("div", { class: "chart", role: "img", "aria-label": `${metric} per day` }, u.by_day.map((d) => {
    const parts = ["aistudio", "gemini"].map((p) => [p, val(d.providers[p] || {})]).filter(([, v]) => v > 0);
    const total = parts.reduce((n, [, v]) => n + v, 0);
    const date = new Date(`${d.date}T12:00:00`);
    return h("div", { class: "chart-col", title: `${date.toLocaleDateString()}: ${total ? parts.map(([p, v]) => `${PROVIDER_LABEL[p]} ${fmtVal(v)}`).join(", ") : "nothing"}` },
      h("div", { class: "chart-bar" }, parts.map(([p, v]) => h("span", { class: `chart-seg ${p}`, style: `height:${(v / max) * 100}%` }))),
      h("div", { class: "chart-label" }, days <= 7 ? date.toLocaleDateString(undefined, { weekday: "short" }) : date.getDate() === 1 || u.by_day.length <= 1 ? date.toLocaleDateString(undefined, { month: "short", day: "numeric" }) : String(date.getDate())));
  }));
  const metricSeg = h("div", { class: "seg usage-seg small", role: "radiogroup", "aria-label": "Measure" },
    [["time", "Time"], ["tokens", "Tokens"], ["answers", "Answers"]].map(([k, l]) => h("button", { class: k === metric ? "on" : "", role: "radio", "aria-checked": String(k === metric),
      onclick: () => { store("usageMetric", k); renderUsage(); } }, l)));

  const models = u.models.filter((m) => m.answers || m.failed);
  const table = models.length ? h("div", { class: "table-wrap" }, h("table", { class: "list usage-table" },
    h("thead", {}, h("tr", {}, ["Model", "Answers", "Failed", "Running", "Avg", "Tokens in", "Tokens out", "Chars in", "Chars out"].map((x) => h("th", {}, x)))),
    h("tbody", {}, models.map((m) => h("tr", {},
      h("td", {}, h("span", { class: `tag${m.provider === "gemini" ? " gemini" : ""}` }, PROVIDER_LABEL[m.provider] || m.provider), " ", modelName(m.model, m.provider)),
      h("td", {}, fmtInt(m.answers)), h("td", {}, m.failed ? fmtInt(m.failed) : "–"),
      h("td", {}, fmtDuration(m.ms)), h("td", {}, m.answers ? fmtDuration(m.ms / m.answers) : "–"),
      h("td", {}, m.tokens_known ? fmtInt(m.tokens_in) : "–"), h("td", {}, m.tokens_known ? fmtInt(m.tokens_out) : "–"),
      h("td", {}, fmtCompact(m.chars_in)), h("td", {}, fmtCompact(m.chars_out))))))) : h("p", { class: "help" }, "No answers in this period.");

  const accts = (u.accounts || []).filter((a) => a.answers || a.failed);
  const acctTable = accts.some((a) => a.n != null) ? h("div", { class: "table-wrap" }, h("table", { class: "list usage-table" },
    h("thead", {}, h("tr", {}, ["Google account", "Answers", "Failed", "Running", "Tokens in", "Tokens out", "Chars in", "Chars out"].map((x) => h("th", {}, x)))),
    h("tbody", {}, accts.map((a) => h("tr", {},
      h("td", {}, h("span", { class: `tag${a.provider === "gemini" ? " gemini" : ""}` }, PROVIDER_LABEL[a.provider] || a.provider), " ",
        a.n == null ? h("span", { class: "help" }, "none chosen") : accountLabel(a)),
      h("td", {}, fmtInt(a.answers)), h("td", {}, a.failed ? fmtInt(a.failed) : "–"), h("td", {}, fmtDuration(a.ms)),
      h("td", {}, a.tokens_known ? fmtInt(a.tokens_in) : "–"), h("td", {}, a.tokens_known ? fmtInt(a.tokens_out) : "–"),
      h("td", {}, fmtCompact(a.chars_in)), h("td", {}, fmtCompact(a.chars_out))))))) : null;
  const acctLimits = (u.chat_accounts || []).filter((a) => !a.active && Object.keys(a.limits || {}).length);

  const scroll = $(".page")?.scrollTop || 0;
  const view = h("div", { class: "page usage-view" }, h("div", { class: "inner" },
    h("section", { class: "card usage-card" }, h("h2", {}, "Plan limits"),
      S.status?.account ? h("p", { class: "help", style: "margin-top:0" }, `For ${accountLabel(S.status.account)}, the Google account chats run as.`) : null,
      limitNotices(), geminiMeters(),
      acctLimits.length ? h("div", { class: "notice", style: "margin-top:10px" }, h("b", {}, "Other accounts: "),
        acctLimits.map((a) => `${accountLabel(a)}: ${Object.entries(a.limits).map(([p, l]) => `${PROVIDER_LABEL[p]} resets ${l.when}`).join(", ")}`).join("; ")) : null,
      h("p", { class: "help" }, "AI Studio shows no plan usage; a limit it reports appears here, with its reset time.")),
    h("section", { class: "card usage-card" },
      h("div", { class: "usage-card-head" }, h("h2", {}, "Our usage"), period),
      h("p", { class: "help", style: "margin-top:0" }, "From what each answer recorded here: running time as measured, AI Studio's own token count of each conversation (read before and after every answer), and characters sent and received for the Gemini app, which shows no tokens."),
      tiles,
      h("div", { class: "usage-card-head" }, h("h3", {}, "Per day"), metricSeg),
      h("div", { class: "chart-legend" }, h("span", { class: "dot aistudio" }), "AI Studio", h("span", { class: "dot gemini" }), "Gemini app",
        metric === "tokens" ? h("span", { class: "help", style: "margin:0 0 0 8px" }, "AI Studio only") : null),
      chart,
      h("h3", {}, "Per model"), table,
      acctTable ? [h("h3", {}, "Per Google account"), acctTable] : null)));
  fill($("#view"), view);
  view.scrollTop = scroll;
}

// ------------------------------------------------------------------ batch view

const refreshBatchSoon = debounce(() => { if (S.view.kind === "batch") openBatch(S.view.id, false).catch(fail); }, 400);

async function openBatch(id, rerender = true) {
  const b = await api("GET", `api/batches/${id}`);
  S.view = { kind: "batch", id };
  S.chat = null;
  S.batch = b;
  delete $("#view").dataset.mounted;
  const c = b.counts;
  const waiting = (c.queued || 0) + (c.retrying || 0);
  const view = h("div", { class: "page" }, h("div", { class: "inner" },
    h("div", { class: "page-head" },
      h("p", { class: "help", style: "flex:1;margin:0;min-width:240px" }, `Imported ${new Date(b.created * 1000).toLocaleString()} from ${b.name}. Batch chats run after your own chats; each is a normal chat you can open and continue.`),
      c.held ? h("button", { class: "small primary", onclick: () => act(`api/batches/${id}/start`) }, `Start ${c.held}`) : null,
      waiting ? h("button", { class: "small", onclick: () => act(`api/batches/${id}/pause`) }, "Pause") : null,
      h("button", { class: "small", onclick: () => exportBatch(b) }, "Export results…"),
      h("button", { class: "small", onclick: () => act(`api/batches/${id}/retry-failed`) }, "Retry failed"),
      h("button", { class: "small", onclick: () => act(`api/batches/${id}/cancel`) }, "Cancel pending"),
      h("button", { class: "small danger", onclick: async () => {
        if (!await confirmDialog("Delete this batch?", `“${b.title}” and its ${c.total} chats are deleted.`, "Delete", true)) return;
        try { await api("DELETE", `api/batches/${id}`); location.hash = "#new"; } catch (e) { fail(e); }
      } }, "Delete")),
    c.held ? h("div", { class: "notice", style: "margin-top:10px" }, `${c.held} of ${c.total} conversations haven't started. Check the batch's run settings, then press Start.`) : null,
    h("div", { class: "stats" },
      [["total", "Conversations"], ["held", "Not started"], ["done", "Done"], ["running", "Running"], ["queued", "Queued"], ["retrying", "Retrying"], ["failed", "Failed"], ["cancelled", "Cancelled"]]
        .filter(([k]) => k === "total" || c[k]).map(([k, l]) => h("div", { class: "stat" }, h("b", {}, c[k] || 0), h("span", {}, l)))),
    b.warnings.length ? h("div", { class: "notice warn" }, h("b", {}, "Import warnings"), h("ul", {}, b.warnings.map((w) => h("li", {}, w)))) : null,
    h("table", { class: "list", style: "margin-top:12px" },
      h("thead", {}, h("tr", {}, h("th", {}, "Conversation"), h("th", {}, "State"), h("th", {}, "Messages"))),
      h("tbody", {}, b.chats.sort((x, y) => (x.batch_conv || "").localeCompare(y.batch_conv || "")).map((ch) =>
        h("tr", { onclick: () => { location.hash = `#chat/${ch.id}`; } },
          h("td", {}, ch.batch_conv || ch.title),
          h("td", {}, STATE_LABEL[ch.state] || ch.state),
          h("td", {}, ch.count)))))));
  const scroll = $(".page")?.scrollTop;
  fill($("#view"), view);
  if (!rerender && scroll) view.scrollTop = scroll;
  renderTopbar();
  if (rerender) { renderSidebar(); renderSettings(); }
}

// ------------------------------------------------------------------ reader
// One message on its own page, over everything: full width on a phone; on a wider screen
// with paper margins either side, the same on both, dragged wider or narrower at either edge
// (or with the arrow keys on a focused edge; a double-click resets them). Escape, the cross or
// the phone's back gesture closes it.

const READER = { el: null, back: null, focus: null, margin: null };
const READER_MIN_TEXT = 320, READER_MIN_MARGIN = 24, READER_PHONE = 700;

function readerButton(m) {
  return iconButton("reader", "Open in reader", () => openReader(m));
}

function readerDefaultMargin(width) {
  return Math.max(READER_MIN_MARGIN, (width - 760) / 2);
}

function openReader(m) {
  closeReader(false);
  const content = m.role === "user"
    ? h("div", { class: "reader-plain" }, m.text)
    : renderMd(m.text);
  if (m.role !== "user" && m.outputs?.length) linkOutputs(content, m.outputs);
  const page = h("article", { class: "reader-page" }, content);
  const scroll = h("div", { class: "reader-scroll", tabindex: "-1" }, page);
  const handle = (side) => {
    const el = h("div", { class: `reader-handle ${side}`, role: "separator", tabindex: "0", "aria-orientation": "vertical",
      "aria-label": `${side === "left" ? "Left" : "Right"} margin: drag, or use the arrow keys`, title: "Drag to change the margins" },
      h("span", { class: "grip" }));
    el.addEventListener("pointerdown", (e) => {
      if (e.button !== 0) return;
      e.preventDefault();
      el.setPointerCapture(e.pointerId);
      root.classList.add("dragging");
      const r = scroll.getBoundingClientRect(), w = scroll.clientWidth;
      const at = (x) => side === "left" ? x - r.left : r.left + w - x;
      const offset = readerMargin() - at(e.clientX);  // where on the handle it was grabbed
      const move = (ev) => setReaderMargin(at(ev.clientX) + offset);
      const up = () => {
        root.classList.remove("dragging");
        el.removeEventListener("pointermove", move);
        store("ui:readerMargin", READER.margin);
      };
      el.addEventListener("pointermove", move);
      el.addEventListener("pointerup", up, { once: true });
      el.addEventListener("pointercancel", up, { once: true });
    });
    el.addEventListener("dblclick", () => { store("ui:readerMargin", null); setReaderMargin(null); });
    el.addEventListener("keydown", (e) => {
      if (e.key !== "ArrowLeft" && e.key !== "ArrowRight") return;
      e.preventDefault();
      const wider = (e.key === "ArrowRight") === (side === "left");  // towards the middle
      setReaderMargin(readerMargin() + (wider ? 24 : -24));
      store("ui:readerMargin", READER.margin);
    });
    return el;
  };
  const close = iconButton("close", "Close reader (Esc)", () => closeReader(), "reader-close");
  const root = h("div", { id: "reader", class: "reader", role: "dialog", "aria-modal": "true", "aria-label": "Reader" },
    scroll, handle("left"), handle("right"), close);
  READER.el = root;
  READER.focus = document.activeElement;
  READER.margin = store("ui:readerMargin");
  READER.esc = (e) => {
    if (e.key !== "Escape" || $("#modal-root").childElementCount) return;
    e.preventDefault(); e.stopPropagation(); closeReader();
  };
  READER.resize = () => setReaderMargin(READER.margin);
  document.addEventListener("keydown", READER.esc, true);
  window.addEventListener("resize", READER.resize);
  document.body.append(root);
  document.body.classList.add("reading");
  setReaderMargin(READER.margin);
  // The phone's back gesture closes the reader rather than leaving the chat.
  READER.token = Math.random().toString(36).slice(2);
  history.pushState({ ...(history.state || {}), reader: READER.token }, "");
  READER.back = () => closeReader(false);
  window.addEventListener("popstate", READER.back);
  scroll.focus({ preventScroll: true });  // so the keys scroll the page
}

// The margin in use: the chosen one, or the default, kept to at least READER_MIN_TEXT of text.
function readerMargin() {
  const scroll = $(".reader-scroll", READER.el);
  const w = scroll?.clientWidth || window.innerWidth;
  if (w <= READER_PHONE) return 0;
  const want = READER.margin ?? readerDefaultMargin(w);
  return Math.round(Math.max(READER_MIN_MARGIN, Math.min(want, (w - READER_MIN_TEXT) / 2)));
}

function setReaderMargin(px) {
  if (!READER.el) return;
  READER.margin = px == null ? null : Math.round(px);
  const m = readerMargin();
  if (READER.margin != null) READER.margin = m;  // kept within bounds
  const scroll = $(".reader-scroll", READER.el);
  READER.el.style.setProperty("--reader-margin", `${m}px`);
  READER.el.style.setProperty("--reader-right", `${window.innerWidth - scroll.getBoundingClientRect().left - scroll.clientWidth + m}px`);
  for (const el of $$(".reader-handle", READER.el)) el.setAttribute("aria-valuenow", String(m));
}

function closeReader(viaHistory = true) {
  if (!READER.el) return;
  const { el, focus } = READER;
  document.removeEventListener("keydown", READER.esc, true);
  window.removeEventListener("resize", READER.resize);
  window.removeEventListener("popstate", READER.back);
  READER.el = null;
  el.remove();
  document.body.classList.remove("reading");
  if (viaHistory && history.state?.reader === READER.token) history.back();
  if (focus?.isConnected) focus.focus({ preventScroll: true });
}

// ------------------------------------------------------------------ dialogs

// Dialogs stack: one opened from another (a tool file's editor from Settings, a
// confirmation) goes on top, and Escape or a click outside closes only the top one.
const FOCUSABLE = 'a[href], button:not([disabled]), input:not([disabled]):not([type="hidden"]), select:not([disabled]), textarea:not([disabled]), summary, [tabindex]:not([tabindex="-1"])';

function modal(title, body, buttons, wide = false) {
  const root = document.getElementById("modal-root");
  const appEl = document.getElementById("app");
  const before = document.activeElement;
  let backdrop = null;
  const syncInert = () => { if (appEl) appEl.inert = root.childElementCount > 0; };
  const close = () => {
    if (!backdrop?.isConnected) return;
    backdrop.remove();
    document.removeEventListener("keydown", onKey);
    syncInert();
    close.onclose?.();
    before?.focus?.({ preventScroll: true });
  };
  const onKey = (e) => {
    if (root.lastElementChild !== backdrop) return;
    if (e.key === "Escape") { e.stopPropagation(); close(); return; }
    if (e.key === "Tab") {
      const list = [...box.querySelectorAll(FOCUSABLE)].filter((el) => el.offsetParent !== null && getComputedStyle(el).visibility !== "hidden");
      if (!list.length) { e.preventDefault(); box.focus(); return; }
      const first = list[0], last = list[list.length - 1];
      if (e.shiftKey) {
        if (document.activeElement === first || !box.contains(document.activeElement)) { e.preventDefault(); last.focus(); }
      } else if (document.activeElement === last || !box.contains(document.activeElement)) {
        e.preventDefault(); first.focus();
      }
    }
  };
  document.addEventListener("keydown", onKey);
  const box = h("div", { class: `modal${wide === true ? " wide" : wide ? ` ${wide}` : ""}`, role: "dialog", "aria-modal": "true", "aria-label": title, tabindex: "-1" },
    h("h2", {}, title), body, h("div", { class: "row" }, buttons(close)));
  backdrop = h("div", { class: "modal-backdrop", onpointerdown: (e) => { if (e.target === backdrop) close(); } }, box);
  root.append(backdrop);
  syncInert();
  close.box = box;
  if (!TOUCH) setTimeout(() => {
    if (!backdrop?.isConnected) return;
    (box.querySelector("input:not([type=checkbox]):not([type=radio]), textarea, select") || box.querySelector(".row .primary") || box)?.focus();
  });
  return close;
}

function confirmDialog(title, text, ok = "OK", danger = false) {
  return new Promise((resolve) => {
    let answered = false;
    const close = modal(title, h("p", { class: "muted", style: "margin:0" }, text), (closeIt) => [
      h("button", { onclick: () => { answered = true; closeIt(); resolve(false); } }, "Cancel"),
      h("button", { class: `primary${danger ? " danger" : ""}`, onclick: () => { answered = true; closeIt(); resolve(true); } }, ok),
    ]);
    close.onclose = () => { if (!answered) resolve(false); };
  });
}

function promptDialog(title, help, value = "") {
  return new Promise((resolve) => {
    const input = h("input", { type: "text", value });
    let done = false;
    const finish = (v, closeIt) => { done = true; closeIt(); resolve(v); };
    const close = modal(title, [h("p", { class: "help" }, help), input], (closeIt) => {
      input.addEventListener("keydown", (e) => { if (e.key === "Enter") finish(input.value, closeIt); });
      return [h("button", { onclick: () => finish(null, closeIt) }, "Cancel"), h("button", { class: "primary", onclick: () => finish(input.value, closeIt) }, "Create")];
    });
    close.onclose = () => { if (!done) { done = true; resolve(null); } };
  });
}

function importBatch() {
  const file = h("input", { type: "file", accept: ".enc,application/octet-stream" });
  const key = h("input", { type: "password", placeholder: "64 hex characters", autocomplete: "off", spellcheck: "false" });
  const err = h("div", { class: "help", style: "color:var(--bad)" });
  modal("Import batch", [
    h("p", { class: "help" }, "An encrypted batch archive (.tar.gz.enc) and the key the exporting app showed. The key isn't stored; you'll need it again to export results."),
    h("label", { class: "field" }, "Archive"), file,
    h("label", { class: "field" }, "Key"), key, err,
  ], (close) => [
    h("button", { onclick: close }, "Cancel"),
    h("button", { class: "primary", onclick: async (ev) => {
      const f = file.files[0];
      if (!f || !key.value.trim()) { err.textContent = "Choose the archive and enter its key."; return; }
      ev.currentTarget.disabled = true;
      const btn = ev.currentTarget;
      try {
        const res = await fetch("api/batches", { method: "POST", body: f,
          headers: { "Content-Type": "application/octet-stream", "X-Batch-Key": key.value.trim() } });
        const data = await res.json();
        if (!res.ok) throw new Error(data.detail);
        close();
        S.batches.set(data.id, data);
        S.expanded.add(data.id);
        location.hash = `#batch/${data.id}`;
        toast(`Imported ${data.counts.total} conversations`);
      } catch (e) { err.textContent = e.message; btn.disabled = false; }
    } }, "Import"),
  ]);
}

function exportBatch(b) {
  const key = h("input", { type: "password", placeholder: "The batch key", autocomplete: "off" });
  const err = h("div", { class: "help", style: "color:var(--bad)" });
  const pending = (b.counts.queued || 0) + (b.counts.running || 0) + (b.counts.retrying || 0);
  modal("Export results", [
    h("p", { class: "help" }, "Writes results/<conversation>.json into the batch folder and seals it with the same key."),
    pending ? h("div", { class: "notice warn" }, `${pending} conversations aren't finished and will be left out.`) : null,
    h("label", { class: "field" }, "Key"), key, err,
  ], (close) => [
    h("button", { onclick: close }, "Cancel"),
    h("button", { class: "primary", onclick: async () => {
      try {
        const res = await api("POST", `api/batches/${b.id}/export`, { key: key.value }, true);
        if (!res.ok) throw new Error((await res.json()).detail);
        const blob = await res.blob();
        const name = (res.headers.get("Content-Disposition") || "").match(/filename="([^"]+)"/)?.[1] || "results.tar.gz.enc";
        const a = h("a", { href: URL.createObjectURL(blob), download: name });
        document.body.append(a); a.click(); a.remove();
        setTimeout(() => URL.revokeObjectURL(a.href), 5000);
        close();
        toast(`Exported ${res.headers.get("X-Results")} results`);
      } catch (e) { err.textContent = e.message; }
    } }, "Export"),
  ]);
}

const RUNNER_FIELDS = [
  ["aistudio_url", "AI Studio address", "text", "Used when a new tab is opened. The Google account chosen in Settings › Accounts goes in it; without one, include /u/N/ for another account."],
  ["gemini_url", "Gemini app address", "text", "The same for the Gemini app."],
  ["temporary", "Temporary chat", "select", "Require: refuse to run unless the page shows Temporary chat is on.", [["require", "Require (refuse otherwise)"], ["trust", "Trust the page"]]],
  ["max_tabs", "AI Studio tabs to keep open", "number", "Each holds one chat, so switching between them needs no replay."],
  ["gemini_max_tabs", "Gemini app tabs to keep open", "number"],
  ["max_tries", "Tries per message", "number", "Rate-limit, network and site errors are retried up to this many times."],
  ["backoff_base", "First retry after (s)", "number", "Doubles with each failed try, plus or minus 20%."],
  ["backoff_max", "Longest wait between tries (s)", "number"],
  ["rate_limit_base", "First wait after a rate limit (s)", "number"],
  ["run_timeout", "Give up on one run after (s)", "number", "Time in AI Studio's queue doesn't count."],
  ["queue_timeout", "Give up waiting in AI Studio's queue after (s)", "number", "AI Studio shows “Thinking” while a request waits for capacity."],
  ["stable_ms", "Answer must stop changing for (ms)", "number"],
  ["reload_after_failures", "Reload the tab after N failures in a row", "number"],
  ["max_function_rounds", "Function call rounds per answer", "number"],
  ["function_timeout", "Longest a function may run (s)", "number"],
  ["reattach_files", "Re-send earlier files when a chat is replayed", "checkbox"],
  ["plain_answers", "Ask the Gemini app for plain text answers", "checkbox", "Adds an instruction not to use its widgets (quizzes, Canvas, mini-apps, images, Workspace, timelines, follow-up chips), which can't be shown here."],
  ["output_files", "Save files the model writes", "checkbox", "Asks the model to write files as “File: name” and a code block, and saves them with your uploads (attach menu). Not for batches."],
];

function runnerPanel() {
  const cfg = { ...S.runner };
  const inputs = {};
  const body = h("div", { class: "grid2" }, RUNNER_FIELDS.map(([k, label, type, help, options]) => {
    let input;
    if (type === "select") input = h("select", {}, options.map(([v, l]) => h("option", { value: v, selected: cfg[k] === v ? "selected" : null }, l)));
    else if (type === "checkbox") input = h("label", { class: "toggle" }, h("input", { type: "checkbox", checked: cfg[k] }), h("span"));
    else input = h("input", { type, value: cfg[k] ?? "" });
    inputs[k] = type === "checkbox" ? input.querySelector("input") : input;
    return h("div", { style: k.endsWith("_url") ? "grid-column:1/-1" : null },
      h("label", { class: "field" }, label), input, help ? h("p", { class: "help" }, help) : null);
  }));
  return [
    h("p", { class: "help", style: "margin-top:0" }, "How the server runs your messages in the sites' tabs. Saved on the server, for all chats."),
    body,
    h("div", { class: "prefs-actions" },
      h("button", { onclick: () => { for (const [k, i] of Object.entries(inputs)) {
        const d = S.runnerDefaults[k];
        if (i.type === "checkbox") i.checked = d; else i.value = d;
      } } }, "Defaults"),
      h("button", { class: "primary", onclick: async () => {
        const out = {};
        for (const [k, i] of Object.entries(inputs)) out[k] = i.type === "checkbox" ? i.checked : i.type === "number" ? Number(i.value) : i.value;
        try { S.runner = await api("PUT", "api/runner-settings", out); toast("Runner settings saved"); updateStatusPill(); } catch (e) { fail(e); }
      } }, "Save runner settings")),
  ];
}

// ------------------------------------------------------------------ UI preferences (this browser)

const UI_DEFAULTS = { theme: "system", askLongPaste: true, turnsRail: true, codeDock: true, codeFollow: false };
const UI = {
  get(k) { const v = store(k === "theme" ? "theme" : `ui:${k}`); return v ?? UI_DEFAULTS[k]; },
  set(k, v) {
    store(k === "theme" ? "theme" : `ui:${k}`, v);
    if (k === "theme") applyTheme();
    if (k === "turnsRail") updateRailSoon(true);
    if (k === "codeDock") applyLayout();
  },
};
// A code session's message box: docked along the bottom (the default), or a card floating over
// the end of the conversation.
function applyLayout() {
  document.documentElement.dataset.ccDock = UI.get("codeDock") ? "on" : "off";
}
applyLayout();
const darkQuery = window.matchMedia("(prefers-color-scheme: dark)");
function applyTheme() {
  const pref = UI.get("theme");
  const dark = pref === "dark" || (pref === "system" && darkQuery.matches);
  document.documentElement.dataset.theme = dark ? "dark" : "light";
  for (const m of $$('meta[name="theme-color"]')) m.content = dark ? "#171e1b" : "#e3e7e1";
  if (typeof Code !== "undefined") Code.retheme();
  const b = document.getElementById("theme-toggle");
  if (b) {
    const label = { system: `Theme: as the system (${dark ? "dark" : "light"})`, light: "Theme: light", dark: "Theme: dark" }[pref];
    b.title = `${label}. Click for ${{ system: "light", light: "dark", dark: "the system's" }[pref]}`;
    b.setAttribute("aria-label", label);
    fill(b, icon(pref === "system" ? "contrast" : pref === "dark" ? "moon" : "sun"));
  }
  const seg = document.getElementById("theme-seg");
  if (seg) for (const x of seg.querySelectorAll("button")) { const on = x.dataset.v === pref; x.className = on ? "on" : ""; x.setAttribute("aria-checked", String(on)); }
}
darkQuery.addEventListener("change", applyTheme);

function uiPanel() {
  const toggle = (k) => h("label", { class: "toggle" }, h("input", { type: "checkbox", checked: UI.get(k), "aria-label": k, onchange: (e) => UI.set(k, e.target.checked) }), h("span"));
  const row = (label, help, control) => h("div", { class: "ui-row" }, h("div", { class: "ui-text" }, h("div", { class: "ui-label" }, label), help ? h("p", { class: "help" }, help) : null), control);
  const seg = h("div", { id: "theme-seg", class: "seg", role: "radiogroup", "aria-label": "Theme" },
    [["system", "System"], ["light", "Light"], ["dark", "Dark"]].map(([v, l]) => h("button", { "data-v": v, role: "radio", onclick: () => UI.set("theme", v) }, l)));
  setTimeout(applyTheme);
  return [
    h("p", { class: "help", style: "margin-top:0" }, "How this page looks and behaves. Kept in this browser."),
    row("Theme", "System follows your computer's light or dark setting.", seg),
    row("Conversation turns rail", "The dashes by the scrollbar that preview and jump to your messages.", toggle("turnsRail")),
    row("Code: message box at the bottom", "A code session's message box sits along the bottom of the window, under the conversation. Off: a card floating over its end.", toggle("codeDock")),
    row("Code: follow new output", "A code session's conversation scrolls to what the agent writes as it comes in, while you're at its end. Off: it stays where you are; Latest takes you down.", toggle("codeFollow")),
    row("Ask before pasting long text", `Pasting ${LONG_PASTE_CHARS.toLocaleString()}+ characters or ${LONG_PASTE_LINES}+ lines offers to attach it as a file instead.`, toggle("askLongPaste")),
  ];
}

// ------------------------------------------------------------------ Settings (Tools, Runner, UI)

const PREFS_TABS = [["tools", "Tools"], ["runner", "Runner"], ["accounts", "Accounts"], ["code", "Code"], ["ui", "UI"]];

function accountsPanel() {
  return [
    h("p", { class: "help", style: "margin-top:0" }, "Several accounts each for chats (Google, in Firefox) and for code sessions (agy's sign-in); switch between them at any time."),
    chatAccountsPanel(),
    typeof Code !== "undefined" ? Code.accountsPanel() : null,
  ];
}
function openPrefs(tab = store("prefsTab") || "tools") {
  if ($(".modal.prefs")) return showPrefsTab(tab);
  const tabs = h("div", { class: "prefs-tabs", role: "tablist", "aria-label": "Settings" },
    PREFS_TABS.map(([k, l]) => h("button", { role: "tab", id: `prefs-tab-${k}`, "data-tab": k, onclick: () => showPrefsTab(k),
      onkeydown: (e) => {
        if (e.key !== "ArrowRight" && e.key !== "ArrowLeft") return;
        const i = PREFS_TABS.findIndex(([x]) => x === k), n = PREFS_TABS[(i + (e.key === "ArrowRight" ? 1 : PREFS_TABS.length - 1)) % PREFS_TABS.length][0];
        showPrefsTab(n); $(`#prefs-tab-${n}`)?.focus();
      } }, l)));
  const panel = h("div", { class: "prefs-panel", role: "tabpanel" });
  modal("Settings", [tabs, panel], (close) => [h("button", { class: "primary", onclick: close }, "Close")], "prefs");
  showPrefsTab(tab);
}

function showPrefsTab(tab) {
  if (!PREFS_TABS.some(([k]) => k === tab)) tab = "tools";
  store("prefsTab", tab);
  for (const b of $$(".prefs-tabs button")) { const on = b.dataset.tab === tab; b.setAttribute("aria-selected", String(on)); b.tabIndex = on ? 0 : -1; }
  const panel = $(".prefs-panel");
  if (!panel) return;
  panel.setAttribute("aria-labelledby", `prefs-tab-${tab}`);
  panel.scrollTop = 0;
  if (tab === "tools") {
    fill(panel, h("div", { id: "prefs-tools" }, [70, 90, 60].map((w) => h("div", { class: "skeleton", style: `width:${w}%` }))));
    reloadTools().catch(fail);
  } else fill(panel, tab === "runner" ? runnerPanel() : tab === "accounts" ? accountsPanel() : tab === "code" ? Code.settingsPanel() : uiPanel());
}

async function diagnostics() {
  const pre = h("pre", {}, "Reading the server's state…");
  const report = { server: null, pages: {} };
  const show = () => { pre.textContent = JSON.stringify(report, null, 2); };
  modal("Diagnostics", [
    h("p", { class: "help" }, "What the server is doing and what it believes each tab holds, next to what the tab says now, then the structure of the pages. Share this when something hangs. It contains the last turn's HTML."),
    pre,
  ], (close) => [
    h("button", { onclick: async () => { await copyText(pre.textContent); toast("Copied"); } }, "Copy"),
    h("button", { onclick: () => {
      const a = h("a", { href: URL.createObjectURL(new Blob([pre.textContent], { type: "application/json" })), download: `diagnostics-${Date.now()}.json` });
      document.body.append(a); a.click(); a.remove();
    } }, "Save"),
    h("button", { class: "primary", onclick: close }, "Close"),
  ], true);
  try { report.server = await api("GET", "api/debug"); } catch (e) { report.server = `Couldn't read: ${e.message}`; }
  show();
  const providers = new Set(["aistudio", ...(S.status.tabs || []).map((t) => t.provider || "aistudio")]);
  for (const p of providers) {
    report.pages[p] = "Reading the page…";
    show();
    try { report.pages[p] = await api("POST", `api/probe?provider=${p}`); } catch (e) { report.pages[p] = `Couldn't read the page: ${e.message}`; }
    show();
  }
}

// ------------------------------------------------------------------ wiring

document.getElementById("new-chat").addEventListener("click", () => {
  if (typeof Code !== "undefined" && Code.mode() === "code") { Code.newSession().catch(fail); return; }
  if (location.hash === "#new") { $("#composer-text")?.focus(); return; }
  location.hash = "#new";
});
document.getElementById("import-batch").addEventListener("click", importBatch);
document.getElementById("open-prefs").addEventListener("click", () => openPrefs());
document.getElementById("open-usage").addEventListener("click", () => { location.hash = "#usage"; });
document.getElementById("theme-toggle").addEventListener("click", () => UI.set("theme", { system: "light", light: "dark", dark: "system" }[UI.get("theme")]));
applyTheme();
document.getElementById("open-diag").addEventListener("click", diagnostics);
document.getElementById("search").addEventListener("input", (e) => { S.search = e.target.value; renderSidebar(); });
document.getElementById("scrim").addEventListener("click", () => document.getElementById("app").classList.remove("show-side"));
document.addEventListener("keydown", (e) => {
  if (READER.el) return;
  if (e.altKey && e.key.toLowerCase() === "n") { e.preventDefault(); location.hash = "#new"; }
  if (e.altKey && (e.key === "ArrowUp" || e.key === "ArrowDown") && S.view.kind === "chat") { e.preventDefault(); jumpTurn(e.key === "ArrowUp" ? -1 : 1); }
  if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") { e.preventDefault(); $("#search").focus(); }
});
if (window.innerWidth <= 780 || (store("settingsHidden") ?? window.innerWidth <= 1180)) document.getElementById("app").classList.add("no-settings");
// Where the settings panel floats over the chat (narrow windows), a click outside closes it.
document.addEventListener("pointerdown", (e) => {
  const app = document.getElementById("app");
  if (window.innerWidth > 1180 || app.classList.contains("no-settings")) return;
  if (e.target.closest("#settings, #modal-root, .popover, #topbar button, .chip")) return;
  app.classList.add("no-settings");
});

// Code mode (code.js) loads after this file: start once every script has run.
document.addEventListener("DOMContentLoaded", () => {
  renderTopbar();
  boot().catch(fail).finally(connect);
});
