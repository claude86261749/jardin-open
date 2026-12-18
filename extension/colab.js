// Colab (colab.research.google.com): your compute units and runtimes, for the server's Colab page
// (server/colab.py). Read the way Colab's own page reads them: requests from this page to its own
// /tun/m endpoints, with the page's sign-in. Nothing on the page is clicked or changed.
//
//   colab_read {authuser, expect}    -> {url, account, ccu, assignments}; only {url, account} when
//                                       the page is on another account than `expect`
//   colab_end  {authuser, endpoint}  -> true   (ends a runtime: its token, then POST with it)
//
// authuser is the account's number among those signed in to Google (Colab's ?authuser=N, the
// u/N of Google's own pages): Colab doesn't take an email there. The server finds the number by
// the account the page shows.
"use strict";

// The page's own fetch: same origin, the page's cookies, as the page itself asks.
const pageFetch = (typeof content !== "undefined" && content.fetch) ? content.fetch.bind(content) : fetch.bind(window);
const toPage = (o) => (typeof cloneInto === "function" ? cloneInto(o, window) : o);

const C = {
  // Where the page names the signed-in account ("Google Account: Name (you@example.com)").
  account: "[aria-label*='Google Account'], a[href*='SignOutOptions'], [data-email]",
};
const BUILT_IN = { ...C };

function account() {
  for (const el of document.querySelectorAll(C.account)) {
    const s = `${el.getAttribute("data-email") || ""} ${el.getAttribute("aria-label") || ""} ${el.getAttribute("title") || ""}`;
    const m = s.match(/[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/);
    if (m) return m[0].toLowerCase();
  }
  return null;
}

async function tun(path, authuser, { method = "GET", headers = {} } = {}) {
  const url = new URL(`/tun/m/${path}`, location.origin);
  url.searchParams.set("authuser", String(authuser));
  const init = { method, credentials: "include", headers: { Accept: "application/json", ...headers } };
  if (method === "POST") init.body = "";
  const r = await pageFetch(url.href, toPage(init));
  const text = await r.text();
  if (r.status === 401 || r.status === 403) throw new Error(`[tab] Colab answered HTTP ${r.status}: sign in to Google in Firefox with the account in Settings › Code`);
  if (!r.ok) throw new Error(`[colab] Colab answered HTTP ${r.status} for ${path}`);
  if (!text.trim()) return {};
  try {
    return JSON.parse(text.replace(/^\s*\)\]\}'\s*/, ""));
  } catch {
    throw new Error(`[colab] Colab's answer for ${path} isn't JSON (${text.slice(0, 80).replace(/\s+/g, " ")})`);
  }
}

// The page names its account once it has drawn its top bar: waits for that, a while.
async function shownAccount(ms = 12000) {
  const end = Date.now() + ms;
  for (;;) {
    const a = account();
    if (a || Date.now() > end) return a;
    await new Promise((r) => setTimeout(r, 300));
  }
}

const actions = {
  async colab_read({ authuser, expect }) {
    if (authuser == null || authuser === "") throw new Error("[config] no Colab account given");
    const seen = await shownAccount();
    if (expect && seen && seen !== String(expect).toLowerCase()) return { url: location.href, account: seen };
    const [ccu, assignments] = [await tun("ccu-info", authuser), await tun("assignments", authuser)];
    return { url: location.href, account: seen, ccu, assignments };
  },
  async colab_end({ authuser, endpoint }) {
    if (authuser == null || authuser === "" || !endpoint) throw new Error("[config] colab_end needs authuser and endpoint");
    const path = `unassign/${encodeURIComponent(endpoint)}`;
    const t = await tun(path, authuser);
    if (!t?.token) throw new Error("[page] Colab gave no token to end the runtime");
    await tun(path, authuser, { method: "POST", headers: { "X-Goog-Colab-Token": String(t.token) } });
    return true;
  },
  probe() {
    return { url: location.href, provider: "colab", account: account(), accountElements: document.querySelectorAll(C.account).length };
  },
};

// The server can override C (page-config.json, "colab"): a renamed element needs no new extension.
function configure(cfg) {
  Object.assign(C, BUILT_IN);
  for (const [k, v] of Object.entries(cfg?.colab?.selectors || {})) if (typeof v === "string") C[k] = v;
  return true;
}
browser.runtime.sendMessage({ type: "get-config" }).then(configure).catch(() => {});
actions.configure = configure;

browser.runtime.onMessage.addListener((msg) => {
  const fn = actions[msg?.action];
  if (!fn) return Promise.reject(new Error(`[config] unknown action: ${msg?.action}`));
  return Promise.resolve().then(() => fn(msg.args ?? {})).catch((e) => {
    const m = String(e?.message ?? e);
    throw new Error(/^\[\w+\]/.test(m) ? m : `[page] ${m}`);
  });
});
