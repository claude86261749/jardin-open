// Stateless bridge between the local server and the AI Studio tab.
// It holds only the WebSocket; the server picks the tab and owns all state.
"use strict";

const SERVER_URL = "ws://127.0.0.1:8787/ws/bridge";

// The sites the extension drives are whatever its content scripts match in manifest.json:
// AI Studio and the Gemini app. Colab's script (colab.js) only reads your compute units: its
// tabs are never offered to the server as chat tabs.
const PATTERNS = browser.runtime.getManifest().content_scripts
  .filter((cs) => !cs.js.includes("colab.js")).flatMap((cs) => cs.matches);

function providerOf(url) {
  return /^https?:\/\/gemini\.google\.com\//.test(url || "") ? "gemini" : "aistudio";
}

let ws = null;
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

function connect() {
  ws = new WebSocket(SERVER_URL);
  ws.onopen = async () => send({ type: "hello", tabs: await aiStudioTabs() });
  ws.onmessage = (e) => {
    const msg = JSON.parse(e.data);
    if (msg.type === "config") { setConfig(msg.config); return; }
    handle(msg);
  };
  ws.onclose = () => {
    ws = null;
    setTimeout(connect, 2000);
  };
}

async function setConfig(config) {
  pageConfig = config || {};
  for (const t of await aiStudioTabs()) {
    browser.tabs.sendMessage(t.id, { action: "configure", args: pageConfig }).catch(() => {});
  }
}

browser.runtime.onMessage.addListener((msg, sender) => {
  if (msg?.type === "get-config") return Promise.resolve(pageConfig);
  if (msg?.type === "event" && sender.tab) {
    send({ type: "event", event: msg.event, tabId: sender.tab.id, data: msg.data });
  }
});

browser.tabs.onRemoved.addListener((tabId) => {
  send({ type: "event", event: "tab_closed", tabId, data: {} });
});

connect();
