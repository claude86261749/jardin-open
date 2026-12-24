// A code session as a chat: the agent's conversation (agy or pi), read from its own file into one
// model (crates/agents/src/convmodel.rs: user, assistant, toolResult, compaction, notice and error entries),
// and what the agent shows right now (a question with its options, working, a sign-in).
// It is the same terminal underneath: what you send is pasted into the agent's prompt and Enter
// pressed, and an option you click is the arrows and Enter you'd press, only
// when you send or click. Anything the chat can't show is one click away in the terminal.

const CodeChat = (() => {
  // What a work line counts, by the tool's kind (convmodel.TOOLS).
  const TOOL_NOUN = { bash: ["command", "commands"], read: ["file read", "files read"], edit: ["edit", "edits"],
    write: ["file written", "files written"], search: ["search", "searches"], web: ["web lookup", "web lookups"],
    ask: ["question", "questions"], plan: ["plan update", "plan updates"], mcp: ["MCP call", "MCP calls"], task: ["task step", "task steps"] };
  const TOOL_ICON = { bash: "code", read: "file", edit: "edit", write: "edit", search: "search", web: "search", ask: "chat", plan: "check" };
  const VERB = { bash: "Ran", read: "Read", edit: "Edited", write: "Wrote", search: "Searched", web: "Fetched", ask: "Asked",
    plan: "Plan", mcp: "Called", task: "Task" };
  // Reasoning: shown in the conversation as it comes in (each block can be collapsed), or folded
  // into the work lines. Kept in this browser.
  const REASONING = "code:reasoning";
  const reasoningShown = () => store(REASONING) !== "folded";
  function setReasoning(shown) {
    store(REASONING, shown ? null : "folded");
    panes.clear();
    forgetNodes();
    render();
    $(".cc-composer")?.refresh();
  }

  // ------------------------------------------------------------ state
  // steps: id → entry; cache: key → {obj, node}; groups: first key → {el, sum, list};
  // replies and thinking: key → a node kept for good and updated in place (as it's written);
  // after: what to do once a render's nodes are in the page; keep: the view's steady scroll.
  let X = null;
  // A few recently viewed sessions keep their pane DOM and state, so returning is
  // immediate rather than fetching and rebuilding the conversation again.
  const panes = new Map();
  const PANE_CACHE_MAX = 6;
  // Store layout metadata separately from the pane cache.
  const positions = new Map();
  function remember() {
    const box = X?.scroll;
    if (!X?.loaded || !box?.clientHeight || X.restore) return;
    const y = box.getBoundingClientRect().top;
    const anchor = [...box.firstElementChild.children].find(n => n.dataset.key && n.getBoundingClientRect().bottom > y);
    positions.delete(X.sid);
    positions.set(X.sid, { conversation: X.conversation, top: box.scrollTop, end: nearBottom(box, 3),
      key: anchor?.dataset.key, offset: anchor ? anchor.getBoundingClientRect().top - y : 0,
      start: X.start, collapsed: new Set(X.collapsed), groups: new Set([...X.groups].filter(([, g]) => g.el.open).map(([k]) => k)) });
    if (positions.size > 40) positions.delete(positions.keys().next().value);
  }
  const saveCodeDraftSoon = debounce((k, v) => store(k, v), 250);
  window.addEventListener("beforeunload", () => saveCodeDraftSoon.flush());

  function leave() {
    if (!X) return;
    saveCodeDraftSoon.flush();
    remember();
    X.keep?.stop();
    X.keep = null;
    X.reading?.abort();
    X.paging?.abort();
    if (X.running) X.stale = true;
    panes.delete(X.sid);
    panes.set(X.sid, X);
    while (panes.size > PANE_CACHE_MAX) panes.delete(panes.keys().next().value);
    X = null;
  }
  function forget(sid) {
    panes.delete(sid);
  }
  function restore() {
    if (!X?.loaded || !X.scroll.clientHeight || !X.restore) return;
    X.restore = false;
    const saved = positions.get(X.sid);
    if (!saved || saved.end) return X.keep.toEnd();
    const box = X.scroll;
    const anchor = [...box.firstElementChild.children].find(n => n.dataset.key === saved.key);
    box.scrollTop = anchor ? box.scrollTop + anchor.getBoundingClientRect().top - box.getBoundingClientRect().top - saved.offset : saved.top;
    X.keep.note();
  }
  function hide() { remember(); if (X) X.restore = true; }
  function reset(sid, hooks) {
    X = { sid, hooks, steps: new Map(), cache: new Map(), groups: new Map(), replies: new Map(), thinking: new Map(), after: [],
      pending: [], state: null, running: false, session: null, loaded: false, conversation: null, agent: null,
      opened: new Set(), collapsed: new Set(), keep: null, live: null, restore: true, start: null,
      root: null, stepsEl: null, jump: null, paged: false, stale: false,
      loadedSessionConversation: null, loadedConversation: null };
  }
  function makeKeep() {
    return steadyScroll(X.scroll, X.stepsEl, { follow: () => UI.get("codeFollow"), slack: 140,
      onNote: (end, far) => X.jump?.classList.toggle("show", far) });
  }
  function forgetNodes() {
    X.cache = new Map(); X.groups = new Map(); X.replies = new Map(); X.thinking = new Map();
  }
  const agent = () => X?.session?.agent || X?.agent || "agy";

  // ------------------------------------------------------------ the pane
  function pane(sid, hooks) {
    if (X?.sid === sid) { X.hooks = hooks; return X.root; }
    leave();
    const cached = panes.get(sid);
    if (cached) {
      panes.delete(sid);
      X = cached;
      X.hooks = hooks;
      X.restore = true;
      X.keep = makeKeep();
      return X.root;
    }
    reset(sid, hooks);
    const steps = h("div", { class: "msgs-inner cc-steps" },
      h("div", { class: "cc-empty help", role: "status" }, "Reading the conversation…"));
    const scroll = X.scroll = h("div", { class: "cc-scroll" }, steps);
    const jump = h("button", { class: "jump", onclick: () => X.keep.toEnd() }, icon("down"), "Latest");
    X.stepsEl = steps;
    X.jump = jump;
    // New output pulls the view down only with "follow new output" on (Settings › UI); otherwise
    // what you're reading stays where it is (steadyScroll, app.js).
    X.keep = makeKeep();
    X.root = h("div", { class: "code-chat" }, h("div", { class: "cc-scroll-wrap" }, scroll, jump), h("div", { class: "cc-live" }), composer(sid));
    return X.root;
  }

  function composer(sid) {
    const key = `code:draft:${sid}`;
    const ta = h("textarea", { rows: 1, placeholder: "Message the agent", "aria-label": "Message to the agent", value: store(key) || "" });
    const send = h("button", { class: "send-btn", title: "Send (Enter)", "aria-label": "Send" }, icon("send"));
    const picker = h("input", { type: "file", multiple: true, hidden: true, onchange: () => {
      uploadFiles(picker.files);
      picker.value = "";
    } });
    const attach = iconButton("attach", "Upload files to this session's /tmp", () => picker.click());
    const hint = h("span", { class: "hint", role: "status" });
    const filesEl = h("div", { class: "cc-files" });
    let sending = false;
    let uploading = 0;
    let files = [];
    let dragDepth = 0;
    const grow = () => { ta.style.height = "auto"; ta.style.height = `${Math.min(ta.scrollHeight, window.innerHeight * 0.35)}px`; };
    const refresh = () => {
      const st = X?.state?.state;
      const asking = ["choice", "trust", "signin"].includes(st);
      const a = agent();
      ta.placeholder = `Message ${a}`;
      ta.setAttribute("aria-label", `Message to ${a}`);
      hint.textContent = !X?.running ? "The session is stopped" : asking ? `${a} is asking you something above`
        : uploading ? `Uploading ${uploading} file${uploading > 1 ? "s" : ""}…` : "";
      attach.disabled = sending || !X?.running;
      send.disabled = sending || uploading > 0 || !X?.running || asking || (!ta.value.trim() && files.length === 0);
      fill(filesEl, files.map((f) => h("span", { class: "file-chip", title: `In the sandbox at ${f.path}` },
        h("span", {}, `${f.name} → ${f.path}`),
        h("button", { type: "button", title: "Remove from this message", "aria-label": `Remove ${f.name}`,
          onclick: () => { files = files.filter((x) => x !== f); refresh(); } }, "×"))));
    };
    const uploadFiles = async (list) => {
      const dropped = [...(list || [])];
      if (!dropped.length) return;
      if (!X?.running) { toast("The session is stopped: start it to upload files to /tmp", { bad: true }); return; }
      uploading += dropped.length;
      refresh();
      for (const file of dropped) {
        try {
          const res = await fetch(`api/code/sessions/${encodeURIComponent(sid)}/files`, {
            method: "POST",
            headers: { "Content-Type": file.type || "application/octet-stream", "X-Filename": encodeURIComponent(file.name || "file") },
            body: file,
          });
          const data = await res.json().catch(() => null);
          if (!res.ok) throw new Error(data?.detail || `Uploading ${file.name} failed`);
          files.push({ name: data.name, path: data.path, bytes: data.bytes });
        } catch (e) { fail(e); }
        uploading = Math.max(0, uploading - 1);
        if (X?.sid === sid) refresh();
      }
    };
    const submit = async () => {
      if (send.disabled) return;
      sending = true; refresh();
      const attached = files.slice();
      const typed = ta.value;
      const manifest = attached.length
        ? `Files uploaded to the sandbox at /tmp:\n${attached.map((f) => `- ${f.path}`).join("\n")}`
        : "";
      const text = typed.trimEnd() && manifest ? `${typed.trimEnd()}\n\n${manifest}` : (typed.trimEnd() || manifest);
      try {
        const session = X;
        await session.hooks.request({ type: "message", text });
        if (X !== session) return;
        X.pending.push({ text, at: Date.now() / 1000, known: new Set([...X.steps.values()].filter((s) => s.role === "user").map((s) => s.id)) });
        if (ta.value === typed) { ta.value = ""; saveCodeDraftSoon.flush(); store(key, null); grow(); }
        files = files.filter((f) => !attached.includes(f));
        render(true); // to what you sent
      } catch (e) { fail(e); }
      finally { sending = false; refresh(); }
    };
    ta.addEventListener("input", () => { saveCodeDraftSoon(key, ta.value || null); grow(); refresh(); });
    ta.addEventListener("keydown", (e) => { if (e.key === "Enter" && !e.shiftKey && !e.isComposing && !TOUCH) { e.preventDefault(); submit(); } });
    send.addEventListener("click", submit);
    const card = h("div", { class: "composer-card" }, filesEl, ta, h("div", { class: "bar" },
      picker, attach, hint, h("span", { class: "grow" }), send));
    const hasFiles = (e) => [...(e.dataTransfer?.types || [])].includes("Files");
    card.addEventListener("dragenter", (e) => {
      if (!hasFiles(e)) return;
      e.preventDefault(); dragDepth++; card.classList.add("drop");
    });
    card.addEventListener("dragover", (e) => { if (hasFiles(e)) e.preventDefault(); });
    card.addEventListener("dragleave", () => {
      if (--dragDepth <= 0) { dragDepth = 0; card.classList.remove("drop"); }
    });
    card.addEventListener("drop", (e) => {
      e.preventDefault(); dragDepth = 0; card.classList.remove("drop");
      uploadFiles(e.dataTransfer?.files);
    });
    const box = h("div", { class: "composer cc-composer" }, card);
    box.refresh = refresh;
    setTimeout(() => { grow(); refresh(); });
    return box;
  }

  // ------------------------------------------------------------ input from the session
  function onSteps(m) {
    if (!X) return;
    let reuse = null;
    if (m.reset) {
      X.paging?.abort();
      X.paging = null;
      X.more = null;
      X.before = m.before;
      remember();
      const saved = positions.get(X.sid);
      if (saved && m.conversation && saved.conversation !== m.conversation) positions.delete(X.sid);
      X.collapsed = new Set(positions.get(X.sid)?.collapsed);
      X.start = positions.get(X.sid)?.start ?? null;
      X.restore = true;
      if (X.loaded && X.conversation && m.conversation === X.conversation && !X.paged) {
        reuse = X.steps;
      } else {
        X.steps = new Map();
        X.paged = false;
        forgetNodes();
      }
    }
    if (m.reset || m.conversation) X.conversation = m.conversation;
    if (m.agent) X.agent = m.agent;
    if (reuse) {
      const next = new Map();
      for (const s of m.steps || []) {
        if (s.gone) continue;
        const old = reuse.get(s.id);
        next.set(s.id, old && JSON.stringify(old) === JSON.stringify(s) ? old : s);
      }
      X.steps = next;
    } else {
      for (const s of m.steps || []) {
        if (s.gone) {
          X.paging?.removed.add(s.id);
          X.steps.delete(s.id);
          continue;
        }
        X.steps.set(s.id, s);
      }
    }
    // A message you sent shows as yours once the agent has it (its own entry), not before.
    if (X.pending.length) {
      const users = (m.steps || []).filter(s => s.role === 'user' && !s.gone);
      X.pending = X.pending.filter(p => !users.some(s => !p.known.has(s.id)));
    }
    X.loaded = true;
    X.stale = false;
    X.loadedSessionConversation = X.session?.conversation || null;
    X.loadedConversation = X.conversation ?? null;
    render();
    $(".cc-composer")?.refresh();
  }

  function onState(state, running, session) {
    if (!X) return;
    if (running) X.reading?.abort();
    if (session) {
      const prev = X.session?.conversation || null;
      const next = session.conversation || null;
      if (prev !== next) X.stale = true;
      X.session = session;
    }
    X.state = state; X.running = running;
    renderLive();
    $(".cc-composer")?.refresh();
  }

  async function loadStopped(sid, force = false) {
    if (!X || X.sid !== sid || X.running) return;
    const conv = X.session?.conversation || null;
    if (!force && X.loaded && !X.stale
        && (conv ? conv === X.loadedSessionConversation
                 : (X.conversation ?? null) === X.loadedConversation)) return;
    const owner = X;
    owner.reading?.abort();
    const reading = owner.reading = new AbortController();
    try {
      const r = await api("GET", `api/code/sessions/${sid}/chat`, undefined, false, reading.signal);
      if (owner === X && !reading.signal.aborted && !X.running) onSteps({ ...r, reset: true });
    } catch (e) {
      if (owner !== X || reading.signal.aborted) return;
      fill(owner.scroll.firstElementChild, h('div', { class: 'cc-empty help' }, e.message, ' ',
        h('button', { onclick: () => loadStopped(sid) }, 'Retry')));
    } finally { if (owner.reading === reading) owner.reading = null; }
  }

  // Keep the reading position steady across prepending earlier history, even when the boundary
  // node right below the button is a work group whose first key changes after merging with older
  // tool entries. Anchors on the first surviving visible turn/step/child.
  function withSteadyPrepend(owner, fn) {
    const box = owner.scroll;
    const boxTop = box.getBoundingClientRect().top;
    const anchors = [];
    const push = (el) => {
      if (!el || el.classList?.contains("cc-history")) return;
      const r = el.getBoundingClientRect();
      if (r.height > 0 && r.bottom > boxTop + 1) {
        anchors.push({ el, key: el.dataset?.key || null, id: el.dataset?.id || null, top: r.top - boxTop });
      }
    };
    for (const sel of [".cc-steps > .turn", ".cc-steps > details.cc-thinking-block", ".cc-steps .cc-step"]) {
      for (const el of box.querySelectorAll(sel)) {
        push(el);
        if (anchors.length >= 12) break;
      }
      if (anchors.length >= 4) break;
    }
    if (owner.more?.nextElementSibling) push(owner.more.nextElementSibling);
    fn();
    if (!box.clientHeight) return;
    for (const a of anchors) {
      let node = a.el.isConnected ? a.el : null;
      if (!node && a.key) node = box.querySelector(`[data-key="${CSS.escape(a.key)}"]`);
      if (!node && a.id) node = box.querySelector(`[data-id="${CSS.escape(a.id)}"]`);
      if (node?.isConnected) {
        const cur = node.getBoundingClientRect().top - box.getBoundingClientRect().top;
        const delta = cur - a.top;
        if (Math.abs(delta) >= 0.5) box.scrollTop += delta;
        owner.keep.note();
        return;
      }
    }
  }

  // ------------------------------------------------------------ the conversation
  async function earlierPage() {
    const owner = X;
    if (!owner?.before || owner.paging) return;
    const query = new URLSearchParams({ before: owner.before, conversation: owner.conversation });
    const controller = owner.paging = new AbortController();
    controller.removed = new Set();
    const button = owner.more;
    button.disabled = true;
    button.textContent = "Loading earlier history…";
    try {
      const page = await api("GET", `api/code/sessions/${owner.sid}/chat?${query}`, undefined, false, controller.signal);
      if (X !== owner || controller.signal.aborted || page.conversation !== owner.conversation) return;
      // A newer WebSocket update wins over the page that was in flight.
      const older = page.steps.filter(step => !controller.removed.has(step.id));
      for (const step of older) if (!owner.steps.has(step.id)) owner.steps.set(step.id, step);
      owner.before = page.before;
      owner.start = older[0]?.id ?? owner.start;
      owner.paged = true;
      withSteadyPrepend(owner, () => render());
    } catch (e) {
      if (!controller.signal.aborted) fail(e);
    } finally {
      if (owner.paging === controller) owner.paging = null;
      button.disabled = false;
      button.textContent = "Show earlier history";
    }
  }

  // Your messages and the agent's text are the turns; its reasoning is shown as it comes in;
  // everything it does between them (tools, notices, errors) is folded into one line per
  // stretch, open while it works. A tool call and its result are one row (by the call's id).
  function render(toBottom = false) {
    const box = $(".cc-steps");
    if (!box || !X) return;
    const all = [...X.steps.values()].sort((a, b) => a.seq - b.seq);
    // Older servers can still send unpaged resets during upgrades. Limit those too,
    // preferring a nearby user turn. Keep the boundary fixed as deltas arrive.
    const earlier = (end) => {
      let i = Math.max(0, end - 160);
      const floor = Math.max(0, i - 40);
      while (i > floor && all[i].role !== 'user') i--;
      return i;
    };
    let start = X.start == null ? earlier(all.length) : all.findIndex(e => e.id === X.start);
    if (start < 0) start = earlier(all.length);
    X.start = all[start]?.id ?? null;
    const entries = all.slice(start);
    const results = new Map();
    for (const e of entries) if (e.role === "toolResult" && e.toolCallId) results.set(e.toolCallId, e);
    const called = new Set();
    for (const e of entries) {
      if (e.role !== "assistant") continue;
      for (const b of e.content || []) if (b.type === "toolCall" && b.id) called.add(b.id);
    }
    const lastSeq = entries.length ? entries[entries.length - 1].seq : 0;
    const shown = reasoningShown();
    const nodes = [];
    if (start || X.before) {
      const button = X.more ||= h("button", { class: "small cc-history", onclick: () => {
        if (!button.previousStart) return earlierPage();
        X.start = button.previousStart;
        withSteadyPrepend(X, () => render());
      } }, "Show earlier history");
      button.previousStart = start ? all[earlier(start)].id : null;
      nodes.push(button);
    }
    let run = null;
    const flush = () => { if (run) { nodes.push(group(run)); run = null; } };
    const work = (item) => (run ||= []).push(item);
    for (const e of entries) {
      if (e.role === "user") {
        flush();
        nodes.push(cached(e.id, e, () => userNode(e)));
      } else if (e.role === "assistant") {
        (e.content || []).forEach((b, i) => {
          const key = `${e.id}:${i}`;
          if (b.type === "thinking") {
            if (shown) { flush(); nodes.push(thinkingNode(e, b, key, e.seq === lastSeq)); }
            else work({ key, kind: "thinking", entry: e, block: b });
          } else if (b.type === "text" && b.text) {
            flush();
            nodes.push(replyNode(e, b.text, key));
          } else if (b.type === "toolCall") {
            work({ key, kind: "tool", entry: e, call: b, res: results.get(b.id) || null, last: e.seq === lastSeq });
          }
        });
        if (e.error) work({ key: `${e.id}:error`, kind: "error", entry: e, text: e.error, aborted: e.stopReason === "aborted" });
        if (e.busy && !(e.content || []).length) { flush(); nodes.push(thinkingNode(e, { type: "thinking", text: "" }, `${e.id}:w`, true)); }
      } else if (e.role === "toolResult") {
        if (!e.toolCallId || !called.has(e.toolCallId)) work({ key: e.id, kind: "tool", entry: e, call: e.call, res: e, last: e.seq === lastSeq });
      } else {
        work({ key: e.id, kind: e.role, entry: e });
      }
    }
    flush();
    for (const p of X.pending) {
      nodes.push(h("div", { class: "turn user cc-pending" }, h("div", { class: "bubble" }, p.text),
        h("div", { class: "help" }, `Sent to ${agent()}; it shows here once ${agent()} has it`)));
    }
    if (!nodes.length) {
      nodes.push(h("div", { class: "cc-empty help" }, !X.loaded ? "Reading the conversation…"
        : X.running ? `Nothing yet. Write to ${agent()} below, or in the terminal.` : "No conversation in this session yet."));
    }
    // Only what changed moves: the rest stays in the page as it is (its scroll, what you
    // selected, its images), and the view keeps what you're reading where it is.
    patchChildren(box, nodes);
    for (const f of X.after.splice(0)) f();
    if (toBottom) { X.restore = false; X.keep.toEnd(); }
    else if (X.restore) restore();
    else if (X.scroll.clientHeight) X.keep.settle();
  }

  // A node made once per entry (or block) object: a new object (it changed) makes a new node.
  function cached(key, obj, make) {
    const c = X.cache.get(key);
    if (c && c.obj === obj) return c.node;
    const n = make();
    X.cache.set(key, { obj, node: n });
    return n;
  }

  // An entry whose long text the server cut (convmodel.CUT): Show all loads the whole entry.
  function showAll(e) {
    if (!e.cut) return null;
    const b = h("button", { class: "small cc-more", title: `${e.cut.toLocaleString()} more characters` }, "Show all");
    b.addEventListener("click", async () => {
      b.disabled = true;
      const sid = X.sid;
      try {
        const full = await api("GET", `api/code/sessions/${encodeURIComponent(sid)}/chat/${encodeURIComponent(e.id)}`);
        if (X?.sid !== sid || X.steps.get(e.id) !== e) return;
        full.seq = e.seq;
        X.opened.add(e.id);
        X.steps.set(e.id, full);
        render();
      } catch (err) { b.disabled = false; fail(err); }
    });
    return b;
  }

  function textOf(content) {
    return (content || []).filter((b) => b.type === "text").map((b) => b.text).join("\n");
  }

  // An alarm's firing (alarms.rs) is the agent's user message too: marked as the alarm it is.
  const ALARM = /^\[Automatic alarm from Jardin[^\]]*\]\s*/;
  function userNode(e) {
    const text = textOf(e.content);
    const imgs = (e.content || []).filter((b) => b.type === "image");
    const alarm = text.match(ALARM);
    if (alarm) {
      return h("div", { class: "turn user cc-alarm", "data-id": e.id, "data-key": e.id },
        h("div", { class: "bubble" }, h("div", { class: "alarm-tag", title: alarm[0].trim() }, icon("alarm"), "Alarm you set"), text.slice(alarm[0].length), showAll(e)),
        h("div", { class: "actions" }, copyAction(text, "Copy"), e.at ? h("span", { class: "meta" }, timeOf(e.at)) : null));
    }
    const imgNodes = imgs.map((b) => b.data
      ? h("img", { class: "md-img", src: `data:${b.mime};base64,${b.data}`, alt: "" })
      : h("div", { class: "help" }, `🖼 ${b.mime}, ${fmtBytes(b.bytes)} `, imageButton(e)));
    return h("div", { class: "turn user", "data-id": e.id, "data-key": e.id }, h("div", { class: "bubble" }, text,
      imgNodes.length ? imgNodes : null, showAll(e)),
    h("div", { class: "actions" }, copyAction(text, "Copy"), e.at ? h("span", { class: "meta" }, timeOf(e.at)) : null));
  }

  // A reply: its node is kept while it's written, and only its changed end is drawn again
  // (streamMd), so the paragraphs, code and images above stay as they are.
  function replyNode(e, raw, key) {
    let r = X.replies.get(key);
    if (!r) {
      const md = h("div", { class: "md" });
      const body = h("div", { class: "body" }, md);
      r = { node: h("div", { class: "turn model cc-reply", "data-id": e.id, "data-key": key }, body), body, md, raw: null, e: null, tail: null };
      X.replies.set(key, r);
    }
    if (r.raw === raw && r.e === e && r.running === X.running) return r.node;
    r.e = e; r.running = X.running;
    if (r.raw !== raw) {
      r.tail = null;
      streamMd(r.md, raw, false, { image, link: fileLink });
      images(r.md);
      r.raw = raw;
    }
    const writing = !!(e.busy && X.running);
    const tail = `${raw.length}|${writing}|${e.cut || ""}|${e.at || ""}|${e.model || ""}|${JSON.stringify(e.usage || null)}`;
    if (r.tail !== tail) {
      r.more?.remove();
      r.more = showAll(e);
      if (r.more) r.body.append(r.more);
      const who = [e.model, usageText(e.usage)].filter(Boolean).join(" · ");
      const actions = h("div", { class: "actions" }, copyAction(raw, "Copy answer"), e.at ? h("span", { class: "meta" }, timeOf(e.at)) : null,
        who ? h("span", { class: "meta", title: "The model, and the tokens of this reply (in · out, cached)" }, who) : null,
        writing ? h("span", { class: "meta shimmer" }, "Writing…") : null);
      if (r.actions) r.actions.replaceWith(actions); else r.node.append(actions);
      r.actions = actions;
      r.tail = tail;
    }
    return r.node;
  }

  // The agent's reasoning, in the conversation: open as it comes in, collapsed by a click (and
  // stays as you leave it). A reasoning block that's empty (redacted, or not come yet) says so.
  // Kept for good and updated in place: its text grows as it comes in, and its own scroll (a long
  // reasoning scrolls inside it) stays as you left it.
  function thinkingNode(e, b, key, last) {
    const busy = !!(e.busy && X.running && last);
    let t = X.thinking.get(key);
    if (!t) {
      const d = h("details", { class: "cc-thinking-block", "data-key": key });
      t = { d, sum: h("summary"), body: null, sig: null, sumSig: null, b: null, busy: false };
      d.append(t.sum);
      d.open = !X.collapsed.has(key);
      const owner = X;
      d.addEventListener("toggle", () => {
        if (owner !== X || !d.isConnected) return;
        if (d.open) X.collapsed.delete(key); else X.collapsed.add(key);
        paintThinkingSummary(t);
      });
      X.thinking.set(key, t);
    }
    t.b = b; t.busy = busy;
    t.d.classList.toggle("busy", busy);
    paintThinkingSummary(t);
    const kind = b.text ? "text" : "none";
    if (t.sig !== `${kind}|${b.redacted}|${busy}|${e.cut || ""}`) {
      t.body?.remove(); t.more?.remove();
      t.body = b.text ? h("div", { class: "cc-thinking" })
        : h("div", { class: "help" }, b.redacted ? "The provider keeps this reasoning to itself (redacted)." : busy ? "" : "No reasoning text.");
      t.more = b.text ? showAll(e) : null;
      t.d.append(...[t.body, t.more].filter(Boolean));
      t.sig = `${kind}|${b.redacted}|${busy}|${e.cut || ""}`;
    }
    if (b.text && t.body.textContent !== b.text) t.body.textContent = b.text;
    return t.d;
  }

  function paintThinkingSummary(t) {
    const { b, busy, d } = t;
    const label = busy ? "Thinking…" : `Thought${b.seconds ? ` for ${fmtSecs(b.seconds)}` : ""}`;
    const sig = `${label}|${busy}|${d.open}|${d.open ? "" : firstLine(b.text || "", 100)}`;
    if (t.sumSig === sig) return;
    t.sumSig = sig;
    t.sum.title = d.open ? "Collapse this reasoning" : "Show this reasoning";
    fill(t.sum, busy ? h("span", { class: "spinner" }) : icon("spark"), h("span", { class: busy ? "shimmer" : "" }, label),
      !d.open && b.text ? h("span", { class: "cc-target help" }, firstLine(b.text, 100)) : null);
  }

  // An image in a reply (![alt](src)): a file in the session's workspace, from the server
  // (only image files, only from the workspace). An image from the web is only a link to it.
  function image(src, alt) {
    if (/^https?:\/\//i.test(src)) return `<a href="${MD.esc(src)}" target="_blank" rel="noopener noreferrer">${MD.esc(alt || src)}</a>`;
    if (/^[a-z][\w+.-]*:/i.test(src) && !/^file:/i.test(src)) return null;
    const url = `api/code/sessions/${encodeURIComponent(X.sid)}/image?path=${encodeURIComponent(src)}`;
    return `<a class="md-img-link" href="${MD.esc(url)}" target="_blank" rel="noopener" title="${MD.esc(src)}">`
      + `<img class="md-img" src="${MD.esc(url)}" alt="${MD.esc(alt || "")}" loading="lazy" data-path="${MD.esc(src)}"></a>`;
  }

  // A link to a file in the session's workspace or project folder: a downloadable file link.
  // Web links (http/https) are left to the Markdown renderer's normal links.
  function fileLink(text, src) {
    if (!src || src.startsWith("#")) return null;
    if (/^[a-z][\w+.-]*:/i.test(src) && !/^file:/i.test(src)) return null;
    const url = `api/code/sessions/${encodeURIComponent(X.sid)}/file?path=${encodeURIComponent(src)}`;
    return `<a class="md-file-link" href="${MD.esc(url)}" download title="${MD.esc(`Download ${src}`)}">`
      + `<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M19 9h-4V3H9v6H5l7 7 7-7zM5 18v2h14v-2H5z"></path></svg>`
      + `${MD.esc(text)}</a>`;
  }

  // An image that can't be shown says so, with its path and why.
  function images(root) {
    for (const img of root.querySelectorAll("img.md-img[data-path]")) {
      img.addEventListener("error", async () => {
        let why = "can't be shown";
        try { const r = await fetch(img.src); if (!r.ok) why = (await r.json()).detail || why; } catch { /* keep */ }
        const note = h("span", { class: "md-img-missing help" }, icon("file"), " ", img.alt || img.dataset.path, ": ", why);
        (img.closest(".md-img-link") || img).replaceWith(note);
      }, { once: true });
    }
  }

  // ------------------------------------------------------------ the work lines
  function group(items) {
    const first = items[0].key;
    let g = X.groups.get(first);
    if (!g) {
      // Closed until you open it, and as you left it after: one that opened and closed by itself
      // as the agent worked made the conversation's height jump.
      g = { el: h("details", { class: "cc-work", "data-key": `g:${first}` }), sum: h("summary", {}), list: h("div", { class: "cc-work-list" }), sig: null };
      g.el.append(g.sum, g.list);
      g.el.open = !!positions.get(X.sid)?.groups.has(first);
      X.groups.set(first, g);
    }
    const busy = X.running && (items.some(itemBusy) || (X.state?.state === "working" && items.some((i) => i.last)));
    const failed = items.filter(itemFailed).length;
    const text = workSummary(items);
    const sig = `${busy}|${text}|${failed}`;
    if (g.sig !== sig) {
      fill(g.sum, busy ? h("span", { class: "spinner" }) : icon("code"), h("span", { class: "cc-work-text" }, text),
        failed ? h("span", { class: "cc-bad" }, `· ${failed} failed`) : null);
      g.sig = sig;
    }
    patchChildren(g.list, items.map(itemNode));
    return g.el;
  }

  function itemBusy(i) {
    if (i.kind === "tool") return i.res ? i.res.busy : i.last && i.entry.busy !== false && X.state?.state === "working";
    return !!i.entry?.busy;
  }

  function itemFailed(i) {
    if (i.kind === "tool") return !!(i.res && !i.res.busy && (i.res.isError || i.res.command?.exit));
    return i.kind === "error" && !i.aborted;
  }

  function workSummary(items) {
    const parts = [];
    const by = {};
    for (const t of items.filter((i) => i.kind === "tool")) (by[t.call?.tool || "other"] ||= []).push(t);
    let other = 0;
    for (const [tool, list] of Object.entries(by)) {
      const n = TOOL_NOUN[tool];
      if (n) parts.push(`${list.length} ${list.length === 1 ? n[0] : n[1]}`);
      else other += list.length;
    }
    if (other) parts.push(`${other} other tool${other === 1 ? "" : "s"}`);
    if (parts.length) return parts.join(" · ");
    const thought = items.filter((i) => i.kind === "thinking");
    if (thought.length) {
      const secs = thought.reduce((a, i) => a + (i.block.seconds || 0), 0);
      return secs ? `Thought for ${fmtSecs(secs)}` : "Thought";
    }
    const k = items[0];
    if (k.kind === "compaction") return k.entry.kind === "branch" ? "Summarised the branch left behind" : "Summarised the conversation so far";
    if (k.kind === "error") return k.aborted ? "Stopped" : `${agent()} reported an error`;
    if (k.kind === "notice" && sessionMessage(k.entry)) return `A message from “${sessionMessage(k.entry).from}”`;
    if (k.kind === "notice" && bgJobMessage(k.entry)) return bgJobMessage(k.entry).summary;
    if (k.kind === "notice" && agentTimerMessage(k.entry)) return `Agent timer: ${firstLine(agentTimerMessage(k.entry).body)}`;
    if (k.kind === "notice") return k.entry.what === "model" ? `Model: ${k.entry.text}` : k.entry.what === "thinking" ? `Thinking level: ${k.entry.text}`
      : (k.entry.title || `A notice from ${agent()}`);
    return "Working";
  }

  // A message from a connected session (agents/pi_sessions.ts): who sent it, and what it says.
  function sessionMessage(e) {
    if (e.what !== "custom" || e.title !== "jardin-session-message") return null;
    const m = /^Message from the session "([^"]*)" \(session ([0-9a-f]{8})\)/.exec(e.text || "");
    const at = (e.text || "").indexOf("\n\n");
    return { from: m ? m[1] : "another session", sid: m ? m[2] : null, text: at >= 0 ? e.text.slice(at + 2) : e.text || "" };
  }

  // A finished background tool job (agents/pi_background.ts).
  function bgJobMessage(e) {
    if (e.what !== "custom" || e.title !== "jardin-bg-job") return null;
    const raw = e.text || "";
    const at = raw.indexOf("\n\n");
    const head = (at >= 0 ? raw.slice(0, at) : firstLine(raw)).replace(/^\[|\]$/g, "");
    const body = at >= 0 ? raw.slice(at + 2) : raw;
    const failed = /\bfailed\b/i.test(head);
    return { head, summary: head || "Background job finished", body, failed };
  }

  // A one-shot timer set by pi itself (agents/pi_background.ts).
  function agentTimerMessage(e) {
    if (e.what !== "custom" || e.title !== "jardin-agent-timer") return null;
    const raw = e.text || "";
    const at = raw.indexOf("\n\n");
    const head = at >= 0 ? raw.slice(0, at) : "";
    const body = at >= 0 ? raw.slice(at + 2) : raw;
    return { head, body };
  }

  // One row of the work: a line, and what it did when opened (built when first opened).
  function itemNode(i) {
    const key = `w${i.key}`;
    const obj = i.kind === "tool" ? (i.res || i.call) : i.kind === "thinking" ? i.block : i.entry;
    const c = X.cache.get(key);
    if (c && c.obj === obj && c.busy === itemBusy(i) && c.running === X.running) return c.node;
    const old = c?.node;
    let n;
    const e = i.entry;
    if (i.kind === "tool") n = toolRow(i);
    else if (i.kind === "thinking") {
      n = row(e.id, false, "spark", "Thought", i.block.seconds ? `for ${fmtSecs(i.block.seconds)}` : firstLine(i.block.text, 100),
        i.block.text ? () => h("p", { class: "cc-thinking" }, i.block.text) : null);
    } else if (i.kind === "error") {
      n = row(e.id, false, i.aborted ? "stop" : "close", i.aborted ? "Stopped" : "Error", firstLine(i.text || e.text),
        () => h("pre", { class: "cc-pre" }, i.text || e.text), i.aborted ? "" : "bad");
    } else if (i.kind === "compaction") {
      n = row(e.id, false, "article", "Summarised", e.kind === "branch" ? "the branch left behind" : "the conversation so far"
        + (e.tokensBefore ? ` (${Math.round(e.tokensBefore / 1000)}k tokens)` : ""), () => renderMd(e.summary || "", "md", false));
    } else if (i.kind === "notice" && sessionMessage(e)) {
      const m = sessionMessage(e);
      n = row(e.id, false, "chat", "Message", `from “${m.from}”: ${firstLine(m.text)}`, () => h("pre", { class: "cc-pre" }, m.text));
    } else if (i.kind === "notice" && bgJobMessage(e)) {
      const m = bgJobMessage(e);
      n = row(e.id, false, "tune", "Background job", m.head, () => h("pre", { class: "cc-pre" }, m.body), m.failed ? "bad" : "");
    } else if (i.kind === "notice" && agentTimerMessage(e)) {
      const m = agentTimerMessage(e);
      n = row(e.id, false, "alarm", "Agent timer", firstLine(m.body), () => h("pre", { class: "cc-pre" }, e.text));
    } else if (i.kind === "notice") {
      const verb = { task: "Background task", model: "Model", thinking: "Thinking level", custom: "Extension" }[e.what] || "Notice";
      n = row(e.id, e.busy, "spark", verb, e.what === "model" || e.what === "thinking" ? e.text : (e.title || firstLine(e.text)),
        e.text && e.what !== "model" && e.what !== "thinking" ? () => h("pre", { class: "cc-pre" }, e.text) : null);
    } else {
      n = row(e.id, false, "code", "Step", `something this view can't read yet (${e.role})`, null);
    }
    X.cache.set(key, { obj, node: n, busy: itemBusy(i), running: X.running });
    if (old?.open && n.build) {
      n.open = true;
      n.build();
      const scrolls = [...old.querySelectorAll(".cc-pre, .diff-body")].map((p) => ({ top: p.scrollTop, end: nearBottom(p, 4) && p.scrollTop > 0 }));
      X.after.push(() => [...n.querySelectorAll(".cc-pre, .diff-body")].forEach((p, j) => {
        const s = scrolls[j];
        if (s) p.scrollTop = s.end ? p.scrollHeight : s.top;
      }));
    }
    return n;
  }

  function row(id, busyEntry, ic, verb, target, body, cls = "") {
    // A step the agent left unfinished when it stopped isn't running any more.
    const busy = busyEntry && X.running;
    const sum = h("summary", {}, busy ? h("span", { class: "spinner" }) : icon(ICONS[ic] ? ic : "tune"), h("b", {}, verb), " ",
      h("span", { class: "cc-target" }, target || ""),
      busyEntry && !X.running ? h("span", { class: "help" }, " · interrupted") : null);
    const d = h("details", { class: `cc-step ${cls} ${busy ? "busy" : ""}`, "data-id": id }, sum);
    if (!body) { d.classList.add("plain"); return d; }
    let built = false;
    d.build = () => { if (!built) { built = true; d.append(h("div", { class: "cc-detail" }, body())); } };
    d.addEventListener("toggle", () => { if (d.open) d.build(); });
    if (X.opened.has(id)) d.open = true;  // shown in full: stays open
    return d;
  }

  function toolRow(i) {
    const call = i.call || {};
    const res = i.res;
    const tool = call.tool || res?.tool || "other";
    const t = call.target || res?.summary || "";
    const target = tool === "bash" ? h("code", {}, firstLine(t, 140))
      : ["read", "edit", "write"].includes(tool) && t ? h("code", { title: t }, shortPath(t))
        : (res?.summary || t || call.name || "");
    const busy = itemBusy(i);
    const verb = busy && tool === "bash" ? "Running" : res?.verb || VERB[tool] || call.name || "Tool";
    const exit = res && !res.busy && res.command?.exit ? res.command.exit : 0;
    const cls = res && !res.busy && (res.isError || exit) ? "bad" : "";
    const id = res?.id || `${i.entry.id}:${call.id}`;
    const d = row(id, busy || (!!res?.busy), TOOL_ICON[tool] || "tune", verb, target, () => toolBody(call, res), cls);
    const sum = d.querySelector("summary");
    if (res?.summary && tool === "bash") sum.title = res.summary;
    if (exit) sum.append(h("span", { class: "cc-bad" }, ` · exit ${exit}`));
    if (!res && !busy) sum.append(h("span", { class: "help" }, X.running ? " · waiting" : " · no result"));
    if (call.name && tool === "other") sum.querySelector("b").textContent = call.name;
    return d;
  }

  function toolBody(call, res) {
    const a = call?.arguments || {};
    const out = [];
    const r = res || {};
    if (r.summary && (r.command || r.files?.length)) out.push(h("p", { class: "help" }, r.summary));
    if (r.error && !r.command) out.push(h("div", { class: "notice bad" }, r.error));
    const files = r.files || (a.path ? [a.path] : []);
    if (r.command || call?.tool === "bash") {
      const c = r.command || { command: a.command || "" };
      out.push(h("pre", { class: "cc-pre cc-cmd" }, `$ ${c.command || a.command || ""}`));
      if (c.output) out.push(h("pre", { class: "cc-pre" }, String(c.output).replace(/\r\n/g, "\n")));
      const done = res && !res.busy && c.exit !== null && c.exit !== undefined;
      out.push(h("div", { class: "help" }, `${c.background ? "In the background" : done ? `Exit code ${c.exit}` : X.running ? "Still running" : `Interrupted when ${agent()} stopped`}${c.cwd ? ` · in ${c.cwd}` : ""}`));
    } else if (r.diff) {
      out.push(agentDiff(r.diff, files[0]));
    } else if (r.edits?.length || (call?.tool === "edit" && (a.edits || a.oldText !== undefined))) {
      const edits = r.edits?.length ? r.edits : (a.edits || [a]).map((x) => ({ old: x.oldText || "", new: x.newText || "" }));
      for (const x of edits) out.push(diff(x.old, x.new, files[0]));
    } else if (call?.tool === "write" || r.written !== undefined) {
      const body = r.written ?? a.content ?? a.Content ?? "";
      out.push(body ? diff("", body, files[0]) : h("p", { class: "help" }, textOf(r.content)));
    } else if (r.questions?.length) {
      for (const q of r.questions) {
        out.push(h("div", { class: "cc-question" }, h("b", {}, q.question),
          h("ul", {}, q.options.map((o) => h("li", { class: o.key === q.answer ? "chosen" : "" }, o.label, o.key === q.answer ? h("span", { class: "help" }, " · your answer") : null)))));
      }
    } else if (r.plan) {
      out.push(renderMd(r.plan, "md", false));
    } else {
      const shown = Object.entries(a).filter(([k, v]) => v !== "" && v !== null && !["command", "path"].includes(k) || (k === "path" && !files.length));
      if (shown.length) out.push(h("dl", { class: "cc-args" }, shown.flatMap(([k, v]) => [h("dt", {}, k), h("dd", {}, h("pre", { class: "cc-pre" }, typeof v === "string" ? v : JSON.stringify(v, null, 2)))])));
      if (r.details) out.push(renderMd(r.details, "md", false));
    }
    const text = textOf(r.content);
    if (text && !r.command && !r.questions && !["edit", "write"].includes(call?.tool)) out.push(h("pre", { class: "cc-pre" }, text));
    else if (text && ["edit", "write"].includes(call?.tool) && !(r.summary && files.length)) out.push(h("div", { class: "help" }, firstLine(text)));
    for (const b of (r.content || []).filter((x) => x.type === "image")) {
      out.push(b.data ? h("img", { class: "md-img", src: `data:${b.mime};base64,${b.data}`, alt: "" })
        : h("div", { class: "help" }, `🖼 ${b.mime}, ${fmtBytes(b.bytes)} `, res ? imageButton(res) : null));
    }
    if (res && res.cut && !out.some((n) => n.classList?.contains("cc-more"))) out.push(showAll(res));
    return h("div", {}, ...out);
  }

  // A tool result's image, loaded with the whole entry (images aren't sent with the chat).
  function imageButton(res) {
    const b = h("button", { class: "small cc-more" }, "Show the image");
    b.addEventListener("click", async () => {
      b.disabled = true;
      try {
        const owner = X;
        const full = await api("GET", `api/code/sessions/${encodeURIComponent(X.sid)}/chat/${encodeURIComponent(res.id)}`);
        if (owner !== X || X.steps.get(res.id) !== res) return;
        full.seq = res.seq;
        X.opened.add(res.id);
        X.steps.set(res.id, full);
        render();
      } catch (e) { b.disabled = false; fail(e); }
    });
    return b;
  }

  // The agent's own diff (pi: line numbers, "+"/"-" after them), as it wrote it.
  function agentDiff(text, file) {
    const body = h("pre", { class: "diff-body" });
    for (const l of String(text).split("\n").slice(0, 800)) {
      const m = /^\s*([+-])?\s*\d*\s/.exec(l);
      body.append(h("span", { class: `dl ${m?.[1] === "+" ? "add" : m?.[1] === "-" ? "del" : /^\s*\.\.\./.test(l) ? "hunk" : ""}` }, l));
    }
    return h("div", { class: "diff-file cc-diff" }, file ? h("div", { class: "diff-name mono" }, file) : null, body);
  }

  function diff(before, after, file) {
    const b = before.split("\n"), a = after.split("\n");
    // Only the lines that changed, with up to 2 unchanged around them.
    let pre = 0;
    while (pre < b.length && pre < a.length && b[pre] === a[pre]) pre++;
    let suf = 0;
    while (suf < b.length - pre && suf < a.length - pre && b[b.length - 1 - suf] === a[a.length - 1 - suf]) suf++;
    const ctxA = Math.max(0, pre - 2), ctxB = Math.min(suf, 2);
    const body = h("pre", { class: "diff-body" });
    for (const l of b.slice(ctxA, pre)) body.append(h("span", { class: "dl" }, ` ${l}`));
    for (const l of b.slice(pre, b.length - suf)) body.append(h("span", { class: "dl del" }, `-${l}`));
    const added = a.slice(pre, a.length - suf);
    for (const l of added.slice(0, 400)) body.append(h("span", { class: "dl add" }, `+${l}`));
    if (added.length > 400) body.append(h("span", { class: "dl hunk" }, `… ${added.length - 400} more lines`));
    for (const l of a.slice(a.length - suf, a.length - suf + ctxB)) body.append(h("span", { class: "dl" }, ` ${l}`));
    return h("div", { class: "diff-file cc-diff" }, file ? h("div", { class: "diff-name mono" }, file) : null, body);
  }

  // ------------------------------------------------------------ what the agent shows right now
  function renderLive() {
    const box = $(".cc-live");
    if (!box || !X) return;
    const st = X.state || {};
    const a = agent();
    // Drawn again only when what it shows changes (the state comes in often).
    const sig = JSON.stringify([X.running, st.state, st.detail, st.model, st.question, st.options, st.selected,
      X.running ? null : [X.session?.detail, X.session?.guard?.violation, X.session?.conversation]]);
    if (X.live === sig && box.childElementCount) return;
    X.live = sig;
    const kids = [];
    if (!X.running) {
      const s = X.session || {};
      kids.push(h("div", { class: "cc-card" },
        h("div", {}, h("b", {}, s.detail || "Stopped"),
          h("div", { class: "help" }, s.guard?.violation ? `The guard stopped it: ${s.guard.violation}. Check Enable Telemetry in agy's /config, then Resume.`
            : s.conversation ? `Resume opens ${a} in the same conversation.` : `Resume starts ${a} again in this workspace.`)),
        h("button", { class: "primary small", onclick: () => X.hooks.resume() }, icon("play"), "Resume")));
    } else if (st.state === "working" || st.state === "starting" || !st.state) {
      const label = st.state === "working" ? "Working" : `Starting ${a}`;
      kids.push(h("div", { class: "cc-status" }, h("span", { class: "thinking" }, h("span", { class: "spinner" }), h("span", { class: "shimmer" }, label)),
        st.detail ? h("span", { class: "help" }, st.detail) : null,
        st.model ? h("span", { class: "help" }, st.model) : null,
        h("span", { class: "grow" }),
        st.state === "working" ? h("button", { class: "small", title: `Esc: ${a} stops what it's doing`, onclick: () => X.hooks.send("\x1b") }, icon("stop"), "Stop") : null));
    } else if ((st.state === "choice" || st.state === "trust") && st.options?.length) {
      kids.push(h("div", { class: "cc-card cc-ask" },
        h("div", { class: "cc-ask-q" }, h("b", {}, st.question || st.detail || `${a} asks`)),
        h("div", { class: "cc-options" }, st.options.map((label, i) => h("button", { class: `small ${i === st.selected ? "tonal" : ""}`,
          title: i === st.selected ? `Highlighted in ${a}: Enter` : `${Math.abs(i - st.selected)}× ${i > st.selected ? "↓" : "↑"}, then Enter`,
          onclick: async () => {
            for (const b of $$(".cc-options button")) b.disabled = true;
            try { await X.hooks.request({ type: "choose", index: i, question: st.question, label }); }
            catch (err) { fail(err); for (const b of $$(".cc-options button")) b.disabled = false; }
          } }, label))),
        h("div", { class: "row" },
          h("button", { class: "small", onclick: () => X.hooks.send("\x1b") }, "Esc"),
          h("button", { class: "small", onclick: () => X.hooks.showTerminal() }, icon("code"), "Answer in the terminal"))));
    } else if (st.state === "choice" || st.state === "trust" || st.state === "signin") {
      kids.push(h("div", { class: "cc-card cc-ask" },
        h("div", {}, h("b", {}, st.detail || `${a} is waiting for you`),
          h("div", { class: "help" }, st.state === "signin" ? "Sign in in the terminal." : "The chat can't show this one: answer it in the terminal.")),
        h("button", { class: "small primary", onclick: () => X.hooks.showTerminal() }, icon("code"), "Open the terminal")));
    } else if (st.detail) {
      kids.push(h("div", { class: "cc-status" }, h("span", { class: "help" }, "⚠ ", st.detail)));
    } else {
      // Running and waiting for you: a quiet line as tall as "Working", so the conversation's
      // height doesn't change each time the agent starts and stops.
      kids.push(h("div", { class: "cc-status cc-idle" }, h("span", { class: "help" }, `${a} is waiting for you`)));
    }
    fill(box, ...kids);
    // Running state also changes the spinner on the work line.
    if (X.steps.size) render();
  }

  // ------------------------------------------------------------ small things
  function firstLine(t, n = 120) {
    const l = String(t || "").split("\n").find((x) => x.trim()) || "";
    return l.length > n ? `${l.slice(0, n)}…` : l;
  }
  function shortPath(p) {
    const parts = String(p).replace(/^file:\/\//, "").split("/").filter(Boolean);
    return parts.length > 2 ? `…/${parts.slice(-2).join("/")}` : parts.join("/");
  }
  function usageText(u) {
    if (!u || (u.input == null && u.output == null)) return "";
    const k = (n) => (n >= 1000 ? `${(n / 1000).toFixed(n >= 10000 ? 0 : 1)}k` : String(n || 0));
    return `${k((u.input || 0) + (u.cacheRead || 0) + (u.cacheWrite || 0))} in · ${k(u.output)} out${u.cacheRead ? ` (${k(u.cacheRead)} cached)` : ""}`;
  }
  function fmtBytes(n) { return n >= 1048576 ? `${(n / 1048576).toFixed(1)} MB` : `${Math.max(1, Math.round((n || 0) / 1024))} KB`; }
  function fmtSecs(s) { return s >= 90 ? `${Math.round(s / 60)} min` : `${Math.round(s)} s`; }
  function timeOf(t) { return new Date(t * 1000).toLocaleString([], { hour: "2-digit", minute: "2-digit", month: "short", day: "numeric" }); }

  return { pane, onSteps, onState, loadStopped, render, leave, forget, hide, restore, reasoningShown, setReasoning, active: () => X?.sid };
})();
