// Stateless bridge between Jardin (the local server) and the site tabs.
// It holds only the WebSocket; the server picks the tab and owns all state.
"use strict";

const SERVER_URL = "ws://127.0.0.1:8787/ws/bridge";
// A pairing token built into the extension, used until the app's page pairs it. Real installs
// leave it empty; the end-to-end test's own copy gets one, since its Firefox can't open the
// signed-in page.
const PRESET_TOKEN = "";

// The app connects only an extension that shows its pairing token: the app's page, opened in
// this Firefox while signed in, hands it over (pair.js). Only the app's own address may: its
// origin is the bridge's, as http.
const APP_ORIGINS = (() => {
  const u = new URL(SERVER_URL.replace(/^ws/, "http"));
  const port = u.port ? `:${u.port}` : "";
  return [`${u.protocol}//127.0.0.1${port}`, `${u.protocol}//localhost${port}`];
})();
// The server closes with this code when the token is missing or wrong.
const UNPAIRED = 4401;

// The sites the extension drives are whatever its content scripts match in manifest.json:
// AI Studio and the Gemini app. Colab's script (colab.js) only reads your compute units: its
// tabs are never offered to the server as chat tabs.
// pair.js runs on the app's own page, which is never a chat tab either.
const PATTERNS = browser.runtime.getManifest().content_scripts
  .filter((cs) => !cs.js.includes("colab.js") && !cs.js.includes("pair.js")).flatMap((cs) => cs.matches);

function providerOf(url) {
  return /^https?:\/\/gemini\.google\.com\//.test(url || "") ? "gemini" : "aistudio";
}

let ws = null;
let retry = null;
// The pairing token (browser.storage.local, else PRESET_TOKEN), and whether this Firefox was
// told it isn't paired since it last connected.
let token = "";
let toldUnpaired = false;
// Selector overrides from the server (page-config.json), handed to every page script.
let pageConfig = {};

function send(msg) {
  if (ws && ws.readyState === WebSocket.OPEN) ws.send(JSON.stringify(msg));
}

async function aiStudioTabs() {
  const tabs = await browser.tabs.query({ url: PATTERNS });
  return tabs.map((t) => ({
    id: t.id, url: t.url, title: t.title, active: t.active, windowId: t.windowId,
    status: t.status, discarded: !!t.discarded, provider: providerOf(t.url),
  }));
}

// Firefox unloads idle tabs when memory runs low, which would lose a hot chat.
async function keepLoaded(tabId) {
  try { await browser.tabs.update(tabId, { autoDiscardable: false }); } catch { /* older Firefox */ }
}

const own = {
  tabs: () => aiStudioTabs(),
  // The pool lives in one window of its own; new tabs join it in the background.
  open: async ({ url, windowId = null }) => {
    let tab = null;
    if (windowId != null) {
      try { tab = await browser.tabs.create({ windowId, url, active: false }); } catch { tab = null; }
    }
    if (!tab) tab = (await browser.windows.create({ url })).tabs[0];
    await keepLoaded(tab.id);
    return { id: tab.id, windowId: tab.windowId };
  },
  load: async ({ url }, tabId) => {
    if (url) await browser.tabs.update(tabId, { url });
    else await browser.tabs.reload(tabId);
    await keepLoaded(tabId);
    return true;
  },
  close: async (_, tabId) => {
    await browser.tabs.remove(tabId);
    return true;
  },
  // Any tab by id, wherever it is now (e.g. Google's sign-in page); null once closed.
  get: async (_, tabId) => {
    try {
      const t = await browser.tabs.get(tabId);
      return { id: t.id, url: t.url, windowId: t.windowId, status: t.status, discarded: !!t.discarded };
    } catch {
      return null;
    }
  },
  // Show the tab in its window (without raising the window), so it isn't throttled.
  activate: async (_, tabId) => {
    await browser.tabs.update(tabId, { active: true });
    return true;
  },
  focus: async (_, tabId) => {
    const tab = await browser.tabs.update(tabId, { active: true });
    await browser.windows.update(tab.windowId, { focused: true });
    return true;
  },
};

function describe(err) {
  const m = String(err?.message ?? err);
  if (/^\[\w+\]/.test(m)) return m;
  if (/receiving end does not exist|could not establish connection/i.test(m)) {
    return "[page] the page isn't ready (the extension's script hasn't loaded in it yet)";
  }
  if (/invalid tab id|no tab with id/i.test(m)) return "[tab] the tab was closed";
  return `[page] ${m}`;
}

async function handle({ id, action, args = {}, tabId = null }) {
  try {
    let result;
    if (action in own) {
      result = await own[action](args, tabId);
    } else {
      if (tabId == null) throw new Error("[tab] no tab chosen");
      result = await browser.tabs.sendMessage(tabId, { action, args });
    }
    send({ id, result: result ?? null });
  } catch (err) {
    send({ id, error: describe(err) });
  }
}

function bridgeUrl() {
  return token ? `${SERVER_URL}?token=${encodeURIComponent(token)}` : SERVER_URL;
}

function connect() {
  clearTimeout(retry);
  const socket = new WebSocket(bridgeUrl());
  ws = socket;
  socket.onopen = async () => {
    toldUnpaired = false;
    send({ type: "hello", tabs: await aiStudioTabs() });
  };
  socket.onmessage = (e) => {
    // Anything that isn't a command or the selector overrides is ignored, never fatal.
    let msg;
    try { msg = JSON.parse(e.data); } catch { return; }
    if (!msg || typeof msg !== "object") return;
    if (msg.type === "config") { setConfig(msg.config); return; }
    if (typeof msg.action !== "string") return;
    handle(msg);
  };
  socket.onclose = (e) => {
    if (ws !== socket) return; // replaced by a connection with a new token
    ws = null;
    if ((!token || e.code === UNPAIRED) && !toldUnpaired) {
      toldUnpaired = true;
      console.warn(`Jardin Bridge isn't paired with Jardin: open Jardin's page (${APP_ORIGINS[0]}/) in this Firefox, signed in, to pair it. Trying again meanwhile.`);
    }
    retry = setTimeout(connect, 2000);
  };
}

// A new token: kept, and used at once.
async function pair(next) {
  if (!next || next === token) return;
  token = next;
  try { await browser.storage.local.set({ bridgeToken: token }); } catch { /* kept for this session */ }
  toldUnpaired = false;
  const old = ws;
  ws = null;
  if (old) { old.onclose = null; try { old.close(); } catch { /* already closed */ } }
  connect();
}

async function loadToken() {
  try {
    const { bridgeToken } = await browser.storage.local.get("bridgeToken");
    token = bridgeToken || PRESET_TOKEN;
  } catch {
    token = PRESET_TOKEN;
  }
}

function originOf(url) {
  try { return new URL(url).origin; } catch { return ""; }
}

async function setConfig(config) {
  pageConfig = config || {};
  for (const t of await aiStudioTabs()) {
    browser.tabs.sendMessage(t.id, { action: "configure", args: pageConfig }).catch(() => {});
  }
}

browser.runtime.onMessage.addListener((msg, sender) => {
  if (msg?.type === "pair") {
    // Only from the app's own page (pair.js), never from a site's script or another local page.
    if (sender.tab && APP_ORIGINS.includes(originOf(sender.url)) && typeof msg.token === "string") pair(msg.token.trim());
    return;
  }
  if (msg?.type === "get-config") return Promise.resolve(pageConfig);
  if (msg?.type === "event" && sender.tab) {
    send({ type: "event", event: msg.event, tabId: sender.tab.id, data: msg.data });
  }
});

browser.tabs.onRemoved.addListener((tabId) => {
  send({ type: "event", event: "tab_closed", tabId, data: {} });
});

loadToken().then(connect);
