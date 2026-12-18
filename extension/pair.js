// Pairs this Firefox with Jardin. Jardin's page, opened in a browser signed in to it,
// carries the bridge token in <meta name="jardin-bridge-token">; this hands it to the
// background script, which connects to the app with it. Nothing else on the page is read, and
// nothing on it is changed. The background script only takes a token from the app's own
// address, so another local page can't pair this Firefox with something else.
"use strict";

(() => {
  const meta = document.querySelector('meta[name="jardin-bridge-token"]');
  const token = (meta && meta.getAttribute("content") || "").trim();
  if (!token) return;
  browser.runtime.sendMessage({ type: "pair", token }).catch(() => {});
})();
