// Code mode: agent sessions (agy, the Antigravity CLI, or pi) in a sandbox, each in a terminal you type into, in
// projects whose repositories are GitHub clones. A session shows as a chat (codechat.js) or as its terminal; it's
// the same terminal either way. The app never types into a session on its own: everything that reaches the agent is
// yours.

Object.assign(ICONS, {
  code: "M9.4 16.6L4.8 12l4.6-4.6L8 6l-6 6 6 6 1.4-1.4zm5.2 0l4.6-4.6-4.6-4.6L16 6l6 6-6 6-1.4-1.4z",
  chat: "M20 2H4a2 2 0 0 0-2 2v18l4-4h14a2 2 0 0 0 2-2V4a2 2 0 0 0-2-2zm0 14H5.2L4 17.2V4h16v12z",
  merge: "M17 20.41L18.41 19 15 15.59 13.59 17 17 20.41zM7.5 8H11v5.59L5.59 19 7 20.41l6-6V8h3.5L12 3.5 7.5 8z",
  branch: "M22 11V3h-7v3H9V3H2v8h7V8h2v10h4v3h7v-8h-7v3h-2V8h2v3z",
  repo: "M10 4H4a2 2 0 0 0-2 2v12a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-8l-2-2z",
  shield: "M12 1L3 5v6c0 5.55 3.84 10.74 9 12 5.16-1.26 9-6.45 9-12V5l-9-4zm-1 16l-4-4 1.4-1.4L11 14.2l5.6-5.6L18 10l-7 7z",
  play: "M8 5v14l11-7z",
  colab: "M3 12a4.5 4.5 0 0 1 7.7-3.2l-1.6 1.6A2.25 2.25 0 1 0 9.1 13.6l1.6 1.6A4.5 4.5 0 0 1 3 12zm18 0a4.5 4.5 0 0 1-7.7 3.2l1.6-1.6a2.25 2.25 0 1 0 0-3.2l-1.6-1.6A4.5 4.5 0 0 1 21 12z",
  pr: "M6 3a3 3 0 0 0-1 5.83v6.34A3 3 0 1 0 7 15.17V8.83A3 3 0 0 0 6 3zm12 12.17V8a3 3 0 0 0-3-3h-2V2L9 6l4 4V7h2a1 1 0 0 1 1 1v7.17A3 3 0 1 0 18 15.17z",
  project: "M20 6h-8l-2-2H4a2 2 0 0 0-2 2v12a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2zm0 12H4V8h16v10zM8 11h8v2H8z",
  person: "M12 12a4 4 0 1 0 0-8 4 4 0 0 0 0 8zm0 2c-2.7 0-8 1.3-8 4v2h16v-2c0-2.7-5.3-4-8-4z",
  log: "M3 5h2v2H3V5zm4 0h14v2H7V5zM3 11h2v2H3v-2zm4 0h14v2H7v-2zm-4 6h2v2H3v-2zm4 0h14v2H7v-2z",
  setup: "M3 17v2h6v-2H3zM3 5v2h10V5H3zm10 16v-2h8v-2h-8v-2h-2v6h2zM7 9v2H3v2h4v2h2V9H7zm14 4v-2H11v2h10zm-6-4h2V7h4V5h-4V3h-2v6z",
  folder: "M10 4H4a2 2 0 0 0-2 2v12a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-8l-2-2z",
  net: "M12 2a10 10 0 1 0 0 20 10 10 0 0 0 0-20zm6.9 6h-2.9a15.7 15.7 0 0 0-1.4-3.6A8 8 0 0 1 18.9 8zM12 4c.8 1.2 1.5 2.5 1.9 4h-3.8c.4-1.5 1.1-2.8 1.9-4zM4.3 14a8.2 8.2 0 0 1 0-4h3.4a16.5 16.5 0 0 0 0 4H4.3zm.8 2h2.9c.3 1.3.8 2.5 1.4 3.6A8 8 0 0 1 5.1 16zM8 8H5.1a8 8 0 0 1 4.3-3.6C8.8 5.5 8.3 6.7 8 8zm4 12c-.8-1.2-1.5-2.5-1.9-4h3.8c-.4 1.5-1.1 2.8-1.9 4zm2.3-6H9.7a14.7 14.7 0 0 1 0-4h4.6a14.7 14.7 0 0 1 0 4zm.3 5.6c.6-1.1 1.1-2.3 1.4-3.6h2.9a8 8 0 0 1-4.3 3.6zm1.7-5.6a16.5 16.5 0 0 0 0-4h3.4a8.2 8.2 0 0 1 0 4h-3.4z",
  warn: "M1 21h22L12 2 1 21zm12-3h-2v-2h2v2zm0-4h-2v-4h2v4z",
});

const Code = (() => {
  const C = {
    overview: null, sessions: new Map(), colab: null, google: null, github: null,
    term: null, fit: null, ws: null, sid: null, resizeObs: null, exit: null, termState: null, reqs: new Map(), reqSeq: 0,
    ptyOn: false, ptyBuf: [], pingTimer: null, pongTimer: null, wsGen: 0,
    pane: store("code:pane") || "chat",
  };
  const VIEWS = new Set(["code", "colab", "project", "signin"]);
  const STATE_TEXT = { working: "Working", idle: "Waiting for you", choice: "Asks you to choose", trust: "Asks to trust the folder",
    signin: "Needs a sign-in", starting: "Starting", stopped: "Stopped", running: "Running" };

  const mode = () => store("mode") || "chat";
  function setMode(m) {
    store("mode", m);
    document.body.dataset.mode = m;
    for (const b of $$("#mode-seg button")) { const on = b.dataset.mode === m; b.classList.toggle("on", on); b.setAttribute("aria-checked", String(on)); }
    $("#new-chat span").textContent = m === "code" ? "New session" : "New chat";
    $("#new-chat").title = m === "code" ? "New code session" : "New chat (Alt+N)";
    $("#search").placeholder = m === "code" ? "Search sessions" : "Search chats";
  }

  // Routing and Settings can ask for the initial snapshot in the same tick.
  let initialLoad;
  function load() {
    if (C.overview) return loadSnapshot();
    return initialLoad ??= loadSnapshot().finally(() => { initialLoad = null; });
  }
  async function loadSnapshot() {
    // Skills already arrive in bootstrap and the live skills event.
    const [ov, colab, google, github] = await Promise.all([api("GET", "api/code"), api("GET", "api/colab").catch(() => null),
      api("GET", "api/google").catch(() => null), api("GET", "api/github").catch(() => null)]);
    C.overview = ov;
    C.colab = colab;
    C.google = google;
    C.github = github;
    C.sessions = new Map(ov.sessions.map((s) => [s.id, s]));
    if (mode() === "code") renderSidebar();
  }
  let sidebarFrame = 0;
  function updateSessionList() {
    if (sidebarFrame || mode() !== "code") return;
    sidebarFrame = requestAnimationFrame(() => { sidebarFrame = 0; renderSidebar(); });
  }
  // The GitHub sign-in opens a little window; the callback page tells us it's done.
  window.addEventListener("message", (e) => {
    if (e.origin !== location.origin || e.data?.type !== "jardin-github") return;
    api("GET", "api/github").then((g) => {
      C.github = g;
      if (e.data.ok) toast(g.login ? `GitHub connected as ${g.login}` : "GitHub connected");
      else toast("The GitHub sign-in didn't finish", { bad: true, ms: 5000 });
      if ($(".modal.prefs") && store("prefsTab") === "code") showPrefsTab("code");
      if (S.view.kind === "project") rerender();
    }).catch(fail);
  });

  // ------------------------------------------------------------ live events
  function onEvent(e) {
    if (e.type === "code") {
      const old = C.sessions.get(e.session.id);
      C.sessions.set(e.session.id, e.session);
      if (!old || old.title !== e.session.title || old.project !== e.session.project || old.running !== e.session.running
          || old.updated !== e.session.updated || sessionState(old) !== sessionState(e.session)
          || old.repos.length !== e.session.repos.length) updateSessionList();
      if (S.view.kind === "code" && S.view.id === e.session.id) {
        // The top bar and the panel only when what they show changed (a running session's
        // events come often: its screen).
        if (!old || chromeOf(old) !== chromeOf(e.session)) { renderTopbar(); renderSettings(); }
        if (old?.running && !e.session.running) showStopped(e.session);
        if (e.session.running) CodeChat.onState(e.session.screen || C.termState, true, e.session);
        if (!old?.running && e.session.running && !C.ws) mountTerminal(e.session.id);
      }
    } else if (e.type === "google") {
      C.google = e.google;
      if ($("#code-google")) showPrefsTab("accounts");
      // The open session's summary says what it runs with, which a sign-in's change changes.
      if (S.view.kind === "code" && S.view.id) {
        const sid = S.view.id;
        api("GET", `api/code/sessions/${sid}`).then((s) => {
          C.sessions.set(sid, s);
          if (S.view.kind === "code" && S.view.id === sid) { renderTopbar(); renderSettings(); }
        }).catch(() => {});
      }
    } else if (e.type === "colab") {
      C.colab = e.colab;
      if (mode() === "code") renderSidebar();
      if (S.view.kind === "colab") viewColab();
    } else if (e.type === "code_deleted") {
      C.sessions.delete(e.id);
      if (mode() === "code") renderSidebar();
      if (S.view.kind === "code" && S.view.id === e.id) location.hash = "#code";
    } else if (e.type === "code_accounts") {
      if (C.overview) { C.overview.accounts = e.accounts; C.overview.default_account = e.default_account; }
      if ($("#code-accounts")) showPrefsTab("accounts");
      if (S.view.kind === "code" && !S.view.id) rerender();
      else if (S.view.kind === "code") { renderTopbar(); renderSettings(); }
    } else if (e.type === "code_projects") {
      if (C.overview) C.overview.projects = e.projects;
      if (mode() === "code") renderSidebar();
      if ((S.view.kind === "code" && !S.view.id) || S.view.kind === "project") rerender();
    } else if (e.type === "github") {
      C.github = e.github;
      if ($(".modal.prefs") && store("prefsTab") === "code") showPrefsTab("code");
    } else if (e.type === "code_agy") {
      if (C.overview) C.overview.agy = e.agy;
      if ($("#code-prefs")) showPrefsTab("code");
      if (S.view.kind === "project") rerender();
    }
  }

  // What a session's top bar and panel show.
  function chromeOf(s) {
    return JSON.stringify([s.title, s.running, s.agent, s.guard?.violation, s.guard?.telemetry_ok, s.unmatched_inputs, s.account, s.colab, s.colab_available, s.drive, s.google, s.links, s.wake_paused,
      s.repos, s.project, s.cwd, s.declared, s.conversation, s.detail, s.alarms,
      s.screen?.background_jobs, s.screen?.timers, s.background_jobs, s.timers]);
  }

  // ------------------------------------------------------------ sidebar
  // The sidebar: Colab, then the projects with their sessions under each (and the sessions from
  // before projects, under "Without a project").
  function renderSidebarCode() {
    const list = $("#chat-list");
    const q = S.search.trim().toLowerCase();
    const sessions = [...C.sessions.values()].filter((s) => !q || s.title.toLowerCase().includes(q)
      || (s.project || "").toLowerCase().includes(q) || s.repos.some((r) => r.name.toLowerCase().includes(q))).sort((a, b) => b.updated - a.updated);
    const v = S.view;
    const nav = (hash, ic, label, active, extra) => h("button", { class: `nav-item${active ? " active" : ""}`, onclick: () => { location.hash = hash; } },
      icon(ic), h("span", { style: "flex:1;text-align:left" }, label), extra || null);
    const nodes = [
      nav("#colab", "colab", "Colab", v.kind === "colab", colabBadge()),
      h("div", { class: "group-title row-title" }, h("span", { style: "flex:1" }, "Projects"),
        h("button", { class: "icon small-icon", title: "New project", "aria-label": "New project", onclick: () => newProject() }, icon("plus"))),
    ];
    const item = (s) => {
      const st = sessionState(s);
      const active = v.kind === "code" && v.id === s.id;
      return h("button", { class: `chat-item sub${active ? " active" : ""}`, title: `${s.title} · ${STATE_TEXT[st] || st}`,
        onclick: () => { location.hash = `#code/${s.id}`; } },
        h("span", { class: "title" }, s.title),
        s.repos.length ? h("span", { class: "tag" }, s.repos.length === 1 ? s.repos[0].name : `${s.repos.length} repos`) : null,
        h("span", { class: `code-dot ${st}`, title: STATE_TEXT[st] || st }));
    };
    const projects = projectList();
    const byProject = new Map();
    for (const s of sessions) {
      const key = s.project || null;
      if (!byProject.has(key)) byProject.set(key, []);
      byProject.get(key).push(s);
    }
    const closed = store("code:closedProjects") || [];
    for (const p of projects) {
      const mine = byProject.get(p.name) || [];
      if (q && !mine.length && !p.name.toLowerCase().includes(q)) continue;
      const shut = closed.includes(p.name) && !(v.kind === "code" && mine.some((s) => s.id === v.id));
      nodes.push(h("div", { class: `project-item${v.kind === "project" && v.id === p.name ? " active" : ""}` },
        h("button", { class: "fold", title: shut ? "Show its sessions" : "Hide its sessions", "aria-expanded": String(!shut), onclick: () => {
          store("code:closedProjects", shut ? closed.filter((x) => x !== p.name) : [...closed, p.name]); renderSidebarCode();
        } }, h("span", { class: `caret${shut ? "" : " open"}` }, "›")),
        h("button", { class: "name", title: `${p.name}${p.description ? ` · ${p.description}` : ""}`, onclick: () => { location.hash = `#project/${encodeURIComponent(p.name)}`; } },
          icon("project"), h("span", { class: "title" }, p.name)),
        p.running ? h("span", { class: "code-dot working", title: `${p.running} running` }) : null,
        h("button", { class: "icon small-icon", title: `New session in ${p.name}`, "aria-label": `New session in ${p.name}`, onclick: () => newSession(p.name) }, icon("plus"))));
      if (!shut) nodes.push(mine.map(item));
    }
    const loose = byProject.get(null) || [];
    if (loose.length) {
      nodes.push(h("div", { class: "group-title", title: "Sessions from before projects: they work in a workspace of their own" }, "Without a project"));
      nodes.push(loose.map(item));
    }
    if (!projects.length) nodes.push(h("div", { class: "list-empty" }, "Make a project: its sessions work in a folder that's kept, with the repositories in it"));
    else if (q && !sessions.length) nodes.push(h("div", { class: "list-empty" }, "No sessions match"));
    const scroll = list.scrollTop;
    fill(list, ...nodes.flat());
    list.scrollTop = scroll;
  }

  const projectList = () => C.overview?.projects || [];
  const accountList = () => C.overview?.accounts || [];
  const kindOf = (a) => a?.kind || "agy";
  const accountsOf = (kind) => accountList().filter((a) => kindOf(a) === kind);
  const accountName = (a) => (a ? a.label || a.email || (kindOf(a) === "pi" && a.providers?.length ? `pi · ${a.providers.join(", ")}` : "")
    || `${kindOf(a)} account ${a.id}` : "a removed account");
  const accountOf = (id) => accountList().find((a) => a.id === id);
  // An agent a new session can run: installed here, with an account signed in (agy) or set up (pi).
  const usable = (kind) => !agentProblem(kind) && accountsOf(kind).some((a) => a.present);
  const signedIn = () => usable("agy") || usable("pi");
  const agentOf = (s) => s?.agent || "agy";

  function sessionState(s) {
    if (!s.running) return s.guard?.violation ? "refused" : "stopped";
    return s.screen?.state || "starting";
  }

  // ------------------------------------------------------------ routing
  async function route(kind, id) {
    CodeChat.leave();
    setMode("code");
    closeTerminal();
    S.chat = null;
    const view = S.view = { kind, id: id ? decodeURIComponent(id) : null };
    delete $("#view").dataset.mounted;
    if (!C.overview) {
      fill($("#view"), h("div", { class: "page", role: "status" }, "Loading sessions…"));
      await load();
      if (S.view !== view) return;
    } else renderSidebar();
    await rerender();
  }

  async function rerender() {
    const v = S.view;
    renderTopbar();
    renderSettings();
    if (v.kind === "signin") return viewSignin(v.id === "new" ? null : v.id);
    if (v.kind === "code" && v.id) return viewSession(v.id);
    if (v.kind === "project") return viewProject(v.id);
    if (v.kind === "code") return viewHome();
    if (v.kind === "colab") return viewColab();
  }

  function topbar(nodes) {
    const v = S.view;
    const title = (t) => h("h1", { class: "title", style: "cursor:default" }, t);
    if (v.kind === "signin") {
      const a = v.id && !v.id.startsWith("new") ? accountOf(v.id) : null;
      const pi = v.id === "new-pi" || kindOf(a) === "pi" && !!a;
      nodes.push(title(a ? (pi ? `pi for ${accountName(a)}: sign-ins, models, settings` : `agy for ${accountName(a)}: sign-in and telemetry`)
        : pi ? "Add a pi account" : "Add an agy account"));
    }
    else if (v.kind === "project") nodes.push(title(v.id));
    else if (v.kind === "code" && v.id) {
      const s = C.sessions.get(v.id);
      if (!s) return nodes.push(title("Session"));
      const t = h("h1", { class: "title", title: "Rename", tabindex: "0", onclick: () => rename(s, t),
        onkeydown: (e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); rename(s, t); } } }, s.title);
      nodes.push(t);
      // The rest is in the right column (sessionPanel), so the conversation keeps the height.
      // What needs you shows here as well: a stop by the guard, input this app didn't send.
      if (s.guard?.violation) nodes.push(guardChip(s));
      if (s.unmatched_inputs) nodes.push(inputsChip(s));
    } else if (v.kind === "code") nodes.push(title("Code"));
    else if (v.kind === "colab") nodes.push(title("Colab"));
  }

  function topbarEnd(nodes) {
    const v = S.view;
    if (v.kind === "project") {
      const p = projectList().find((x) => x.name === v.id);
      if (p) nodes.push(iconButton("trash", "Delete project", () => deleteProject(p)));
    }
    if (v.kind === "code" && v.id) {
      const s = C.sessions.get(v.id);
      if (!s) return;
      nodes.push(paneSeg(s));
      nodes.push(s.running ? iconButton("stop", "Stop the session (Resume carries on the conversation)", () => stopSession(s))
        : iconButton("play", "Resume", () => startSession(s)));
      nodes.push(iconButton("tune", "The session: its agent, account, repositories and setup", () => toggleSettings()));
    }
  }

  // Alarms (alarms.rs): a message of yours the agent gets at the times you choose, while the
  // session runs. Setting one is your input, sent like a message (the terminal WebSocket); what
  // you're writing survives the panel being drawn again, only for this session.
  const alarmDrafts = new Map();
  function alarmsCard(s, field) {
    if (!alarmDrafts.has(s.id)) alarmDrafts.set(s.id, { text: "", minutes: "30", repeat: true, repeats: "" });
    const d = alarmDrafts.get(s.id);
    const list = (s.alarms || []).filter((a) => a.state === "on" || a.note || a.fired || Date.now() / 1000 - a.created < 3600);
    const text = h("textarea", { rows: 2, "data-key": "alarm-text", placeholder: `What ${agentOf(s)} gets`, "aria-label": "The alarm's message",
      value: d.text, oninput: (e) => { d.text = e.target.value; } });
    const minutes = h("input", { type: "number", min: "1", max: "10080", step: "1", "data-key": "alarm-minutes", "aria-label": "Minutes",
      value: d.minutes, oninput: (e) => { d.minutes = e.target.value; } });
    const repeats = h("input", { type: "number", min: "1", max: "10000", step: "1", placeholder: "∞",
      "data-key": "alarm-repeats", "aria-label": "Number of times to fire (blank for unlimited)",
      title: "Total times to fire; leave blank to repeat until turned off",
      disabled: !d.repeat || null, value: d.repeats, oninput: (e) => { d.repeats = e.target.value; } });
    const repeat = h("input", { type: "checkbox", "data-key": "alarm-repeat", checked: d.repeat || null, onchange: (e) => {
      d.repeat = e.target.checked;
      repeats.disabled = !d.repeat;
    } });
    const set = h("button", { class: "small primary", disabled: !s.running || null, onclick: async (ev) => {
      const btn = ev.currentTarget;
      const n = Number(d.minutes);
      const rawRepeats = d.repeat ? d.repeats.trim() : "";
      let count = null;
      if (rawRepeats !== "") {
        const parsed = Number(rawRepeats);
        if (!Number.isInteger(parsed) || parsed < 1 || parsed > 10000) {
          fail(new Error("Repeat count must be a whole number between 1 and 10000 (or blank for unlimited)"));
          return;
        }
        count = parsed;
      }
      btn.disabled = true;
      try {
        const payload = { type: "alarm", text: d.text, minutes: n, recurring: d.repeat };
        if (count !== null) payload.repeats = count;
        await request(payload);
        d.text = "";
        toast(!d.repeat || count === 1 ? `Alarm set: once, in ${fmtMinutes(n * 60)}`
          : count !== null ? `Alarm set: every ${fmtMinutes(n * 60)}, ${count} times`
          : `Alarm set: every ${fmtMinutes(n * 60)}`);
      } catch (e) { fail(e); } finally { btn.disabled = false; }
    } }, icon("alarm"), "Set alarm");
    return h("div", { class: "card alarms" },
      field("Alarms"),
      h("p", { class: "help", style: "margin:0 0 8px" }, `A message of yours ${agentOf(s)} gets after the minutes you set, and again each time if it repeats (a set number of times, or until turned off), while the session runs (even while it works). It starts with “[Automatic alarm from Jardin, set by the user …; not typed just now]”, and the input log has it as an alarm you set.`),
      list.length ? h("ul", { class: "alarm-list" }, list.map((a) => alarmRow(s, a))) : null,
      text,
      h("div", { class: "alarm-when" },
        h("label", {}, "After", minutes, "min"),
        h("label", { class: "alarm-repeat" }, repeat, "Repeat"),
        h("label", { class: "alarm-repeats" }, repeats, "×"),
        h("span", { class: "grow" }), set),
      s.running ? null : h("p", { class: "help", style: "margin:6px 0 0" }, "Start the session to set one."),
      agentTimersList(s),
      bgJobsList(s));
  }

  function agentTimersList(s) {
    const timers = (s.running && Array.isArray(s.screen?.timers) ? s.screen.timers : null) || s.timers;
    if (!Array.isArray(timers) || !timers.length) return null;
    const at = (ms) => new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
    const list = [...timers].sort((a, b) => (a.status === "active" ? 0 : 1) - (b.status === "active" ? 0 : 1) || (b.createdAt || 0) - (a.createdAt || 0));
    const activeCount = list.filter((t) => !t.status || t.status === "active").length;
    return h("div", { style: "margin-top:10px" },
      h("div", { class: "help", style: "margin-bottom:4px" }, `Agent timers (one-shot, set by pi${activeCount ? ` · ${activeCount} active` : ""})`),
      h("ul", { class: "alarm-list" }, list.map((t) => {
        const st = t.status || "active";
        const when = st === "active"
          ? (t.fireAt ? (s.running ? `fires at ${at(t.fireAt)}` : `due at ${at(t.fireAt)} (resumes on start)`) : "active")
          : st === "fired" ? (t.firedAt ? `fired at ${at(t.firedAt)}` : "fired")
          : st;
        return h("li", { class: `alarm ${st === "active" ? "on" : "off"}` },
          h("div", { class: "alarm-text" }, icon("alarm"), h("span", {}, t.message || t.label || t.id)),
          h("div", { class: "help" }, [t.id, t.label || null, when].filter(Boolean).join(" · ")));
      })));
  }

  function bgJobsList(s) {
    const jobs = (s.running && Array.isArray(s.screen?.background_jobs) ? s.screen.background_jobs : null) || s.background_jobs;
    if (!Array.isArray(jobs) || !jobs.length) return null;
    const list = [...jobs].sort((a, b) => (a.status === "running" ? 0 : 1) - (b.status === "running" ? 0 : 1) || (b.startedAt || 0) - (a.startedAt || 0));
    const runningCount = list.filter((j) => !j.status || j.status === "running").length;
    return h("div", { style: "margin-top:10px" },
      h("div", { class: "help", style: "margin-bottom:4px" }, `Background jobs${runningCount ? ` · ${runningCount} running` : ""}`),
      h("ul", { class: "alarm-list" }, list.map((j) => {
        const st = j.status || "running";
        const dur = j.startedAt && j.finishedAt ? fmtDurationMs(j.finishedAt - j.startedAt) : null;
        return h("li", { class: `alarm ${st === "running" ? "on" : "off"}` },
          h("div", { class: "alarm-text" },
            st === "running" ? h("span", { class: "spinner" }) : icon("tune"),
            h("span", {}, `${j.tool}${j.label ? ` — ${j.label}` : j.args ? `: ${j.args}` : ""}`)),
          h("div", { class: "help" }, [j.id, st, dur, j.promoted ? "auto-backgrounded" : null].filter(Boolean).join(" · ")),
          j.error ? h("div", { class: "help alarm-note" }, j.error) : null,
          j.outputFile ? h("div", { class: "help" }, `Output: ${j.outputFile}`) : null);
      })));
  }

  function fmtDurationMs(ms) {
    const secs = Math.max(0, ms / 1000);
    if (secs < 60) return `${secs < 10 ? secs.toFixed(1) : Math.round(secs)}s`;
    const mins = Math.floor(secs / 60);
    const rem = Math.round(secs % 60);
    if (mins < 60) return rem ? `${mins}m ${rem}s` : `${mins}m`;
    return `${Math.floor(mins / 60)}h ${mins % 60}m`;
  }

  function alarmRow(s, a) {
    const at = (t) => new Date(t * 1000).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
    const state = a.state === "on" ? (a.next_at ? `next at ${at(a.next_at)}` : "on")
      : { off: "turned off", done: "sent", missed: "missed", refused: "turned off" }[a.state] || a.state;
    const sched = !a.recurring ? `once, ${fmtMinutes(a.every)} after it was set`
      : a.max_fires ? `every ${fmtMinutes(a.every)}, ${a.max_fires}×`
      : `every ${fmtMinutes(a.every)}`;
    const sent = a.fired ? `sent ${a.max_fires ? `${a.fired}/${a.max_fires}` : a.fired}×${a.last_at ? `, last at ${at(a.last_at)}` : ""}` : null;
    return h("li", { class: `alarm ${a.state}` },
      h("div", { class: "alarm-text" }, icon("alarm"), h("span", {}, a.text)),
      h("div", { class: "help" }, [sched, state, sent].filter(Boolean).join(" · ")),
      a.note ? h("div", { class: "help alarm-note" }, a.note) : null,
      a.state === "on" ? h("button", { class: "small", onclick: async (ev) => {
        ev.currentTarget.disabled = true;
        try { C.sessions.set(s.id, await api("DELETE", `api/code/sessions/${s.id}/alarms/${a.id}`)); renderSettings(); } catch (e) { fail(e); }
      } }, "Turn off") : null);
  }

  function fmtMinutes(secs) {
    const m = Math.round(secs / 60);
    return m >= 60 && m % 60 === 0 ? `${m / 60} h` : `${m} min`;
  }

  // Chat or terminal (setPane).
  function paneSeg(s) {
    if (phone.matches) {
      const target = C.pane === "chat" ? "terminal" : "chat";
      return h("div", { class: "pane-seg" }, h("button", {
        "aria-label": `Switch to ${target}`, onclick: () => setPane(target),
      }, target === "terminal" ? "Terminal" : "Chat"));
    }
    return h("div", { class: "seg usage-seg small pane-seg", role: "radiogroup", "aria-label": "Show the session as" },
      [["chat", "Chat"], ["terminal", "Terminal"]].map(([k, label]) => h("button", { "data-pane": k, role: "radio",
        class: C.pane === k ? "on" : "", "aria-checked": String(C.pane === k),
        title: k === "chat" ? `${agentOf(s)}'s conversation as a chat; what you send is pasted into ${agentOf(s)}` : `${agentOf(s)}'s own terminal`,
        onclick: () => setPane(k) }, label)));
  }

  function inputsChip(s) {
    const odd = s.unmatched_inputs || 0;
    return h("button", { class: `chip inputs${odd ? " warn" : ""}`, onclick: () => inputLog(s),
      title: odd ? `${odd} input${odd > 1 ? "s" : ""} reached ${agentOf(s)} that this app didn't send. Click to see them.` : `Everything this app sent to ${agentOf(s)}`,
      "aria-label": odd ? `Input log: ${odd} input${odd > 1 ? "s" : ""} this app didn't send` : "Input log" },
      icon("log"), h("span", { class: "lbl" }, "Input log"), odd ? h("span", { class: "warn-badge" }, icon("warn"), String(odd)) : null);
  }

  // ------------------------------------------------------------ a session, in the right column
  // Everything about a session but its conversation: the agent and its guard, the account, what
  // it works on, how it's set up. Shown where chats have their run settings (the tune button
  // in the top bar shows and hides it).
  function sessionPanel() {
    const s = S.view.kind === "code" && S.view.id ? C.sessions.get(S.view.id) : null;
    if (!s) return null;
    const pi = agentOf(s) === "pi";
    const acct = accountOf(s.account);
    const field = (text) => h("label", { class: "field" }, text);
    const chips = (...kids) => h("div", { class: "set-chips" }, kids);
    return [
      h("div", { class: "set-head" }, h("h2", {}, "Session"),
        iconButton("close", "Hide the session's details", () => toggleSettings(false))),
      h("p", { class: "set-sub" }, s.running ? `${agentOf(s)} is running.` : `Stopped. ${s.conversation ? "Resume carries on the conversation." : "Resume starts it again."}`),
      h("div", { class: "card" },
        field("Agent"),
        h("p", { class: "help", style: "margin:0 0 8px" }, pi ? "pi, with no guard: pi sends no telemetry, and reaches the provider you set up directly."
          : "agy, behind the guard: nothing with content leaves until agy's own check says telemetry is off."),
        pi ? null : chips(guardChip(s), h("button", { class: "chip", onclick: () => guardLog(s) }, icon("shield"), "What the guard let through")),
        field("Account"),
        chips(h("button", { class: "chip", title: pi ? `pi uses ${accountName(acct)}'s configuration (sign-ins, models, settings), shared with its other sessions. Click to change it (the session stops first).`
          : `agy signs in as ${accountName(acct)}${acct?.email && acct.label ? ` (${acct.email})` : ""}. Click to change the account (the session stops first).`,
          onclick: () => changeAccount(s) }, icon("person"), accountName(acct)),
          !pi && (s.colab_available || s.colab) ? h("button", { class: `chip${s.colab ? " on" : ""}`, onclick: () => toggleGoogle(s, "colab"),
            title: s.colab ? "Colab access is on: the session has the Colab-only credential. Click to switch it off (next start)."
              : "Colab access is off. Click to switch it on (next start)." }, s.colab ? "Colab: on" : "Colab: off") : null,
          pi ? googleChips(s) : null)),
      h("div", { class: "card" },
        field("Conversation"),
        h("label", { class: "check" },
          h("input", { type: "checkbox", checked: CodeChat.reasoningShown(), "aria-label": "Show reasoning in the conversation",
            onchange: (e) => { CodeChat.setReasoning(e.target.checked); renderSettings(); } }),
          h("span", {}, "Show reasoning as it comes in")),
        h("p", { class: "help", style: "margin:4px 0 0" }, "Show the model's thinking in the conversation, each block collapsible. Off: folded into the work lines.")),
      h("div", { class: "card" },
        field("Works on"),
        chips(
          s.project ? h("a", { class: "chip", href: `#project/${encodeURIComponent(s.project)}`, title: `Project ${s.project}: the session works in its folder, ${s.cwd}` }, icon("project"), s.project) : null,
          s.repos.map((r) => h("span", { class: "chip", title: `${r.name}: on ${r.branch}, from ${r.base}${s.project ? `, at ${s.project}/${r.name}/` : ""}` }, icon("branch"), `${r.name} · ${r.branch.split("/").slice(2).join("/") || r.branch}`)),
          h("button", { class: "chip", title: "Attach another repository from the project folder (it's mounted in the project folder; tell the agent)", onclick: () => attachRepo(s) }, icon("plus"), "Repository"))),
      h("div", { class: "card" },
        field("Jardin features"),
        chips(
          pi ? featureChip(s, "exa", "Exa search", C.overview?.exa_configured ? null : "no Exa API key (Settings › Code)") : null,
          pi ? featureChip(s, "sessions", "Connected sessions", null) : null,
          featureChip(s, "github", "GitHub", C.github?.connected ? null : "GitHub isn't connected (Settings › Code)"))),
      pi ? skillsCard(s, field) : null,
      alarmsCard(s, field),
      pi && s.sessions ? linksCard(s, field) : null,
      h("div", { class: "card" },
        field("Runs with"),
        h("ul", { class: "runs-list" }, declaredLines(s).map((l) => h("li", {}, icon(l.ic), h("span", {}, l.text)))),
        chips(inputsChip(s))),
      h("div", { class: "set-actions" }, h("button", { class: "small danger", onclick: () => deleteSession(s) }, icon("trash"), "Delete session")),
    ];
  }

  function guardChip(s) {
    const g = s.guard || {};
    let cls = "", text = "Guard", tip = "";
    if (g.violation) { cls = "bad"; text = "Stopped by the guard"; tip = g.violation; }
    else if (s.running && g.telemetry_ok) { cls = "good"; text = "Telemetry off"; tip = "agy's own check said telemetry is off; what you write may reach the model. Uploads and reporting are refused."; }
    else if (s.running) { cls = "warn"; text = "Checking telemetry"; tip = "Nothing with content leaves until agy's own check says telemetry is off."; }
    else { text = "Guard"; tip = "Every request from the session goes through the guard"; }
    return h("button", { class: `chip guard ${cls}`, title: tip, onclick: () => guardLog(s) }, icon("shield"), text);
  }

  // ------------------------------------------------------------ home and sign-in
  function page(...kids) {
    const view = h("div", { class: "page code-page" }, h("div", { class: "inner" }, ...kids));
    fill($("#view"), view);
    return view;
  }

  function agentProblem(kind) {
    if (kind === "pi") {
      const p = C.overview?.pi || {};
      if (!p.path) return "pi isn't installed here: run the server with nix run .#server.";
      if (!p.sandbox) return "jardin-pi-sandbox is missing: run the server with nix run .#server.";
      return null;
    }
    return agyProblem();
  }

  function agyProblem() {
    const a = C.overview?.agy || {};
    if (!a.path) return "agy isn't installed here: run the server with nix run .#server.";
    if (!a.verified) return `This agy isn't the build the telemetry guard was checked against (sha256 ${String(a.sha256).slice(0, 12)}…), so no session starts.`;
    if (!a.sandbox) return "jardin-agy-sandbox is missing: run the server with nix run .#server.";
    return null;
  }

  // ------------------------------------------------------------ agy accounts (Settings › Accounts)
  // Each account is one agy sign-in; a session starts from a copy of one, and a stopped session
  // can change to another.
  function accountsPanel() {
    const panel = h("section", { id: "code-accounts", class: "card" }, h("div", { class: "skeleton", style: "width:60%" }));
    (async () => {
      try { if (!C.overview) await load(); } catch (e) { return fail(e); }
      const accts = accountsOf("agy");
      const folder = h("input", { type: "text", placeholder: "~/project (a folder you ran agy-sandboxed in)", value: store("code:signinFrom") || "", style: "flex:1;min-width:220px" });
      const label = h("input", { type: "text", placeholder: "Optional name: Work, Personal…", style: "width:14em" });
      const copy = async (into) => {
        try {
          store("code:signinFrom", folder.value.trim());
          const r = await api("POST", "api/code/accounts/import", { folder: folder.value.trim(), account: into || null, label: label.value.trim() });
          toast(`Sign-in copied${r.email ? `: ${r.email}` : ""}`);
          await load();
          showPrefsTab("accounts");
        } catch (e) { fail(e); }
      };
      const act = async (method, path, body, done) => {
        try { await api(method, path, body); if (done) toast(done); await load(); showPrefsTab("accounts"); } catch (e) { fail(e); }
      };
      const rename = async (a) => {
        const inp = h("input", { type: "text", value: a.label || "", placeholder: a.email || "" });
        const colab = h("input", { type: "text", value: a.colab_credentials || "", placeholder: "Settings › Code's Colab credential" });
        modal(`agy account: ${accountName(a)}`, [
          h("label", { class: "field" }, "Name"), inp,
          h("label", { class: "field" }, "Colab credential (optional)"), colab,
          h("p", { class: "help" }, "For this account's sessions with Colab access: its own Colab-only credential file (agy-example-flake's colab-login). Empty: the one in Settings › Code."),
        ], (close) => [h("button", { onclick: close }, "Cancel"), h("button", { class: "primary", onclick: async () => {
          close();
          act("PATCH", `api/code/accounts/${a.id}`, { label: inp.value, colab_credentials: colab.value }, "Saved");
        } }, "Save")]);
      };
      fill(panel,
        h("h3", { style: "margin-top:0" }, "Code: agy accounts"),
        h("p", { class: "help" }, "Each account is an agy sign-in. A new session starts as the default account (or the one you pick), with a copy of its sign-in; a stopped session can change to another account (the chip with its name at the top of the session), keeping its conversation and files."),
        accts.length ? h("table", { class: "list accounts-table" },
          h("thead", {}, h("tr", {}, h("th", {}, "Account"), h("th", {}, "Sessions"), h("th", {}, "Signed in"), h("th", {}, ""))),
          h("tbody", {}, accts.map((a) => h("tr", {},
            h("td", {}, h("b", {}, accountName(a)), a.default ? h("span", { class: "tag", style: "margin-left:6px" }, "default") : null,
              a.label && a.email ? h("div", { class: "help" }, a.email) : null,
              !a.present ? h("div", { class: "help", style: "color:var(--warn)" }, a.signing_in ? "Signing in now…" : "Not signed in") : null,
              a.present && a.telemetry === "on" ? h("div", { class: "help", style: "color:var(--warn)" }, "Telemetry is on: its sessions stop. ",
                h("button", { class: "link", onclick: () => { closeModal?.(); location.hash = `#signin/${a.id}`; } }, "Switch it off")) : null),
            h("td", {}, a.sessions || "—"),
            h("td", {}, a.at ? since(a.at) : "—"),
            h("td", { class: "row-actions" },
              a.present && !a.default ? h("button", { class: "small", title: "New sessions start as this account", onclick: () => act("PATCH", `api/code/accounts/${a.id}`, { default: true }, `New sessions start as ${accountName(a)}`) }, "Make default") : null,
              h("button", { class: "small", onclick: () => rename(a) }, "Edit"),
              h("button", { class: "small", title: "agy for this account, in a terminal: sign in again, or switch telemetry off in /config", onclick: () => { closeModal?.(); location.hash = `#signin/${a.id}`; } }, "Terminal"),
              h("button", { class: "small", title: "Copy the sign-in from the folder below (Add an account) into this account", onclick: () => copy(a.id) }, "Copy sign-in into it"),
              h("button", { class: "small danger", onclick: async () => {
                if (!await confirmDialog(`Remove ${accountName(a)}?`, `Its sign-in is deleted here. ${a.sessions ? `The ${a.sessions} session${a.sessions > 1 ? "s" : ""} that started from it keep their own copy and still run; change them to another account to sign them in as someone else.` : ""}`, "Remove", true)) return;
                act("DELETE", `api/code/accounts/${a.id}`, null, "Removed");
              } }, "Remove")))))) : h("p", { class: "help" }, "No agy account yet: sign in once, and every session gets a copy."),
        h("h4", {}, "Add an account"),
        h("div", { class: "row", style: "gap:8px;flex-wrap:wrap;margin-top:6px" },
          folder, label,
          h("button", { class: "small", onclick: () => copy(null) }, "Copy sign-in from there"),
          h("button", { class: "small", onclick: () => { closeModal?.(); location.hash = "#signin/new"; } }, "Sign in in a terminal…")),
        h("p", { class: "help" }, "A folder's sign-in goes into the account already signed in as the same email, or a new account."),
        piAccounts(act),
        googlePanel());
    })();
    return panel;
  }

  // "11434, 8000" → [11434, 8000]: whole numbers 1 to 65535, each once, in the order given.
  function parsePorts(text) {
    const ports = [];
    for (const part of text.split(",").map((x) => x.trim()).filter(Boolean)) {
      const n = /^\d{1,5}$/.test(part) ? Number(part) : NaN;
      if (!(n >= 1 && n <= 65535)) return { error: `“${part}” isn't a port: use whole numbers from 1 to 65535, separated by commas.` };
      if (!ports.includes(n)) ports.push(n);
    }
    return { ports };
  }

  // pi accounts: each is a pi configuration (its state folder: sign-ins in auth.json, your own
  // endpoints in models.json, settings, MCP servers, extensions), shared by its sessions.
  function piAccounts(act) {
    const accts = accountsOf("pi");
    const folder = h("input", { type: "text", placeholder: "~/project (a folder you ran pi-sandboxed in: its .pi/agent)", value: store("code:piFrom") || "", style: "flex:1;min-width:220px" });
    const label = h("input", { type: "text", placeholder: "Optional name: Anthropic, Local models…", style: "width:14em" });
    const copy = async (into) => {
      try {
        store("code:piFrom", folder.value.trim());
        const r = await api("POST", "api/code/accounts/import", { folder: folder.value.trim(), account: into || null, label: label.value.trim(), kind: "pi" });
        toast(`Configuration copied${r.providers?.length ? `: ${r.providers.join(", ")}` : ""}`);
        await load();
        showPrefsTab("accounts");
      } catch (e) { fail(e); }
    };
    const edit = (a) => {
      const inp = h("input", { type: "text", value: a.label || "", placeholder: accountName(a) });
      const was = (a.local_ports || []).join(", ");
      const ports = h("input", { type: "text", value: was, placeholder: "11434, 8000", inputmode: "numeric", autocomplete: "off", spellcheck: "false",
        "aria-describedby": `ports-help-${a.id}` });
      const err = h("div", { class: "help", style: "color:var(--bad)", role: "alert" });
      ports.addEventListener("input", () => { err.textContent = ""; });
      modal(`pi account: ${accountName(a)}`, [h("label", { class: "field" }, "Name"), inp,
        h("label", { class: "field" }, "Ports on this computer its sessions may reach (local model servers)"),
        h("div", { class: "ports-field" }, ports),
        h("p", { class: "help", id: `ports-help-${a.id}` }, "Comma-separated, 1 to 65535: Ollama is 11434, for one. Empty: none. Its sessions reach them from their next start."),
        err,
        h("p", { class: "help mono" }, a.folder)],
      (close) => [h("button", { onclick: close }, "Cancel"), h("button", { class: "primary", onclick: async () => {
        const parsed = parsePorts(ports.value);
        if (parsed.error) { err.textContent = parsed.error; ports.focus(); return; }
        close();
        if (inp.value !== (a.label || "")) await act("PATCH", `api/code/accounts/${a.id}`, { label: inp.value }, parsed.ports.join(", ") === was ? "Saved" : null);
        if (parsed.ports.join(", ") !== was) act("PATCH", `api/code/accounts/${a.id}`, { local_ports: parsed.ports }, "Saved");
      } }, "Save")]);
    };
    const problem = agentProblem("pi");
    return h("div", {},
      h("h3", {}, "Code: pi accounts"),
      h("p", { class: "help" }, "Each is a pi configuration: the providers you signed in to (/login: a subscription or an API key), your own endpoints (models.json), the default model and settings, MCP servers. Unlike agy's, its sessions don't get a copy: they all use the account's own folder, so a sign-in, a refreshed token or a setting changed in one session is there for all of them, and for the next."),
      problem ? h("div", { class: "notice bad" }, problem) : null,
      accts.length ? h("table", { class: "list accounts-table" },
        h("thead", {}, h("tr", {}, h("th", {}, "Account"), h("th", {}, "Model"), h("th", {}, "Sessions"), h("th", {}, "Changed"), h("th", {}, ""))),
        h("tbody", {}, accts.map((a) => h("tr", {},
          h("td", {}, h("b", {}, accountName(a)), a.default ? h("span", { class: "tag", style: "margin-left:6px" }, "default") : null,
            a.label && a.providers?.length ? h("div", { class: "help" }, a.providers.join(", ")) : null,
            (a.local_ports || []).length ? h("div", { class: "help" }, "Reaches ports here: ", h("span", { class: "mono" }, a.local_ports.join(", "))) : null,
            !a.present ? h("div", { class: "help", style: "color:var(--warn)" }, a.signing_in ? "Setting up now…" : "No provider yet: open its terminal and /login") : null),
          h("td", { class: "mono" }, a.model || "—"),
          h("td", {}, a.sessions || "—"),
          h("td", {}, a.at ? since(a.at) : "—"),
          h("td", { class: "row-actions" },
            a.present && !a.default ? h("button", { class: "small", title: "New pi sessions use this account", onclick: () => act("PATCH", `api/code/accounts/${a.id}`, { default: true }, `New pi sessions use ${accountName(a)}`) }, "Make default") : null,
            h("button", { class: "small", onclick: () => edit(a) }, "Edit"),
            h("button", { class: "small", title: "pi with this configuration, in a terminal: /login, /model (Ctrl+S saves the default), /settings", onclick: () => { closeModal?.(); location.hash = `#signin/${a.id}`; } }, "Terminal"),
            h("button", { class: "small", title: "Replace this configuration with the one in the folder below", onclick: () => copy(a.id) }, "Copy configuration into it"),
            h("button", { class: "small danger", onclick: async () => {
              if (!await confirmDialog(`Remove ${accountName(a)}?`, `Its configuration (sign-ins, models, settings) is deleted here.${a.sessions ? ` Its ${a.sessions} session${a.sessions > 1 ? "s" : ""} need another pi account to run again; their conversations stay.` : ""}`, "Remove", true)) return;
              act("DELETE", `api/code/accounts/${a.id}`, null, "Removed");
            } }, "Remove")))))) : h("p", { class: "help" }, "No pi account yet: set one up once, and every pi session uses it."),
      h("h4", {}, "Add a pi account"),
      h("div", { class: "row", style: "gap:8px;flex-wrap:wrap;margin-top:6px" },
        folder, label,
        h("button", { class: "small", onclick: () => copy(null) }, "Copy configuration from there"),
        h("button", { class: "small", disabled: !!problem || null, onclick: () => { closeModal?.(); location.hash = "#signin/new-pi"; } }, "Set up in a terminal…")),
      h("p", { class: "help" }, "From a folder: its .pi/agent (pi-sandboxed keeps it in the project), or pi's own folder (~/.pi/agent). Everything but its conversations is copied, sign-ins included."));
  }

  // ------------------------------------------------------------ Google (Settings › Accounts)
  // Google sign-ins the server keeps (an rclone Drive token, a Colab credential), for pi sessions'
  // Drive tools and Colab MCP. You give a sign-in here once; the server checks it with Google and
  // never shows it again. Sessions only ever get short-lived access tokens.
  const DRIVE_ACCESS = { full: "every file: read, change, delete", "app-files": "only files it made or opened",
    "read-only": "read only", metadata: "names and folders only" };

  function allows(c) {
    const out = [];
    if (c.services.includes("drive")) out.push(`Drive (${DRIVE_ACCESS[c.drive_access] || c.drive_access})`);
    if (c.services.includes("colab")) out.push("Colab");
    return out.join(", ") || "nothing Jardin uses";
  }

  // A sign-in's fields, for connecting one or giving one a new token: never prefilled, cleared
  // once sent, kept nowhere else.
  function signinFields(required) {
    const token = h("textarea", { rows: 4, autocomplete: "off", spellcheck: "false", "aria-label": "Token",
      placeholder: '{"access_token": "…", "refresh_token": "1//…", …}   or   [remote] … token = {…}   or   1//…' });
    const clientId = h("input", { type: "text", autocomplete: "off", spellcheck: "false", placeholder: "….apps.googleusercontent.com" });
    const clientSecret = h("input", { type: "password", autocomplete: "new-password", spellcheck: "false" });
    const nodes = [
      h("label", { class: "field" }, required ? "Token" : "New token (optional)"), token,
      h("p", { class: "help" }, "For Drive: what ", h("span", { class: "mono" }, 'rclone authorize "drive"'),
        " prints (on any computer with a browser), or a remote as ", h("span", { class: "mono" }, "rclone config show <remote>"),
        " prints it. For Colab: the credential agy-example-flake's colab-login made. A refresh token on its own works too."),
      h("details", {}, h("summary", { class: "help" }, "OAuth client: only when the token was made with a client of your own"),
        h("p", { class: "help" }, "A token works only with the client it was made for. Left empty: the client in what you pasted, else rclone's own (as rclone uses when a remote has no client_id)."),
        h("label", { class: "field" }, "Client ID"), clientId,
        h("label", { class: "field" }, "Client secret"), clientSecret),
    ];
    const value = () => ({ token: token.value, client_id: clientId.value.trim() || null, client_secret: clientSecret.value || null });
    const clear = () => { token.value = ""; clientId.value = ""; clientSecret.value = ""; };
    return { nodes, value, clear, token };
  }

  async function showAccessToken(c) {
    let t;
    try { t = await api("POST", `api/google/credentials/${c.id}/token`); } catch (e) { return fail(e); }
    const field = h("input", { type: "text", class: "google-token", readonly: true, value: t.access_token, autocomplete: "off", spellcheck: "false", "aria-label": "Access token" });
    const scopes = (t.scope || "").split(" ").filter(Boolean).map((s) => s.replace("https://www.googleapis.com/auth/", ""));
    modal(`Access token: ${c.label}`, [
      h("p", { class: "help", style: "margin-top:0" }, `A Bearer token for Google's APIs, until ${new Date(t.expires_at * 1000).toLocaleTimeString()} `,
        `(${Math.max(0, Math.round(t.expires_in / 60))} min), for ${scopes.join(", ") || "the sign-in's scopes"}.`),
      field,
      h("p", { class: "help" }, "Whoever has it can use it until then, as far as the sign-in allows. The sign-in itself stays with Jardin."),
    ], (close) => [
      h("button", { onclick: async () => { await copyText(t.access_token); toast("Copied"); } }, "Copy"),
      h("button", { class: "primary", onclick: () => { field.value = ""; t = null; close(); } }, "Close"),
    ]);
  }

  function editSignin(c) {
    const name = h("input", { type: "text", value: c.label, maxlength: 80 });
    const f = signinFields(false);
    modal(`Google sign-in: ${c.label}`, [
      h("label", { class: "field" }, "Name"), name,
      ...f.nodes,
      h("p", { class: "help" }, "A new token replaces this one once Google accepts it; the sessions that use this sign-in use the new one from their next token."),
    ], (close) => [h("button", { onclick: () => { f.clear(); close(); } }, "Cancel"), h("button", { class: "primary", onclick: async (ev) => {
      ev.target.disabled = true;
      try {
        const v = f.value();
        const body = { label: name.value };
        if (v.token.trim()) Object.assign(body, v);
        else if (v.client_id) Object.assign(body, { client_id: v.client_id, client_secret: v.client_secret });
        await api("PATCH", `api/google/credentials/${c.id}`, body);
        f.clear();
        close();
        toast("Saved");
      } catch (e) { ev.target.disabled = false; fail(e); }
    } }, "Save")]);
  }

  function googlePanel() {
    const g = C.google;
    const head = [h("h3", {}, "Code: Google Drive and Colab for pi"),
      h("p", { class: "help" }, "Connect a Google sign-in here, and pi sessions you switch them on for get Google Drive (Jardin's tools) and Colab (Google's MCP server). ",
        "Jardin keeps the sign-in on this computer and never shows it again. A session gets only short-lived access tokens (an hour each), from a socket of its own while it runs, for what you switched on for it.")];
    if (!g) return h("div", { id: "code-google" }, head, h("p", { class: "help" }, "This server doesn't offer it."));
    const creds = g.credentials || [];
    const save = async (body, done) => {
      try { C.google = await api("PUT", "api/google/use", body); if (done) toast(done); showPrefsTab("accounts"); } catch (e) { fail(e); }
    };
    const useRow = (key, name) => {
      const fits = creds.filter((c) => c.services.includes(key));
      const sel = h("select", { "aria-label": `${name} uses`, onchange: () => save({ [key]: sel.value || null }, `${name}: ${sel.value ? "sign-in chosen" : "off"}`) },
        h("option", { value: "" }, fits.length ? "None: off" : `No sign-in allows ${name}`),
        fits.map((c) => h("option", { value: c.id, selected: g.use[key] === c.id || null }, c.label + (c.status === "ok" ? "" : " (needs reconnecting)"))));
      const pref = `pi_${key}`;
      const on = h("input", { type: "checkbox", checked: g.use[pref], "aria-label": `${name} on for new pi sessions`,
        onchange: () => save({ [pref]: on.checked }, on.checked ? `New pi sessions start with ${name} on` : `New pi sessions start with ${name} off`) });
      return [h("b", {}, name), sel, h("label", { class: "check", title: "Each session can still switch it on or off" }, on, h("span", {}, "On for new pi sessions"))];
    };
    const name = h("input", { type: "text", placeholder: "Optional name: Work Drive, Colab…", maxlength: 80 });
    const f = signinFields(true);
    const connect = async (ev) => {
      ev.target.disabled = true;
      try {
        const c = await api("POST", "api/google/credentials", { label: name.value, ...f.value() });
        f.clear();
        name.value = "";
        toast(`Connected ${c.label}: ${allows(c)}`, { ms: 5000 });
      } catch (e) { fail(e); } finally { ev.target.disabled = false; }
    };
    return h("div", { id: "code-google" }, head,
      creds.length ? h("table", { class: "list accounts-table" },
        h("thead", {}, h("tr", {}, h("th", {}, "Sign-in"), h("th", {}, "Allows"), h("th", {}, "Last used"), h("th", {}, ""))),
        h("tbody", {}, creds.map((c) => h("tr", {},
          h("td", {}, h("b", {}, c.label), c.email && c.email !== c.label ? h("div", { class: "help" }, c.email) : null,
            h("div", { class: "help" }, c.client === "rclone" ? "rclone's OAuth client" : "its own OAuth client"),
            c.status !== "ok" ? h("div", { class: "help", style: "color:var(--warn)" }, c.detail || "Google no longer accepts it: give it a new token (Edit)") : null),
          h("td", {}, allows(c)),
          h("td", {}, c.used_at ? since(c.used_at) : "—"),
          h("td", { class: "row-actions" },
            h("button", { class: "small", title: "An access token for you, to use elsewhere (an hour)", onclick: () => showAccessToken(c) }, "Access token"),
            h("button", { class: "small", title: "Ask Google again now", onclick: async () => {
              try { await api("POST", `api/google/credentials/${c.id}/check`); toast("Google accepts it"); } catch (e) { fail(e); }
            } }, "Check"),
            h("button", { class: "small", onclick: () => editSignin(c) }, "Edit"),
            h("button", { class: "small danger", onclick: async () => {
              if (!await confirmDialog(`Remove ${c.label}?`, "Jardin forgets it: sessions that use it get no more access tokens (one already handed out works until it expires, an hour at most). It isn't revoked at Google, so rclone, or wherever it came from, keeps working.", "Remove", true)) return;
              try { await api("DELETE", `api/google/credentials/${c.id}`); toast("Removed"); } catch (e) { fail(e); }
            } }, "Remove")))))) : h("p", { class: "help" }, "No Google sign-in yet."),
      h("h4", {}, "pi sessions use"),
      h("div", { class: "google-use" }, useRow("drive", "Google Drive"), useRow("colab", "Colab")),
      g.use.drive && g.services?.drive?.access === "full" ? h("p", { class: "help" }, "Drive's sign-in reaches every file in that Drive. For less, connect an rclone remote made with scope drive.readonly (its sessions get only the tools that read) or drive.file.") : null,
      h("h4", {}, "Connect a sign-in"),
      h("div", { class: "google-add" },
        h("label", { class: "field" }, "Name"), name,
        ...f.nodes,
        h("div", { class: "row", style: "gap:8px;margin-top:8px" }, h("button", { class: "small primary", onclick: connect }, "Connect")),
        h("p", { class: "help" }, "Jardin asks Google once with it before keeping it, and shows what it allows. Removing it here doesn't revoke it at Google.")));
  }

  // Closes the dialog on top (the new-session one) when a link there goes to a page.
  const closeModalTop = () => $("#modal-root")?.lastElementChild?.remove();
  // Closes Settings when a button there goes to a page (the sign-in terminal).
  const closeModal = () => $(".modal.prefs > .row:last-child button.primary")?.click();

  function accountsCard() {
    const accts = accountsOf("agy");
    const def = accountOf(C.overview?.default_account);
    const pis = accountsOf("pi");
    const defPi = accountOf(C.overview?.default_account_pi);
    return h("div", { class: "card" },
      h("label", { class: "field" }, "Accounts"),
      h("p", { class: "help" }, pis.length ? `pi: ${pis.length} account${pis.length > 1 ? "s" : ""}${defPi ? `; new pi sessions use ${accountName(defPi)}` : "; none set up yet"}.`
        : "pi: no account yet. Copy the configuration from a folder you ran pi-sandboxed in, or set one up in a terminal (Accounts…)."),
      accts.length ? h("p", { class: "help" }, `agy: ${accts.length} account${accts.length > 1 ? "s" : ""}`,
        def ? `; new sessions start as ${accountName(def)}` : "; none signed in yet", ". Each session signs in as one of them; change it on the session's page.")
        : h("p", { class: "help" }, "Sign in once: every session gets a copy. Bring the sign-in from a folder you already ran agy-sandboxed in, or sign in here in a terminal."),
      h("div", { class: "row", style: "gap:8px;flex-wrap:wrap;margin-top:8px" },
        h("button", { class: "small", onclick: () => openPrefs("accounts") }, "Accounts…"),
        h("button", { class: "small", onclick: () => { location.hash = "#signin/new"; } }, "Sign in in a terminal…")));
  }

  function viewHome() {
    const problem = agentProblem("agy") && agentProblem("pi") ? agentProblem("agy") : null;
    const projects = projectList();
    const loose = [...C.sessions.values()].filter((s) => !s.project).sort((a, b) => b.updated - a.updated);
    page(
      h("div", { class: "page-head" }, h("h1", {}, "Code"),
        h("button", { onclick: () => newProject() }, icon("plus"), "New project"),
        h("button", { class: "primary", disabled: !!problem || !signedIn() || !projects.length || null, title: projects.length ? null : "Make a project first",
          onclick: () => newSession() }, icon("plus"), "New session")),
      h("p", { class: "help" }, "Code is organized in projects. A project has a folder of its own that's kept (in the data folder, under projects/), and isn't a git repository: it holds the GitHub clones the project works on, and each session works in it with the session's own clone of each repository on a branch of its own. The agent pushes its branch to GitHub and opens a pull request there; files kept in the project folder outside the repositories stay for the project's next sessions."),
      problem ? h("div", { class: "notice bad" }, h("b", {}, "Can't run agy or pi. "), problem) : null,
      h("div", { class: "notice" }, h("b", {}, "agy: telemetry stays off. "),
        "Every request from an agy session goes through a guard: uploads and reporting never leave, and nothing you write leaves until agy's own check says telemetry is off for your account. A session stops if it isn't. ",
        h("b", {}, "pi"), " sends nothing of its own, so it has no guard: its sessions reach the provider you set up directly."),
      accountsCard(),
      !C.sessions.size ? h("div", { class: "empty-state" },
        h("p", {}, h("b", {}, "No code sessions yet. "), projects.length ? "Start one in a project: New session." : "Make a project first, then start a session in it.")) : null,
      h("h3", {}, "Projects"),
      projects.length ? h("table", { class: "list" },
        h("thead", {}, h("tr", {}, h("th", {}, "Project"), h("th", {}, "Repositories"), h("th", {}, "Sessions"), h("th", {}, "Updated"))),
        h("tbody", {}, projects.map((p) => h("tr", { onclick: () => { location.hash = `#project/${encodeURIComponent(p.name)}`; } },
          h("td", {}, h("b", {}, p.name), p.description ? h("div", { class: "help" }, p.description) : null),
          h("td", {}, p.repos.map((r) => r.name).join(", ") || "—"),
          h("td", {}, p.sessions ? `${p.sessions}${p.running ? ` (${p.running} running)` : ""}` : "—"),
          h("td", {}, since(p.updated))))))
        : h("div", { class: "notice" }, "No projects yet. Make one, with the repositories its sessions work on: ", h("button", { class: "small primary", onclick: () => newProject() }, "New project")),
      loose.length ? [h("h3", {}, "Sessions without a project"),
        h("p", { class: "help" }, "From before projects: each works in a workspace of its own, as it did."),
        sessionTable(loose)] : null);
  }

  function sessionTable(sessions) {
    return h("table", { class: "list", style: "margin-top:8px" },
      h("thead", {}, h("tr", {}, h("th", {}, "Session"), h("th", {}, "Repositories"), h("th", {}, "Agent"), h("th", {}, "State"), h("th", {}, "Last active"))),
      h("tbody", {}, sessions.map((s) => h("tr", { onclick: () => { location.hash = `#code/${s.id}`; } },
        h("td", {}, s.title), h("td", {}, s.repos.map((r) => r.name).join(", ") || "—"),
        h("td", {}, `${agentOf(s)} · ${accountName(accountOf(s.account))}`),
        h("td", {}, h("span", { class: `code-dot ${sessionState(s)}` }), " ", STATE_TEXT[sessionState(s)] || sessionState(s)),
        h("td", {}, since(s.last_active || s.updated))))));
  }

  // The sign-in terminal: agy in the sandbox, to sign in a new account, or one again, and to
  // switch its telemetry off (a new account has it on): its guard doesn't stop agy for that, and
  // nothing with what you write leaves until it's off.
  function telemetryNotice(g, a) {
    const state = g?.telemetry_ok ? "off" : g?.telemetry_on ? "on" : g ? null : a?.telemetry || null;
    if (state === "off") return h("div", { class: "notice good" }, h("b", {}, "Telemetry is off for this account. "), "Its sessions can run. Press Done.");
    if (state === "on") return h("div", { class: "notice warn" }, h("b", {}, "Telemetry is on for this account "), "(agy's default). Switch it off here: type ",
      h("code", {}, "/config"), " in agy, select Enable Telemetry, and turn it off. This terminal isn't stopped for it, nothing you write leaves until it's off, and it can't be switched on. Sessions of this account stop until it's off.");
    return h("div", { class: "notice" }, h("b", {}, "Telemetry: not checked yet. "), "agy checks it once it's signed in. A new account has it on: then switch it off here, in ", h("code", {}, "/config"), ".");
  }

  function viewSignin(aid) {
    const newPi = aid === "new-pi";
    if (newPi) aid = null;
    const a = aid ? accountOf(aid) : null;
    if (newPi || kindOf(a) === "pi" && a) return viewPiSetup(aid, a);
    const problem = agyProblem();
    C.signinGuard = null;
    const view = page(
      h("p", { class: "help" }, `agy runs here in the same sandbox as a session, so it can save a sign-in for the sessions to copy${a ? `: ${accountName(a)}'s, again` : ", as a new account"}. Choose Google OAuth, open the link it shows in your browser, sign in with the Google account you want, and paste the code back. Then switch telemetry off if it's on (below), and press Done.`),
      h("div", { id: "signin-telemetry" }, telemetryNotice(null, a)),
      problem ? h("div", { class: "notice bad" }, problem) : null,
      aid && !a ? h("div", { class: "notice warn" }, "No such account (any more).") : null,
      h("div", { class: "row", style: "gap:8px;margin:8px 0" },
        h("button", { class: "small primary", disabled: !!problem || (aid && !a) || null, onclick: async () => {
          const size = termSize($(".term-box"));
          try {
            const r = await api("POST", "api/code/signin/start", { account: aid || null, ...size });
            C.signin = r.account;
            mountTerminal("account");
          } catch (e) { fail(e); }
        } }, "Start agy for the sign-in"),
        h("button", { class: "small", onclick: async () => {
          try {
            const r = await api("POST", "api/code/signin/stop");
            closeTerminal();
            await load();
            toast(!r.account?.present ? "Not signed in: nothing saved"
              : r.account.telemetry === "on" ? `Signed in${r.account.email ? ` as ${r.account.email}` : ""}, but telemetry is still on: its sessions stop until you switch it off here`
              : `Signed in${r.account.email ? ` as ${r.account.email}` : ""}`, { ms: 6000, bad: r.account?.telemetry === "on" });
            location.hash = "#code";
          } catch (e) { fail(e); }
        } }, "Done")),
      h("div", { class: "term-box" }));
    view.classList.add("term-page");
    mountTerminal("account", true);
  }

  // pi's terminal for an account: pi in the same sandbox as a session, writing into the account's
  // own folder, so what you set up here is what its sessions use.
  function viewPiSetup(aid, a) {
    const problem = agentProblem("pi");
    const view = page(
      h("p", { class: "help" }, `pi runs here in the same sandbox as a session, in ${a ? `${accountName(a)}'s` : "a new account's"} own configuration folder: what you set up here is kept, and every session of the account uses it. `,
        h("code", {}, "/login"), " signs in to a provider (a subscription with OAuth, or an API key), ",
        h("code", {}, "/model"), " picks a model for the terminal (press ", h("code", {}, "Ctrl+S"), " on a model there to save it as the default too; Done also saves the model you picked), ",
        h("code", {}, "/settings"), " the rest. Your own endpoints (Ollama, vLLM, a proxy) go in models.json in that folder", a ? ": " : ".", a ? h("code", {}, a.folder) : null,
        ". pi has the network here, and no guard. Press Done when it's set up."),
      problem ? h("div", { class: "notice bad" }, problem) : null,
      aid && !a ? h("div", { class: "notice warn" }, "No such account (any more).") : null,
      h("div", { class: "row", style: "gap:8px;margin:8px 0" },
        h("button", { class: "small primary", disabled: !!problem || (aid && !a) || null, onclick: async () => {
          const size = termSize($(".term-box"));
          try {
            const r = await api("POST", "api/code/signin/start", { account: aid || null, kind: "pi", ...size });
            C.signin = r.account;
            mountTerminal("account");
          } catch (e) { fail(e); }
        } }, "Start pi"),
        h("button", { class: "small", onclick: async () => {
          try {
            const r = await api("POST", "api/code/signin/stop");
            closeTerminal();
            await load();
            toast(!r.account ? "Closed" : !r.account.present ? "No provider set up yet: open its terminal again and /login"
              : `Set up: ${r.account.providers.join(", ")}${r.account.model ? `, ${r.account.model}` : ""}`, { ms: 6000, bad: r.account && !r.account.present });
            location.hash = "#code";
          } catch (e) { fail(e); }
        } }, "Done")),
      h("div", { class: "term-box" }));
    view.classList.add("term-page");
    mountTerminal("account", true);
  }

  // ------------------------------------------------------------ projects
  function repoPicker(repos, chosen) {
    // repos: the GitHub clones in the project folder; chosen: [{name, base}] ticked to start with.
    const picked = new Map();
    const rows = h("div", { class: "repo-pick" }, repos.length ? repos.map((r) => {
      const was = (chosen || []).find((c) => c.name === r.name);
      const base = h("input", { type: "text", value: (was && was.base) || r.default, title: "The branch the session starts from (and its pull requests go into)", style: "width:9em" });
      const cb = h("input", { type: "checkbox", checked: was ? true : null, onchange: () => { cb.checked ? picked.set(r.name, base) : picked.delete(r.name); } });
      if (was) picked.set(r.name, base);
      return h("label", { class: "repo-row" }, cb, h("span", { class: "name" }, r.name), h("span", { class: "muted" }, r.slug ? `(${r.slug})` : "from"), base);
    }) : h("p", { class: "help" }, "No GitHub clones in the project folder yet: clone one on the project page."));
    rows.value = () => [...picked].map(([name, base]) => ({ name, base: base.value.trim() }));
    return rows;
  }

  async function newProject(after) {
    if (!C.overview) await load();
    const name = h("input", { type: "text", placeholder: "my-project", pattern: "[A-Za-z0-9][A-Za-z0-9._-]*" });
    const desc = h("input", { type: "text", placeholder: "Optional: what it is" });
    const roots = C.overview?.project_roots || [];
    const available = roots.filter((r) => r.available);
    const sel = roots.length > 1 ? h("select", { "aria-label": "Project folder location" }, roots.map((r) => h("option", { value: r.path, disabled: !r.available || null,
      selected: r === (available[0] || roots[0]) ? "selected" : null }, `${r.path}${r.default ? " (default)" : ""}${r.available ? "" : " — not available now"}`))) : null;
    modal("New project", [
      h("label", { class: "field" }, "Name"), name,
      h("label", { class: "field" }, "Description"), desc,
      ...(sel ? [h("label", { class: "field" }, "Project folder location"), sel] : []),
      sel ? h("p", { class: "help" }, "Where its folder is kept, on one of the configured disks. A location that isn't available now (its disk isn't mounted) can't be chosen.") : null,
      h("p", { class: "help" }, "Its folder isn't a git repository: the repository clones it works on are kept in it (clone them from GitHub on the project page), and each session gets its own clone of each on a branch of its own."),
    ], (close) => [h("button", { onclick: close }, "Cancel"), h("button", { class: "primary", onclick: async (ev) => {
      ev.target.disabled = true;
      try {
        const p = await api("POST", "api/code/projects", { name: name.value.trim(), description: desc.value, repos: [], root: sel ? sel.value : null });
        close();
        await load();
        if (after) after(p);
        else location.hash = `#project/${encodeURIComponent(p.name)}`;
      } catch (e) { ev.target.disabled = false; fail(e); }
    } }, "Create")]);
  }

  async function editProject(p) {
    let clones = [];
    try { clones = (await api("GET", `api/code/projects/${encodeURIComponent(p.name)}`)).clones || []; } catch (e) { return fail(e); }
    const desc = h("input", { type: "text", value: p.description || "" });
    const pick = repoPicker(clones, p.repos);
    modal(`Project ${p.name}`, [
      h("label", { class: "field" }, "Description"), desc,
      h("label", { class: "field" }, "Repositories for new sessions"), pick,
      h("p", { class: "help" }, "Sessions already made keep theirs; attach more on a session's page."),
    ], (close) => [h("button", { onclick: close }, "Cancel"), h("button", { class: "primary", onclick: async () => {
      try { await api("PATCH", `api/code/projects/${encodeURIComponent(p.name)}`, { description: desc.value, repos: pick.value() }); close(); await load(); rerender(); } catch (e) { fail(e); }
    } }, "Save")]);
  }

  function cloneProjectRepo(p) {
    const repo = h("input", { type: "text", placeholder: "owner/repo or https://github.com/owner/repo", autocomplete: "off", spellcheck: "false" });
    const name = h("input", { type: "text", placeholder: "Optional: folder name (default: the repository's)" });
    modal("Clone from GitHub", [
      h("label", { class: "field" }, "GitHub repository"), repo,
      h("label", { class: "field" }, "Folder name"), name,
      h("p", { class: "help" }, `It's cloned into the project folder (${p.path}) with the connected GitHub account, as an ordinary clone whose origin is GitHub. Sessions clone from it and push to GitHub.`),
    ], (close) => [h("button", { onclick: close }, "Cancel"), h("button", { class: "primary", onclick: async (ev) => {
      ev.target.disabled = true;
      try {
        const r = await api("POST", `api/code/projects/${encodeURIComponent(p.name)}/clone`, { repo: repo.value.trim(), name: name.value.trim() });
        close();
        toast(`Cloned ${r.slug} as ${r.name}`);
        await load();
        viewProject(p.name);
      } catch (e) { ev.target.disabled = false; fail(e); }
    } }, "Clone")]);
  }

  async function deleteProject(p) {
    if (p.sessions) return toast(`${p.name} has ${p.sessions} session${p.sessions > 1 ? "s" : ""}: delete them first`, { bad: true, ms: 5000 });
    const files = h("input", { type: "checkbox" });
    modal(`Delete ${p.name}?`, [
      h("p", {}, "The project goes. Its folder is kept, unless you tick this; a project made again with the same name takes it up as it is."),
      h("p", { class: "help mono" }, p.path),
      h("label", { class: "check" }, files, h("span", {}, "Also delete its folder and everything in it")),
    ], (close) => [h("button", { onclick: close }, "Cancel"), h("button", { class: "danger", onclick: async () => {
      try { await api("DELETE", `api/code/projects/${encodeURIComponent(p.name)}?files=${files.checked ? 1 : 0}`); close(); await load(); location.hash = "#code"; } catch (e) { fail(e); }
    } }, "Delete")]);
  }

  const PREVIEW_MAX = 5 * 1024 * 1024;
  function projectFileTree(p) {
    const fmt = (n) => (n == null ? "" : n >= 1 << 30 ? `${(n / (1 << 30)).toFixed(1)} GB` : n >= 1 << 20 ? `${(n / (1 << 20)).toFixed(1)} MB` : n >= 1024 ? `${Math.round(n / 1024)} KB` : `${n} B`);
    const base = `api/code/projects/${encodeURIComponent(p.name)}`;
    const file = (e, cls = "tree-file") => {
      if (e.link) return h("span", { class: `${cls} is-link`, title: "A link: not followed" }, icon("file"), h("span", { class: "tree-name" }, e.name), h("span", { class: "tree-meta" }, "link"));
      const tooBig = e.size != null && e.size > PREVIEW_MAX;
      const open = h("a", { class: cls,
        href: `${base}/${tooBig ? "download" : "file"}?path=${encodeURIComponent(e.path)}`,
        ...(tooBig ? { download: e.name } : { target: "_blank", rel: "noopener" }),
        title: tooBig ? `${e.name} is ${fmt(e.size)}; too large to preview. Click to download.` : `Open ${e.path} in a new tab`,
      }, icon(tooBig ? "download" : "file"), h("span", { class: "tree-name" }, e.name), h("span", { class: "tree-meta" }, e.dir ? "" : fmt(e.size)));
      return open;
    };
    const entries = (list) => list.length ? list.map(node) : [h("li", { class: "tree-note help" }, "Empty")];
    const node = (e) => {
      if (!e.dir || e.link) return h("li", { class: "tree-entry" }, file(e));
      const details = h("details", { class: "tree-dir" });
      const summary = h("summary", { class: "tree-summary" }, icon("folder"), h("span", { class: "tree-name" }, e.name));
      const kids = h("ul", { class: "tree-list tree-children" });
      let loaded = false, loading = false;
      const load = async () => {
        if (loaded || loading) return;
        loading = true;
        fill(kids, h("li", { class: "tree-note help" }, "Loading…"));
        try {
          const r = await api("GET", `${base}/files?path=${encodeURIComponent(e.path)}`);
          loaded = true;
          fill(kids, ...entries(r.entries || []));
          if (r.truncated) kids.append(h("li", { class: "tree-note help" }, "More files here than shown."));
        } catch (err) {
          fill(kids, h("li", { class: "tree-note help" }, `Couldn't read this folder: ${err.message || err}`));
        } finally { loading = false; }
      };
      details.append(summary, kids);
      details.addEventListener("toggle", () => { if (details.open) load(); });
      return h("li", { class: "tree-entry" }, details);
    };
    return h("div", { class: "file-tree" },
      h("ul", { class: "tree-list", role: "tree" }, ...entries(p.files || [])));
  }

  async function viewProject(name) {
    page(h("div", { class: "skeleton", style: "width:60%" }));
    let p;
    try { p = await api("GET", `api/code/projects/${encodeURIComponent(name)}`); } catch (e) {
      if (S.view.kind === "project" && S.view.id === name) page(h("div", { class: "notice bad" }, e.message, " ", h("button", { onclick: () => viewProject(name) }, "Retry")));
      return;
    }
    if (S.view.kind !== "project" || S.view.id !== name) return;
    const problem = agentProblem("agy") && agentProblem("pi") ? agentProblem("agy") : null;
    const sessions = [...C.sessions.values()].filter((s) => s.project === name).sort((a, b) => b.updated - a.updated);
    page(
      h("div", { class: "page-head" }, h("h1", {}, p.name),
        h("button", { class: "small", onclick: () => editProject(p) }, "Edit"),
        h("button", { class: "primary", disabled: !!problem || !signedIn() || null, onclick: () => newSession(p.name) }, icon("plus"), "New session")),
      p.description ? h("p", { class: "help" }, p.description) : null,
      p.available === false ? h("div", { class: "notice bad" }, h("b", {}, "The project folder isn't available now. "), "Is its disk mounted? Its sessions can't run until the folder is back: ", h("span", { class: "mono" }, p.path)) : null,
      h("div", { class: "card" },
        h("label", { class: "field" }, "Project folder"),
        h("div", { class: "row", style: "gap:8px;align-items:center;flex-wrap:wrap" },
          h("code", { class: "mono", style: "flex:1;word-break:break-all" }, p.path),
          h("button", { class: "small", onclick: () => { navigator.clipboard?.writeText(p.path).then(() => toast("Copied"), fail); } }, "Copy path")),
        h("p", { class: "help" }, "Kept between sessions, and not a git repository: the GitHub clones the project works on live here, and every session of the project works in the folder (the agent's working folder), with the session's own clone of each repository mounted inside it by its name. Put data, models and other big files here, outside the repositories; the agent is told not to commit them or make the folder a repository. Sessions of the project running at the same time share it.")),
      h("h3", {}, "GitHub clones in the folder"),
      p.clones?.length ? h("table", { class: "list" },
        h("thead", {}, h("tr", {}, h("th", {}, "Folder"), h("th", {}, "GitHub"), h("th", {}, "Branch"))),
        h("tbody", {}, p.clones.map((c) => h("tr", {},
          h("td", { class: "mono" }, c.name),
          h("td", {}, h("a", { href: `https://github.com/${c.slug}`, target: "_blank", rel: "noopener" }, c.slug)),
          h("td", { class: "mono" }, c.default)))))
        : h("p", { class: "help" }, "None yet."),
      h("div", { class: "row", style: "gap:8px;margin:6px 0 12px;align-items:center;flex-wrap:wrap" },
        h("button", { class: "small", disabled: !C.github?.connected || null, title: C.github?.connected ? null : "Connect GitHub first (Settings › Code)", onclick: () => cloneProjectRepo(p) }, icon("plus"), "Clone from GitHub"),
        h("span", { class: "help" }, C.github?.connected ? "Clones a repository into the project folder; sessions clone from there and push to GitHub."
          : "Connect GitHub in Settings › Code to clone repositories here.")),
      h("h3", {}, "Repositories for new sessions"),
      p.repos.length ? h("div", { class: "set-chips", style: "margin:2px 0 8px" }, p.repos.map((r) => h("span", { class: "chip", title: r.base ? `starts from ${r.base}` : "its default branch" }, icon("repo"), r.name, r.base ? ` · from ${r.base}` : "")))
        : h("p", { class: "help" }, "None: pick them for each session, or Edit."),
      h("h3", {}, `Sessions (${sessions.length})`),
      sessions.length ? sessionTable(sessions) : h("p", { class: "help" }, "None yet."),
      h("h3", {}, "In the project folder"),
      projectFileTree(p),
      h("p", { class: "help" }, "Folders open as you go; click a file to preview it in a new tab (files over 5 MB download instead). Files you or the agent keep here stay for the project's next sessions. A GEMINI.md here is read by its agy sessions as the project's notes, an AGENTS.md by its pi sessions."));
  }

  // ------------------------------------------------------------ new session
  async function newSession(projectName) {
    if (!C.overview) await load();
    if (!signedIn()) {
      location.hash = "#code";
      return toast(agentProblem("agy") && agentProblem("pi") ? agentProblem("agy") : "Sign in to agy, or set up pi, first (Settings › Accounts)", { bad: true, ms: 6000 });
    }
    if (!projectList().length) return newProject((p) => newSession(p.name));
    const projects = projectList();
    const current = projectName || (S.view.kind === "project" ? S.view.id : null) || store("code:lastProject") || projects[0].name;
    const proj = h("select", {}, projects.map((p) => h("option", { value: p.name, selected: p.name === current || null }, p.name)));
    const agents = ["agy", "pi"].filter(usable);
    const lastAgent = store("code:lastAgent");
    const agentSel = h("select", {}, agents.map((k) => h("option", { value: k, selected: k === lastAgent || null },
      k === "pi" ? "pi (any provider pi supports)" : "agy (Antigravity, behind the guard)")));
    let accts = [];
    const acct = h("select", {});
    const drawAccounts = () => {
      const k = agentSel.value;
      accts = accountsOf(k).filter((a) => a.present);
      const def = k === "pi" ? C.overview.default_account_pi : C.overview.default_account;
      fill(acct, ...accts.map((a) => h("option", { value: a.id, selected: a.id === def || null },
        accountName(a) + (a.label && a.email ? ` (${a.email})` : "") + (a.model ? ` · ${a.model}` : ""))));
    };
    const title = h("input", { type: "text", placeholder: "Optional: your first message names it otherwise" });
    const box = h("div");
    let pick = null, pickReady = Promise.resolve(), repoRequest = 0;
    const drawRepos = async () => {
      const pname = proj.value;
      const p = projects.find((x) => x.name === pname) || { repos: [] };
      fill(box, h("p", { class: "help" }, "Loading the project's repositories…"));
      pick = null;
      const request = ++repoRequest;
      let project;
      try {
        project = await api("GET", `api/code/projects/${encodeURIComponent(pname)}`);
        if (project.available === false) throw new Error("The project folder is unavailable");
      } catch (e) {
        if (request === repoRequest) fill(box, h("div", { class: "notice bad" }, e.message, " ",
          h("button", { onclick: () => { pickReady = drawRepos(); } }, "Retry")));
        return;
      }
      if (request !== repoRequest) return;
      pick = repoPicker(project.clones || [], project.repos || p.repos);
      fill(box, pick);
    };
    proj.addEventListener("change", () => { pickReady = drawRepos(); });
    pickReady = drawRepos();
    const colab = h("input", { type: "checkbox" });
    const colabNote = h("span", { class: "help", style: "margin-left:6px" });
    const telemetryNote = h("div", { class: "notice warn", style: "display:none;margin-top:6px" });
    const colabRow = h("label", { class: "check", style: "margin-top:12px" }, colab, h("span", {}, "Colab access"), colabNote);
    // pi: Google Drive (Jardin's tools) and Colab (Google's MCP), with access tokens from Jardin.
    const gs = C.google?.services || {};
    const gUse = C.google?.use || {};
    const gDrive = h("input", { type: "checkbox", checked: !!(gUse.pi_drive && gs.drive?.credential), disabled: !gs.drive?.credential || null });
    const gColab = h("input", { type: "checkbox", checked: !!(gUse.pi_colab && gs.colab?.credential), disabled: !gs.colab?.credential || null });
    const googleRow = h("div", { class: "google-services" },
      h("label", { class: "check" }, gDrive, h("span", {}, "Google Drive"),
        h("span", { class: "help", style: "margin-left:6px" }, gs.drive?.credential ? `Jardin's tools, ${DRIVE_ACCESS[gs.drive.access] || ""}` : "no sign-in for it")),
      h("label", { class: "check" }, gColab, h("span", {}, "Colab"),
        h("span", { class: "help", style: "margin-left:6px" }, gs.colab?.credential ? "Google's MCP server" : "no sign-in for it")),
      h("p", { class: "help", style: "margin:4px 0 0" }, "With short-lived access tokens from Jardin; the Google sign-ins stay with Jardin (Settings › Accounts › Google)."));
    // Jardin's other features for a pi session: Exa, connected sessions; and the skills it
    // starts with (Jardin's library, the same chats use).
    const gExa = h("input", { type: "checkbox", disabled: !C.overview.exa_configured });
    const gSess = h("input", { type: "checkbox", checked: true });
    const piFeaturesRow = h("div", { class: "google-services" },
      h("label", { class: "check" }, gExa, h("span", {}, "Exa web search"),
        h("span", { class: "help", style: "margin-left:6px" }, C.overview.exa_configured ? "Shares the Exa key with this session" : "no Exa API key yet (Settings › Code)")),
      h("label", { class: "check" }, gSess, h("span", {}, "Connected sessions"),
        h("span", { class: "help", style: "margin-left:6px" }, "message the sessions you connect it to")));
    const skillPicked = new Set();
    const skillsBlock = h("div", {},
      h("label", { class: "field" }, "Skills"),
      (S.skills || []).length ? h("div", { style: "max-height:150px;overflow:auto" }, (S.skills || []).map((k) => {
        const cb = h("input", { type: "checkbox", onchange: () => { cb.checked ? skillPicked.add(k.id) : skillPicked.delete(k.id); } });
        return h("label", { class: "check", style: "margin:2px 0" }, cb, h("span", {}, k.name, k.description ? h("span", { class: "help", style: "margin-left:6px" }, k.description) : null));
      })) : h("p", { class: "help" }, "No Jardin skills yet: add a SKILL.md in a chat's Skills card."),
      h("p", { class: "help", style: "margin:4px 0 0" }, "Jardin's skills, kept as a copy from when the session starts."));
    const gGithub = h("input", { type: "checkbox", disabled: !C.github?.connected });
    const ghRow = h("label", { class: "check", style: "margin-top:8px" }, gGithub, h("span", {}, "GitHub"),
      h("span", { class: "help", style: "margin-left:6px" }, C.github?.connected ? "Allows access to the connected account's GitHub token. Enable only for trusted sessions." : "not connected yet (Settings › Code)"));
    const colabState = () => {
      const a = accts.find((x) => x.id === acct.value);
      colabRow.style.display = agentSel.value === "pi" ? "none" : "";
      googleRow.style.display = agentSel.value === "pi" ? "" : "none";
      piFeaturesRow.style.display = agentSel.value === "pi" ? "" : "none";
      skillsBlock.style.display = agentSel.value === "pi" ? "" : "none";
      colab.disabled = !(a?.colab_available) || null;
      colabNote.textContent = a?.colab_available ? "the Colab-only credential, nothing else" : "no Colab credential (agy-example-flake's colab-login)";
      telemetryNote.style.display = a?.telemetry === "on" ? "" : "none";
      fill(telemetryNote, "Telemetry was on for this account when agy last checked, so the session would stop. ",
        h("button", { class: "link", onclick: () => { closeModalTop(); location.hash = `#signin/${a?.id}`; } }, "Switch it off first"));
    };
    acct.addEventListener("change", colabState);
    const acctLabel = h("label", { class: "field" });
    agentSel.addEventListener("change", () => { drawAccounts(); acctLabel.textContent = `${agentSel.value} account`; colabState(); });
    drawAccounts();
    acctLabel.textContent = `${agentSel.value} account`;
    colabState();
    modal("New code session", [
      h("label", { class: "field" }, "Project"), proj,
      h("label", { class: "field" }, "Agent"), agentSel,
      acctLabel, acct, telemetryNote,
      h("label", { class: "field" }, "Title"), title,
      h("label", { class: "field" }, "Repositories"), box,
      h("p", { class: "help" }, "Each is cloned from the project folder for the session on a branch of its own, with origin on GitHub, and mounted in the project folder by its name."),
      colabRow,
      googleRow,
      piFeaturesRow,
      ghRow,
      skillsBlock,
    ], (close) => [
      h("button", { onclick: close }, "Cancel"),
      h("button", { class: "primary", onclick: async (ev) => {
        ev.target.disabled = true;
        try {
          const pending = pickReady;
          await pending;
          if (pending !== pickReady || !pick) throw new Error("Wait for the selected project's repositories or retry loading them.");
          store("code:lastProject", proj.value);
          store("code:lastAgent", agentSel.value);
          const pi = agentSel.value === "pi";
          ev.target.textContent = "Starting…";
          const s = await api("POST", "api/code/sessions", {
            title: title.value, start: true, ...termSize(),
            colab: pi ? gColab.checked && !gColab.disabled : colab.checked && !colab.disabled,
            drive: pi && gDrive.checked && !gDrive.disabled,
            exa: pi && gExa.checked, sessions: pi && gSess.checked, github: gGithub.checked,
            skills: pi ? [...skillPicked] : [],
            project: proj.value, account: acct.value, agent: agentSel.value, repos: pick.value() });
          C.sessions.set(s.id, s);
          close();
          location.hash = `#code/${s.id}`;
        } catch (e) { ev.target.textContent = "Start"; ev.target.disabled = false; fail(e); }
      } }, "Start"),
    ]);
  }

  // A session's account: changed while it's stopped (it stops first, if you say so).
  async function changeAccount(s) {
    if (!C.overview) await load();
    const pi = agentOf(s) === "pi";
    const accts = accountsOf(agentOf(s)).filter((a) => a.present);
    if (accts.length < 2 && accts.some((a) => a.id === s.account)) {
      return toast(`There's no other ${agentOf(s)} account: add one in Settings › Accounts`, { ms: 5000 });
    }
    const sel = h("select", {}, accts.map((a) => h("option", { value: a.id, selected: a.id === s.account || null }, accountName(a) + (a.label && a.email ? ` (${a.email})` : ""))));
    modal(pi ? "The session uses the pi account" : "Sign the session in as", [
      sel,
      h("p", { class: "help" }, pi ? "pi uses that account's configuration (sign-ins, models, settings) from its next start. Its conversation and files stay; Resume carries on the conversation."
        : "Its sign-in is replaced by a copy of that account's. Its conversation, files and MCP servers stay; Resume carries on the conversation as the new account.",
        s.running ? " It's running: it stops first." : ""),
    ], (close) => [h("button", { onclick: close }, "Cancel"), h("button", { class: "primary", onclick: async (ev) => {
      ev.target.disabled = true;
      try {
        if (s.running) await api("POST", `api/code/sessions/${s.id}/stop`);
        const fresh = await api("PATCH", `api/code/sessions/${s.id}`, { account: sel.value });
        C.sessions.set(s.id, fresh);
        close();
        toast(`${pi ? "Uses" : "Signs in as"} ${accountName(accountOf(fresh.account))} from now on`);
        rerender();
      } catch (e) { ev.target.disabled = false; fail(e); }
    } }, "Change")]);
  }

  // ------------------------------------------------------------ a session
  function viewSession(sid) {
    const s = C.sessions.get(sid);
    if (!s) {
      fill($("#view"), h("div", { class: "page" },
        h("p", { class: "help" }, "No such session."),
        h("div", { class: "row", style: "gap:8px;flex-wrap:wrap" },
          h("button", { class: "small", onclick: () => load().then(() => rerender()).catch(fail) }, "Retry"),
          h("button", { class: "small", onclick: () => { location.hash = "#code"; } }, "Back to sessions"))));
      return;
    }
    const view = h("div", { class: "page code-page term-page" }, h("div", { class: "inner wide" },
      CodeChat.pane(sid, { send, request, showTerminal: () => setPane("terminal"), resume: () => startSession(C.sessions.get(sid) || s) }),
      h("div", { class: "term-box" }),
      h("div", { class: "term-keys", role: "group", "aria-label": "Keys" },
        [["Esc", "\x1b"], ["Tab", "\t"], ["⇧Tab", "\x1b[Z"], ["↑", "\x1b[A"], ["↓", "\x1b[B"], ["←", "\x1b[D"], ["→", "\x1b[C"], ["Ctrl+C", "\x03"], ["Enter", "\r"]]
          .map(([l, k]) => h("button", { class: "small", onclick: () => { send(k); C.term?.focus(); } }, l))),
      h("form", { class: "term-line", onsubmit: (e) => {
        e.preventDefault();
        const ta = e.target.querySelector("textarea");
        if (!ta.value || !C.term) return;
        C.term.paste(ta.value);
        setTimeout(() => send("\r"), 30);
        ta.value = "";
      } }, h("textarea", { rows: 1, placeholder: "Type, then Send" }), h("button", { class: "small primary" }, "Send"))));
    fill($("#view"), view);
    setPane(C.pane);
    if (s.running) { CodeChat.onState(s.screen || null, true, s); mountTerminal(sid); }
    else showStopped(s);
  }

  // Chat or terminal: the session WebSocket stays connected either way, while xterm.js and raw
  // PTY output are attached only when the terminal pane is active.
  function setPane(k) {
    C.pane = k;
    store("code:pane", k);
    const page = $(".term-page");
    if (!page) return;
    if (k === "terminal") CodeChat.hide();
    page.dataset.pane = k;
    if (phone.matches) renderTopbar();
    else for (const b of $$(".pane-seg button")) { const on = b.dataset.pane === k; b.classList.toggle("on", on); b.setAttribute("aria-checked", String(on)); }
    if (k === "terminal") {
      if (C.sid && C.sid !== "account") {
        ensureTermUi(C.sid, false);
        setPtyStreaming(true);
      }
      requestAnimationFrame(() => { try { C.fit?.fit(); } catch { /* hidden */ } sendSize(); if (!TOUCH) C.term?.focus(); });
    } else {
      if (C.sid && C.sid !== "account") setPtyStreaming(false);
      requestAnimationFrame(() => { CodeChat.restore(); if (!TOUCH) $(".cc-composer textarea")?.focus({ preventScroll: true }); });
    }
  }

  function showStopped(s) {
    const box = $(".term-box");
    if (!box) return;
    closeTerminal(true);
    CodeChat.onState(null, false, s);
    if (CodeChat.active() === s.id) CodeChat.loadStopped(s.id);
    const g = s.guard || {};
    fill(box, h("div", { class: "term-stopped" },
      h("b", {}, s.detail || "Stopped"),
      g.violation ? h("p", { class: "help" }, "The guard stopped it: ", g.violation, ".") : null,
      g.violation && /telemetry/.test(g.violation) ? h("div", { class: "notice warn", style: "text-align:left" },
        "A session is stopped as soon as telemetry is on, so switch it off in the account's own terminal, where it isn't: ",
        accountOf(s.account) ? h("button", { class: "small primary", onclick: () => { location.hash = `#signin/${s.account}`; } }, `Switch telemetry off for ${accountName(accountOf(s.account))}`)
          : "Settings › Accounts, Sign in again.", " Then Resume.") : null,
      s.conversation ? h("p", { class: "help" }, `Resume opens ${agentOf(s)} in the same conversation.`) : h("p", { class: "help" }, `Resume starts ${agentOf(s)} again in this workspace.`),
      h("button", { class: "primary", onclick: () => startSession(s) }, icon("play"), "Resume")));
  }

  async function startSession(s) {
    try {
      await api("POST", `api/code/sessions/${s.id}/start`, termSize($(".term-box")));
      const fresh = await api("GET", `api/code/sessions/${s.id}`);
      C.sessions.set(s.id, fresh);
      if (S.view.kind === "code" && S.view.id === s.id) { renderTopbar(); renderSettings(); fill($(".term-box")); mountTerminal(s.id); }
    } catch (e) { fail(e); }
  }

  async function stopSession(s) {
    try { await api("POST", `api/code/sessions/${s.id}/stop`); } catch (e) { fail(e); }
  }

  async function deleteSession(s) {
    const ok = await confirmDialog("Delete this session?", `“${s.title}”, its workspace and ${agentOf(s)}'s state for it (its conversations) are deleted. Branches already pushed to GitHub stay.`, "Delete", true);
    if (!ok) return;
    try { await api("DELETE", `api/code/sessions/${s.id}`); location.hash = "#code"; } catch (e) { fail(e); }
  }

  async function rename(s, el) {
    const input = h("input", { class: "title-edit", value: s.title });
    el.replaceWith(input);
    input.focus(); input.select();
    let done = false;
    const finish = async (save) => {
      if (done) return; done = true;
      if (save && input.value.trim() && input.value.trim() !== s.title) {
        try { C.sessions.set(s.id, await api("PATCH", `api/code/sessions/${s.id}`, { title: input.value.trim() })); } catch (e) { fail(e); }
      }
      renderTopbar(); renderSidebar();
    };
    input.addEventListener("keydown", (e) => { if (e.key === "Enter") finish(true); if (e.key === "Escape") finish(false); });
    input.addEventListener("blur", () => finish(true));
  }

  // ------------------------------------------------------------ connected sessions (pi)
  // Only you connect sessions; both agents can then message each other, while they run (a stopped
  // one gets its messages when it starts). A message reaches the other agent by itself.
  function linksCard(s, field) {
    const links = s.links || [];
    return h("div", { class: "card links-card" },
      field("Connected sessions"),
      links.length ? h("ul", { class: "links-list" }, links.map((l) => h("li", {},
        h("a", { href: `#code/${l.id}`, class: "link-name", title: `Session ${l.id}${l.project ? ` in ${l.project}` : ""}` },
          h("span", { class: `code-dot ${l.running ? "idle" : "stopped"}` }), l.title),
        h("span", { class: "help" }, [l.waiting_out ? `${l.waiting_out} waiting for it` : null, l.waiting_in ? `${l.waiting_in} waiting from it` : null,
          l.running ? null : "stopped"].filter(Boolean).join(" · ")),
        h("span", { class: "link-actions" },
          h("button", { class: "small", onclick: () => showMessages(s, l) }, "Messages"),
          h("button", { class: "small", onclick: () => disconnectSessions(s, l) }, "Disconnect")))))
        : h("p", { class: "help", style: "margin:0 0 8px" }, "Connect another pi session, and the two agents can message each other: a message reaches the other agent by itself, even while both run."),
      s.wake_paused ? h("div", { class: "notice warn", style: "margin:6px 0" }, "Messages from connected sessions no longer wake it: too many came since you last wrote to it. They still arrive, for its next turn; write to it, and they wake it again.") : null,
      h("div", { class: "set-chips" }, h("button", { class: "chip", onclick: () => connectSession(s) }, icon("plus"), "Connect…")));
  }

  async function connectSession(s) {
    const linked = new Set((s.links || []).map((l) => l.id));
    const others = [...C.sessions.values()].filter((x) => agentOf(x) === "pi" && x.sessions && x.id !== s.id && !linked.has(x.id))
      .sort((a, b) => Number(b.running) - Number(a.running) || b.updated - a.updated);
    if (!others.length) return toast("There's no other pi session to connect: start one first", { ms: 5000 });
    const sel = h("select", { "aria-label": "Session" }, others.map((x) => h("option", { value: x.id },
      `${x.title}${x.project ? ` · ${x.project}` : ""}${x.running ? " · running" : ""}`)));
    modal(`Connect “${s.title}” to`, [
      sel,
      h("p", { class: "help" }, "The two agents can message each other from now on, while they run (a stopped one gets its messages when it starts). ",
        "A message reaches the other agent by itself, labelled with the session it came from, not as yours: it starts a turn if that agent is idle. ",
        "Disconnect ends it, and deletes their messages."),
    ], (close) => [h("button", { onclick: close }, "Cancel"), h("button", { class: "primary", onclick: async (ev) => {
      ev.target.disabled = true;
      try {
        const fresh = await api("POST", `api/code/sessions/${s.id}/links`, { session: sel.value });
        C.sessions.set(s.id, fresh);
        close();
        toast("Connected");
        renderSettings();
      } catch (e) { ev.target.disabled = false; fail(e); }
    } }, "Connect")]);
  }

  async function disconnectSessions(s, l) {
    if (!await confirmDialog(`Disconnect “${s.title}” and “${l.title}”?`, "Their agents can't message each other any more, and the messages between them are deleted here (each conversation keeps what it got).", "Disconnect", true)) return;
    try {
      const fresh = await api("DELETE", `api/code/sessions/${s.id}/links/${l.id}`);
      C.sessions.set(s.id, fresh);
      toast("Disconnected");
      renderSettings();
    } catch (e) { fail(e); }
  }

  async function showMessages(s, l) {
    let d;
    try { d = await api("GET", `api/code/sessions/${s.id}/messages?with=${l.id}`); } catch (e) { return fail(e); }
    const name = (sid) => (sid === s.id ? s.title : l.title);
    modal(`Messages: “${s.title}” and “${l.title}”`, h("div", { class: "session-messages" },
      d.messages.length ? d.messages.map((m) => h("div", { class: `session-message${m.from_sid === s.id ? " out" : ""}` },
        h("div", { class: "help" }, `${name(m.from_sid)} → ${name(m.to_sid)} · ${new Date(m.created * 1000).toLocaleString()}`,
          m.delivered_at ? "" : " · not taken yet"),
        h("pre", { class: "cc-pre" }, m.text)))
        : h("p", { class: "help" }, "No messages between them yet.")),
    (close) => [h("button", { class: "primary", onclick: close }, "Close")], true);
  }

  // Jardin's own features on a session: Exa, connected sessions, GitHub (all but Colab/Drive,
  // which have their own chips). On or off from the next start.
  function featureChip(s, key, name, note) {
    const on = !!s[key];
    return h("button", { class: `chip${on ? " on" : ""}${on && key === "exa" && C.overview && !C.overview.exa_configured ? " warn" : ""}`, onclick: () => toggleFlag(s, key, name),
      title: `${name} is ${on ? "on" : "off"}${note ? ` (${note})` : ""}. Click to switch it ${on ? "off" : "on"} (from the next start).` },
      `${name}: ${on ? "on" : "off"}`);
  }

  async function toggleFlag(s, key, name) {
    if (!s[key] && key === "github" && !C.github?.connected) return toast("Connect GitHub in Settings › Code first");
    if (!s[key] && key === "exa" && !C.overview?.exa_configured) return toast("Set an Exa key in Settings › Code first");
    if (!s[key] && ["github", "exa"].includes(key)) {
      const credential = key === "github" ? "the connected account's GitHub OAuth token" : "the Exa API key";
      if (!await confirmDialog(`Enable ${name}?`, `This session can access ${credential} from its next start. Only enable this for trusted code.`, "Enable")) return;
    }
    try {
      const fresh = await api("PATCH", `api/code/sessions/${s.id}`, { [key]: !s[key] });
      C.sessions.set(s.id, fresh);
      renderTopbar();
      renderSettings();
      toast(fresh.running ? "Takes effect when the session starts again (Stop, then Resume)" : `${name} ${fresh[key] ? "on" : "off"}`);
    } catch (e) { fail(e); }
  }

  // Jardin's skills for a pi session: from the same library chats use, kept as a snapshot from
  // when the session starts.
  function skillsCard(s, field) {
    const chosen = s.skills || [];
    return h("div", { class: "card" },
      field("Skills"),
      chosen.length ? h("div", { class: "set-chips", style: "margin:0 0 8px" },
        chosen.map((k) => h("span", { class: "chip", title: k.description || "" }, icon("school"), k.name || k.id)))
        : h("p", { class: "help", style: "margin:0 0 8px" }, "No Jardin skills."),
      s.skills_fixed ? h("p", { class: "help", style: "margin:0" }, "Chosen when the session started; they stay fixed.")
        : h("div", { class: "set-chips" }, h("button", { class: "chip", onclick: () => pickSkills(s) }, icon("plus"), "Choose skills…")));
  }

  function pickSkills(s) {
    const chosen = new Set((s.skills || []).map((k) => k.id));
    const boxes = (S.skills || []).map((k) => {
      const cb = h("input", { type: "checkbox", checked: chosen.has(k.id) || null, onchange: () => { cb.checked ? chosen.add(k.id) : chosen.delete(k.id); } });
      return h("label", { class: "check", style: "margin:4px 0" }, cb, h("span", {}, k.name, k.description ? h("span", { class: "help", style: "margin-left:6px" }, k.description) : null));
    });
    modal("Skills for this session", [
      ...(boxes.length ? boxes : [h("p", { class: "help" }, "No Jardin skills yet: add a SKILL.md in a chat's Skills card.")]),
      h("p", { class: "help" }, "Jardin's skills, the same library chats use. The session keeps a copy of their text from when it first starts; after that they stay fixed."),
    ], (close) => [h("button", { onclick: close }, "Cancel"), h("button", { class: "primary", onclick: async () => {
      try { C.sessions.set(s.id, await api("PATCH", `api/code/sessions/${s.id}`, { skills: [...chosen] })); close(); rerender(); } catch (e) { fail(e); }
    } }, "Save")]);
  }

  // Colab (agy: its credential file; pi: Google's MCP) or Drive (pi), on or off from the next start.
  async function toggleGoogle(s, key) {
    try {
      const fresh = await api("PATCH", `api/code/sessions/${s.id}`, { [key]: !s[key] });
      C.sessions.set(s.id, fresh);
      renderTopbar();
      renderSettings();
      const name = key === "drive" ? "Google Drive" : agentOf(s) === "pi" ? "Colab" : "Colab access";
      toast(fresh.running ? "Takes effect when the session starts again (Stop, then Resume)" : `${name} ${fresh[key] ? "on" : "off"}`);
    } catch (e) { fail(e); }
  }

  // A pi session's Google chips: Drive and Colab, each shown when it has a sign-in or is on.
  function googleChips(s) {
    // Whether a service has a sign-in now: Settings' live state, else what the session last said.
    const has = (k) => (C.google ? !!C.google.services?.[k]?.credential : !!s.google?.[k]);
    return [["drive", "Drive", "Jardin's Google Drive tools"], ["colab", "Colab", "Google's Colab MCP server"]]
      .filter(([k]) => s[k] || has(k))
      .map(([k, name, what]) => {
        const on = !!s[k];
        const missing = on && !has(k);
        return h("button", { class: `chip google${on ? " on" : ""}${missing ? " warn" : ""}`, onclick: () => toggleGoogle(s, k),
          title: missing ? `${name} is on, but there's no Google sign-in for it any more (Settings › Accounts › Google): the session won't start. Click to switch it off.`
            : on ? `${name} is on: ${what}, with short-lived access tokens from Jardin (the sign-in stays with Jardin). Click to switch it off (next start).`
              : `${name} is off. Click to switch it on: ${what}, from the next start.` },
          icon(k === "drive" ? "folder" : "colab"), `${name}: ${on ? "on" : "off"}`);
      });
  }

  async function attachRepo(s) {
    if (!s.project) return toast("Repositories come from a project folder: this session isn't in a project", { bad: true, ms: 5000 });
    let clones = [];
    try { clones = ((await api("GET", `api/code/projects/${encodeURIComponent(s.project)}`)).clones || []).filter((c) => !s.repos.some((x) => x.name === c.name)); } catch (e) { return fail(e); }
    if (!clones.length) return toast("No other GitHub clones in the project folder: clone one on the project page", { ms: 5000 });
    const sel = h("select", {}, clones.map((r) => h("option", { value: r.name }, r.name + (r.slug ? ` (${r.slug})` : ""))));
    const base = h("input", { type: "text", placeholder: "its default branch" });
    modal("Attach a repository", [
      h("label", { class: "field" }, "Repository"), sel,
      h("label", { class: "field" }, "Start from branch"), base,
      h("p", { class: "help" }, `It's cloned for the session from the project folder on a branch of its own, with origin on GitHub${s.running ? ", from the session's next start (Stop, then Resume): a running sandbox's mounts are fixed" : ""}. Tell the agent it's there.`),
    ], (close) => [h("button", { onclick: close }, "Cancel"), h("button", { class: "primary", onclick: async () => {
      try { C.sessions.set(s.id, await api("POST", `api/code/sessions/${s.id}/repos`, { name: sel.value, base: base.value.trim() })); close(); rerender(); } catch (e) { fail(e); }
    } }, "Attach")]);
  }

  // ------------------------------------------------------------ how a session runs, and what reached it
  // "Runs with" (the session's panel): what the server set the session up with (session.declared),
  // in plain words.
  function declaredLines(s) {
    const d = s.declared;
    if (!d) return [{ ic: "setup", text: "The server didn't say how this session is set up." }];
    const agent = d.agent || agentOf(s);
    const ports = (d.local_ports || []).filter((p) => Number.isInteger(p));
    return [
      { ic: "code", text: `Agent: ${agent}` },
      d.skip_permissions ? { ic: "check", text: "Approves its own actions (no permission prompts)" }
        : { ic: "check", text: "Asks you before it acts (permission prompts)" },
      d.trusted_folder ? { ic: "folder", text: ["Trusts this folder without asking: ", h("span", { class: "mono" }, d.trusted_folder)] }
        : { ic: "folder", text: "Trusts no folder in advance: it asks" },
      d.own_sandbox_off ? { ic: "shield", text: `${agent}'s own sandbox is off: it runs inside this app's sandbox` }
        : { ic: "shield", text: `${agent}'s own sandbox is on, inside this app's sandbox` },
      { ic: "net", text: d.network === "internet" ? "Network: the internet, directly" : "Network: only through the guard" },
      ports.length ? { ic: "net", text: ["Can reach these ports on this computer: ", h("span", { class: "mono" }, ports.join(", "))] }
        : { ic: "net", text: "Can't reach any port on this computer" },
      { ic: "setup", text: d.nix_daemon ? "Can use Nix (the Nix daemon)" : "No Nix daemon" },
      (d.mcp || []).length ? { ic: "tab", text: ["MCP servers: ", h("span", { class: "mono" }, d.mcp.join(", "))] } : { ic: "tab", text: "No MCP servers" },
      ...(d.google || []).map((x) => x.service === "drive"
        ? { ic: "folder", text: `Google Drive: Jardin's tools, with access tokens from Jardin (${DRIVE_ACCESS[x.access] || "no sign-in for it now"})` }
        : { ic: "colab", text: "Colab: Google's MCP server, with access tokens from Jardin" }),
      agent === "pi" && !(d.google || []).length ? { ic: "shield", text: "No Google access" } : null,
      agent === "pi" ? { ic: "tab", text: d.exa ? "Exa web search: Jardin's exa_search tool" : "Exa web search: off" } : null,
      agent === "pi" ? { ic: "chat", text: d.sessions ? [(d.connected || []).length ? "Can message the sessions you connected it to: " : "Can message the sessions you connect it to (none yet)",
        (d.connected || []).length ? (d.connected || []).map((c) => `“${c.title}”`).join(", ") : null] : "Connected sessions: off" } : null,
      { ic: "pr", text: d.github ? "GitHub: push and pull requests over its socket" : "GitHub: off" },
      agent === "pi" ? { ic: "school", text: (d.skills || []).length ? ["Skills: ", (d.skills || []).map((k) => k.name || k.id).join(", ")] : "No Jardin skills" } : null,
      d.instructions_file ? { ic: "article", text: ["Reads the project's notes from ", h("span", { class: "mono" }, d.instructions_file)] } : null,
    ].filter(Boolean);
  }

  // The input log: everything the app sent to the agent (newest first), and on top, anything the
  // agent received that the app didn't send.
  const INPUT_KIND = { keys: "Typed", paste: "Pasted", message: "Message", choice: "Choice", reply: "Reply", alarm_set: "Alarm set", alarm: "Alarm" };
  async function inputLog(s) {
    let d;
    try { d = await api("GET", `api/code/sessions/${s.id}/inputs?limit=200`); } catch (e) { return fail(e); }
    const agent = agentOf(s);
    const entries = [...(d.entries || [])].sort((a, b) => (b.seq ?? 0) - (a.seq ?? 0) || (b.at ?? 0) - (a.at ?? 0));
    const unmatched = [...(d.unmatched || [])].sort((a, b) => (b.at ?? 0) - (a.at ?? 0));
    const when = (t) => (t ? new Date(t * 1000).toLocaleString() : "");
    modal("Input log", h("div", { class: "input-log" },
      h("p", { class: "help", style: "margin-top:0" }, `Everything this app sent to ${agent}, newest first: what you typed or pasted in the terminal, sent from the chat, or chose, the alarms you set, and what each of them sent (pointing back to where you set it). Each is kept with its length and a SHA-256 hash.`),
      unmatched.length || s.unmatched_inputs ? h("div", { class: "unmatched" },
        unmatched.length ? unmatched.map((u) => h("div", { class: "notice warn" },
          h("b", {}, `${agent} received this, but it wasn't sent from this app`), h("div", { class: "help" }, when(u.at)),
          h("pre", {}, u.text ?? "")))
          : h("div", { class: "notice warn" }, h("b", {}, `${s.unmatched_inputs} input${s.unmatched_inputs > 1 ? "s" : ""} reached ${agent} that this app didn't send.`),
            " They're no longer in the log.")) : null,
      entries.length ? h("div", { class: "table-wrap" }, h("table", { class: "list" },
        h("thead", {}, h("tr", {}, h("th", {}, "Time"), h("th", {}, "What"), h("th", {}, "Text"), h("th", {}, "Length"), h("th", {}, "From"), h("th", {}, "SHA-256"))),
        h("tbody", {}, entries.map((e) => h("tr", {},
          h("td", { class: "mono", title: when(e.at) }, e.at ? new Date(e.at * 1000).toLocaleTimeString() : ""),
          h("td", {}, h("span", { class: "input-kind" }, INPUT_KIND[e.class] || e.class || "")),
          h("td", { class: "mono preview" }, e.preview ?? ""),
          h("td", {}, e.len ?? ""),
          h("td", { class: "mono" }, e.client ?? ""),
          h("td", { class: "mono hash", title: e.sha256 || "" }, e.sha256 ? `${String(e.sha256).slice(0, 12)}…` : ""))))))
        : h("p", { class: "help" }, `Nothing sent to ${agent} yet.`)),
    (close) => [h("button", { class: "primary", onclick: close }, "Close")], true);
  }

  async function guardLog(s) {
    let d;
    try { d = await api("GET", `api/code/sessions/${s.id}/guard?limit=400`); } catch (e) { return fail(e); }
    const st = d.state || {};
    const rows = d.log.filter((r) => r.ev === "request").reverse();
    const events = d.log.filter((r) => r.ev !== "request").reverse();
    modal("The session's guard", [
      h("p", { class: "help" }, "Every request from the sandbox, with what the guard did. Uploads and reporting are refused; anything with content waits until agy's own check says telemetry is off; other Google addresses are refused unless they're needed to start; other hosts are the agent's own tools."),
      h("div", { class: "stats" },
        h("div", { class: "stat" }, h("b", {}, st.violation ? "stopped" : st.telemetry_ok ? "off" : "unknown"), h("span", {}, "telemetry")),
        ...Object.entries(st.counts || {}).map(([k, n]) => h("div", { class: "stat" }, h("b", {}, n), h("span", {}, k)))),
      st.violation ? h("div", { class: "notice bad" }, h("b", {}, "Violation: "), st.violation) : null,
      events.length ? h("p", { class: "help" }, events.slice(0, 5).map((e) => `${new Date(e.t * 1000).toLocaleTimeString()} ${e.ev}${e.reason ? `: ${e.reason}` : ""}`).join(" · ")) : null,
      h("div", { class: "table-wrap" }, h("table", { class: "list guard-table" },
        h("thead", {}, h("tr", {}, h("th", {}, "Time"), h("th", {}, ""), h("th", {}, "Request"), h("th", {}, "Why"))),
        h("tbody", {}, rows.slice(0, 300).map((r) => h("tr", {},
          h("td", { class: "mono" }, new Date(r.t * 1000).toLocaleTimeString()),
          h("td", {}, h("span", { class: `verdict ${r.verdict}` }, r.verdict)),
          h("td", { class: "mono", title: `${r.method} ${r.host}${r.path}` }, `${r.method} ${r.host}${r.path}`),
          h("td", {}, r.reason)))))),
    ], (close) => [h("button", { class: "primary", onclick: close }, "Close")], true);
  }

  // ------------------------------------------------------------ the terminal
  // The terminal's colours, from the theme (tokens.css: --term-*), with every ANSI colour readable
  // on its background. Applied again when the theme changes.
  const ANSI = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"];
  function termTheme() {
    const cs = getComputedStyle(document.documentElement);
    const v = (n) => cs.getPropertyValue(n).trim();
    const t = { background: v("--term-bg") || "#f0f2ee", foreground: v("--term-fg") || "#25302b", cursor: v("--term-cursor"), cursorAccent: v("--term-bg"),
      selectionBackground: v("--term-selection") };
    for (const c of ANSI) {
      t[c] = v(`--term-${c}`);
      t[`bright${c[0].toUpperCase()}${c.slice(1)}`] = v(`--term-bright-${c}`);
    }
    return t;
  }

  function retheme() {
    if (C.term) C.term.options.theme = termTheme();
  }

  function termSize(box) {
    // Before the terminal exists: from the box's size and a 13px monospace cell.
    const w = (box?.clientWidth || $("#view").clientWidth || 960) - 16, hh = (box?.clientHeight || window.innerHeight - 220) - 12;
    return { cols: Math.max(40, Math.floor(w / 7.8)), rows: Math.max(10, Math.floor(hh / 17)) };
  }

  let xtermLoading = null;
  function loadXterm() {
    if (window.Terminal && window.FitAddon) return Promise.resolve();
    if (xtermLoading) return xtermLoading;
    const loadScript = (src) => new Promise((resolve, reject) => {
      const s = document.createElement("script");
      s.src = src;
      s.onload = () => resolve();
      s.onerror = (e) => reject(e);
      document.head.append(s);
    });
    if (!document.querySelector('link[href="static/xterm/xterm.css"]')) {
      const link = document.createElement("link");
      link.rel = "stylesheet";
      link.href = "static/xterm/xterm.css";
      document.head.append(link);
    }
    xtermLoading = loadScript("static/xterm/xterm.js")
      .then(() => loadScript("static/xterm/addon-fit.js"))
      .catch((e) => { xtermLoading = null; throw e; });
    return xtermLoading;
  }

  function setPtyStreaming(on) {
    if (C.ptyOn === on) return;
    C.ptyOn = on;
    if (!on) C.ptyBuf = [];
    if (C.ws?.readyState === 1) C.ws.send(JSON.stringify({ type: "pty", on }));
  }

  function clearHeartbeat() {
    clearInterval(C.pingTimer); C.pingTimer = null;
    clearTimeout(C.pongTimer); C.pongTimer = null;
  }

  function noteWsActivity() {
    if (C.pongTimer) { clearTimeout(C.pongTimer); C.pongTimer = null; }
  }

  function probeWs(timeoutMs = 4000) {
    const ws = C.ws;
    if (!ws || ws.readyState !== 1) return;
    if (C.pongTimer) return; // probe already in flight
    try { ws.send(JSON.stringify({ type: "ping", id: `p${++C.reqSeq}` })); } catch { return; }
    C.pongTimer = setTimeout(() => {
      C.pongTimer = null;
      if (C.ws === ws) {
        try { ws.close(); } catch { /* gone */ }
        // On a half-open/blackholed TCP socket, ws.close() can wait for a peer Close frame
        // that never arrives; drop and reconnect immediately.
        ws.onclose?.();
      }
    }, timeoutMs);
  }

  document.addEventListener("visibilitychange", () => { if (!document.hidden && C.ws?.readyState === 1) probeWs(3500); });
  window.addEventListener("online", () => { if (C.ws?.readyState === 1) probeWs(3500); });

  function ensureTermUi(sid, waitForStart = false) {
    const box = $(".term-box");
    if (!box) return;
    if (C.term && C.sid === sid) return;
    const gen = C.wsGen;
    const init = () => {
      if (C.sid !== sid || C.wsGen !== gen || C.term) return;
      const curBox = $(".term-box");
      if (!curBox || !window.Terminal || !window.FitAddon) return;
      fill(curBox);
      // minimumContrastRatio: whatever colours a program asks for (its own 24-bit ones too), xterm
      // adjusts the text to at least 4.5:1 on its background (WCAG AA).
      const term = new Terminal({ fontFamily: getComputedStyle(document.documentElement).getPropertyValue("--mono"), fontSize: 13,
        cursorBlink: true, scrollback: 5000, allowProposedApi: false, theme: termTheme(), macOptionIsMeta: true, minimumContrastRatio: 4.5 });
      const fit = new FitAddon.FitAddon();
      term.loadAddon(fit);
      term.open(curBox);
      C.term = term; C.fit = fit;
      try { fit.fit(); } catch { /* hidden */ }
      const face = `13px ${term.options.fontFamily}`;
      if (document.fonts && !document.fonts.check(face)) {
        document.fonts.load(face).then(() => {
          if (C.term !== term) return;
          term.options.fontFamily = `${term.options.fontFamily}, monospace`;
          try { fit.fit(); } catch { /* hidden */ }
          sendSize();
        }).catch(() => {});
      }
      if (waitForStart) {
        term.write("\x1b[2mStart agy for the sign-in to see it here.\x1b[0m\r\n");
        return;
      }
      for (const chunk of C.ptyBuf.splice(0)) term.write(chunk);
      if (C.exit) term.write(`\r\n\x1b[2m[${C.exit.reason || "ended"}]\x1b[0m\r\n`);
      term.onData((d) => send(d));
      term.onBinary((d) => send(d));
      C.resizeObs?.disconnect();
      C.resizeObs = new ResizeObserver(() => { try { fit.fit(); } catch { return; } sendSize(); });
      C.resizeObs.observe(curBox);
      sendSize();
      if (!TOUCH) setTimeout(() => {
        if (C.term === term && (sid === "account" || C.pane === "terminal")) term.focus();
      }, 50);
    };
    if (window.Terminal && window.FitAddon) { init(); return; }
    fill(box, h("div", { class: "term-stopped" }, h("p", { class: "help" }, "Loading terminal…")));
    loadXterm().then(init).catch((e) => fail(e));
  }

  function mountTerminal(sid, waitForStart = false) {
    const box = $(".term-box");
    if (!box) return;
    closeTerminal(true);
    const gen = ++C.wsGen;
    C.sid = sid; C.exit = null; C.ptyBuf = [];
    const wantPty = sid === "account" || C.pane === "terminal";
    C.ptyOn = wantPty;
    if (wantPty || waitForStart) ensureTermUi(sid, waitForStart);
    if (waitForStart) return;
    const ws = new WebSocket(wsUrl(`ws/term/${sid}${wantPty ? "" : "?pty=0"}`));
    ws.binaryType = "arraybuffer";
    C.ws = ws;
    ws.onopen = () => {
      if (C.ws !== ws) return;
      if (C.ptyOn) sendSize();
      C.pingTimer = setInterval(() => { if (C.ws === ws) probeWs(4000); }, 15000);
    };
    ws.onmessage = (ev) => {
      if (C.ws !== ws) return;
      C.reconnectDelay = 1000;
      noteWsActivity();
      if (typeof ev.data !== "string") {
        const bytes = new Uint8Array(ev.data);
        if (C.term) C.term.write(bytes);
        else if (C.ptyOn) {
          C.ptyBuf.push(bytes);
          if (C.ptyBuf.length > 256) C.ptyBuf.shift();
        }
        return;
      }
      let m; try { m = JSON.parse(ev.data); } catch { return; }
      if (m.type === "pong") return;
      if (m.type === "pty_reset") { C.ptyBuf = []; C.term?.reset(); return; }
      if (m.type === "state") { C.termState = m.state; if (sid !== "account") CodeChat.onState(m.state, true, C.sessions.get(sid)); }
      if (m.type === "steps" && sid !== "account") CodeChat.onSteps(m);
      if (m.type === "guard" && sid === "account" && $("#signin-telemetry")) {
        C.signinGuard = m.guard;
        fill($("#signin-telemetry"), telemetryNotice(m.guard, accountOf(C.signin)));
      }
      if ((m.type === "done" || m.type === "refused") && C.reqs.has(m.id)) {
        const r = C.reqs.get(m.id);
        C.reqs.delete(m.id);
        clearTimeout(r.timer); clearTimeout(r.probe);
        if (m.type === "done") r.resolve(); else r.reject(new Error(m.error || "Refused"));
      }
      if (m.type === "exit") {
        C.exit = m;
        C.term?.write(`\r\n\x1b[2m[${m.reason || "ended"}]\x1b[0m\r\n`);
        if (sid !== "account") api("GET", `api/code/sessions/${sid}`).then((s) => {
          if (C.wsGen !== gen || s.running) return;
          C.sessions.set(sid, s); renderTopbar(); renderSettings(); renderSidebar(); showStopped(s);
        }).catch(() => {});
      }
    };
    ws.onclose = () => {
      if (C.ws !== ws) return;
      C.ws = null;
      clearHeartbeat();
      rejectPending();
      if (sid === "account" || C.exit || !C.sessions.get(sid)?.running) return;
      // A phone can lose just the terminal connection while asleep. Reattach,
      // never restart Pi or replay an input whose receipt is unknown.
      const delay = C.reconnectDelay || 1000;
      C.reconnectDelay = Math.min(15000, delay * 2);
      if (delay === 1000) toast("Session connection lost. Reconnecting…");
      C.reconnect = setTimeout(() => {
        if (C.wsGen === gen && !C.ws && C.sessions.get(sid)?.running) mountTerminal(sid);
      }, delay);
    };
  }

  const sendSize = debounce(() => {
    if (C.ws?.readyState === 1 && C.term) C.ws.send(JSON.stringify({ type: "resize", cols: C.term.cols, rows: C.term.rows }));
  }, 150);

  function send(data) {
    if (C.ws?.readyState === 1) C.ws.send(JSON.stringify({ type: "input", data }));
  }

  // A message or a choice from the chat view; the session answers done or refused (and why).
  function request(msg) {
    return new Promise((resolve, reject) => {
      if (C.ws?.readyState !== 1) { reject(new Error("Not connected to the session")); return; }
      const id = String(++C.reqSeq);
      // Probe socket liveness if the answer hasn't returned within 3 s so a half-open mobile
      // socket closes and reconnects promptly instead of sitting silent for 10 s.
      const probe = setTimeout(() => { if (C.reqs.has(id)) probeWs(3500); }, 3000);
      const timer = setTimeout(() => {
        const r = C.reqs.get(id);
        if (!r) return;
        C.reqs.delete(id);
        clearTimeout(r.probe);
        reject(new Error("The session didn't answer in time. Check the conversation before resending — it may still have been delivered."));
      }, 10000);
      C.reqs.set(id, { resolve, reject, timer, probe });
      C.ws.send(JSON.stringify({ ...msg, id }));
    });
  }

  function rejectPending() {
    for (const r of C.reqs.values()) {
      clearTimeout(r.timer); clearTimeout(r.probe);
      r.reject(new Error("Session connection closed. Check for delivery before resending."));
    }
    C.reqs.clear();
  }

  function closeTerminal(keepBox = false) {
    C.wsGen++;
    clearTimeout(C.reconnect);
    clearHeartbeat();
    if (!keepBox) C.reconnectDelay = 1000;
    rejectPending();
    C.termState = null;
    C.ptyOn = false;
    C.ptyBuf = [];
    C.resizeObs?.disconnect(); C.resizeObs = null;
    if (C.ws) { const w = C.ws; C.ws = null; try { w.close(); } catch { /* gone */ } }
    if (C.term) { try { C.term.dispose(); } catch { /* gone */ } C.term = null; }
    C.sid = null;
  }

  // ------------------------------------------------------------ Colab (server/colab.py)
  const fmtUnits = (n) => (n == null ? "–" : n >= 100 ? Math.round(n).toLocaleString() : (Math.round(n * 100) / 100).toLocaleString());
  const fmtHours = (hrs) => (hrs == null ? "–" : hrs >= 48 ? `${Math.round(hrs / 24)} days` : hrs >= 1 ? `${Math.round(hrs * 10) / 10} h` : `${Math.round(hrs * 60)} min`);
  const runtimeName = (r) => [r.accelerator && r.accelerator !== "NONE" ? r.accelerator : r.variant || "Runtime", r.shape && r.shape !== "Standard" ? r.shape : null].filter(Boolean).join(" · ");

  function colabBadge() {
    const c = C.colab;
    if (!c?.account) return null;
    if (c.running?.length) return h("span", { class: "count-badge", title: `${c.running.length} Colab runtime${c.running.length > 1 ? "s" : ""} running` }, String(c.running.length));
    return c.balance != null ? h("span", { class: "help", title: "Compute units left" }, fmtUnits(c.balance)) : null;
  }

  async function stopRuntime(r) {
    const ok = await confirmDialog("End this Colab runtime?", `${runtimeName(r)}, running since ${new Date(r.first_seen * 1000).toLocaleString()}. Whatever is running on it, and its files, are gone. It may be a notebook of yours in the browser, not a code session's.`, "End runtime", true);
    if (!ok) return;
    try { C.colab = await api("POST", `api/colab/runtimes/${encodeURIComponent(r.endpoint)}/stop`); toast("Runtime ended"); viewColab(); renderSidebar(); } catch (e) { fail(e); }
  }

  async function refreshColab(btn) {
    if (btn) btn.disabled = true;
    try { C.colab = await api("POST", "api/colab/refresh"); } catch (e) { fail(e); }
    if (S.view.kind === "colab") viewColab();
  }

  function viewColab() {
    const c = C.colab;
    if (!c) {
      page(h("div", { class: "notice bad" }, "Colab status is unavailable. ", h("button", { onclick: () => refreshColab() }, "Retry")));
      return;
    }
    const refresh = h("button", { class: "small", onclick: () => refreshColab(refresh) }, "Refresh");
    const head = h("div", { class: "page-head" }, h("h1", {}, "Colab"),
      c.checked_at ? h("span", { class: "help" }, `checked ${since(c.checked_at)}`) : null, c.account ? refresh : null);
    if (!c.account) {
      const email = h("input", { type: "email", placeholder: "you@example.com", style: "flex:1;min-width:200px" });
      const save = async () => {
        const v = email.value.trim();
        if (!/^[^@\s]+@[^@\s]+\.[^@\s]+$/.test(v)) { toast("That isn't an email address", { bad: true }); return; }
        await saveRunner("colab_account", v);
        setTimeout(() => refreshColab(), 300);
      };
      email.addEventListener("keydown", (e) => { if (e.key === "Enter") save(); });
      return page(head, h("div", { class: "notice" }, h("b", {}, "Which Google account's Colab? "),
        "Colab is read through Firefox, where you're signed in. With several accounts there, this picks the one; the page is checked to be on it.",
        h("div", { class: "row" }, email, h("button", { class: "small primary", onclick: save }, "Save"))));
    }
    const ERR_TITLE = { signin: "Colab sign-in: ", offline: "Firefox: ", account: "Settings: " };
    const err = c.error ? h("div", { class: `notice ${c.error.kind === "signin" ? "bad" : "warn"}` }, h("b", {}, ERR_TITLE[c.error.kind] || "Couldn't read Colab: "), c.error.message,
      c.checked_at && c.balance != null ? h("div", { class: "help" }, "What's below is from the last check that worked.") : null) : null;
    if (c.balance == null && !c.running.length && !c.ended.length) {
      return page(head, err || h("p", { class: "help" }, `Reading Colab through Firefox, as ${c.account}…`));
    }
    const stats = h("div", { class: "stats" },
      h("div", { class: "stat" }, h("b", {}, fmtUnits(c.balance)), h("span", {}, "compute units left")),
      h("div", { class: "stat" }, h("b", {}, c.rate ? `${fmtUnits(c.rate)}/h` : "0/h"), h("span", {}, "using now")),
      c.rate ? h("div", { class: "stat" }, h("b", {}, fmtHours(c.hours_left)), h("span", {}, "left at this rate")) : null,
      h("div", { class: "stat" }, h("b", {}, fmtUnits(c.used.day)), h("span", {}, "used today (24 h)")),
      h("div", { class: "stat" }, h("b", {}, fmtUnits(c.used.week)), h("span", {}, "used in 7 days")),
      h("div", { class: "stat" }, h("b", {}, fmtUnits(c.used.month)), h("span", {}, "used in 30 days")));
    const max = Math.max(0.001, ...c.by_day.map((d) => d.units));
    const last = c.by_day.length - 1;
    const chart = h("div", { class: "chart sparse-labels", role: "img", "aria-label": "Compute units used per day" }, c.by_day.map((d, i) => {
      const date = new Date(`${d.date}T12:00:00`);
      return h("div", { class: "chart-col", title: `${date.toLocaleDateString()}: ${fmtUnits(d.units)} units` },
        h("div", { class: "chart-bar" }, d.units ? h("span", { class: "chart-seg aistudio", style: `height:${(d.units / max) * 100}%` }) : null),
        h("div", { class: "chart-label" }, (last - i) % 3 === 0 ? String(date.getDate()) : "\u00a0"));
    }));
    const now = Date.now() / 1000;
    const running = c.running.length ? h("table", { class: "list usage-table" },
      h("thead", {}, h("tr", {}, h("th", {}, "Runtime"), h("th", {}, "Running for"), h("th", {}, c.split_estimate ? "Units (estimate)" : "Units"), h("th", {}, ""))),
      h("tbody", {}, c.running.map((r) => h("tr", {},
        h("td", {}, h("b", {}, runtimeName(r)), h("div", { class: "help mono" }, r.endpoint)),
        h("td", {}, fmtDuration((now - r.first_seen) * 1000)),
        h("td", {}, fmtUnits(r.units)),
        h("td", {}, h("button", { class: "small", onclick: () => stopRuntime(r) }, "End"))))))
      : h("p", { class: "help" }, "No runtime is running.");
    const ended = c.ended.length ? h("table", { class: "list usage-table" },
      h("thead", {}, h("tr", {}, h("th", {}, "Runtime"), h("th", {}, "Started"), h("th", {}, "Ran for"), h("th", {}, "Units"))),
      h("tbody", {}, c.ended.map((r) => h("tr", {},
        h("td", {}, runtimeName(r)),
        h("td", {}, new Date(r.first_seen * 1000).toLocaleString()),
        h("td", {}, fmtDuration(((r.ended || r.last_seen) - r.first_seen) * 1000)),
        h("td", {}, fmtUnits(r.units))))))
      : h("p", { class: "help" }, "None yet.");
    page(head, err, stats,
      h("div", { class: "card usage-card" }, h("h2", {}, "Units used per day"), chart),
      h("div", { class: "card usage-card" }, h("h2", {}, `Running (${c.running.length})`), h("div", { class: "table-wrap" }, running),
        c.gpus.length || c.tpus.length ? h("p", { class: "help" }, `Your plan can use: ${[...c.gpus, ...c.tpus].join(", ")}.`) : null),
      h("div", { class: "card usage-card" }, h("h2", {}, "Ended"), h("div", { class: "table-wrap" }, ended)),
      h("p", { class: "help" }, `Read from Colab through Firefox, as ${c.account}${c.authuser != null ? ` (u/${c.authuser} in Firefox${c.account_seen === c.account ? ", checked on the page" : ""})` : ""}, whatever started the runtime (a code session or a notebook in your browser). The account is in Settings › Code. Units are drops of the balance between checks; with more than one runtime running they are split evenly, as Colab doesn't say which used what.`));
  }

  // ------------------------------------------------------------ GitHub (Settings › Code)
  // One GitHub OAuth App of your own; connect once, and Jardin holds the account's token on the
  // server. Sessions push and open pull requests over their own socket; no token is in a sandbox.
  function githubPanel() {
    const g = C.github || { configured: false, connected: false, client_id: "", login: null };
    const callback = new URL("api/github/callback", location.href.split("#")[0]).href;
    const id = h("input", { type: "text", value: g.client_id || "", placeholder: "OAuth App Client ID", autocomplete: "off", spellcheck: "false" });
    const secret = h("input", { type: "password", placeholder: g.configured ? "Client secret (empty: keep the saved one)" : "Client secret", autocomplete: "new-password", spellcheck: "false" });
    const saveClient = async (ev) => {
      ev.target.disabled = true;
      try {
        C.github = await api("PUT", "api/github/client", { client_id: id.value.trim(), client_secret: secret.value.trim() });
        secret.value = "";
        toast("GitHub OAuth App saved");
        showPrefsTab("code");
      } catch (e) { ev.target.disabled = false; fail(e); }
    };
    const connect = async () => {
      const w = window.open("about:blank", "jardin-github", "width=720,height=760");
      try {
        const r = await api("POST", "api/github/connect", { redirect_uri: callback });
        if (w) w.location = r.url; else location.href = r.url;
      } catch (e) { if (w) w.close(); fail(e); }
    };
    const disconnect = async () => {
      if (!await confirmDialog(`Disconnect ${g.login || "GitHub"}?`, "Jardin forgets the account's token here. Sessions can no longer push or open pull requests until you connect again. (It isn't revoked at GitHub.)", "Disconnect", true)) return;
      try { C.github = await api("DELETE", "api/github"); toast("GitHub disconnected"); showPrefsTab("code"); } catch (e) { fail(e); }
    };
    return h("div", { id: "code-github" },
      h("h3", {}, "Code: GitHub"),
      h("p", { class: "help" }, "Repositories are ordinary GitHub clones in a project's folder; a session pushes its branch and opens pull requests through Jardin's connection. Only enable GitHub for trusted sessions. The sandbox can request the connected account's OAuth token for git; its permissions are those granted to the app."),
      h("div", { class: "pref-row" }, h("div", {},
        h("b", {}, "Connection"), h("div", { class: "help" }, g.connected ? `Connected as ${g.login}.` : g.configured ? "OAuth App set up; not connected yet." : "Create a GitHub OAuth App first (below), then paste its Client ID and secret here.")),
        g.connected ? h("button", { class: "small danger", onclick: disconnect }, "Disconnect") : h("button", { class: "small primary", disabled: !g.configured || null, title: g.configured ? null : "Save the OAuth App's Client ID and secret first", onclick: connect }, "Connect GitHub")),
      h("div", { class: "pref-row", style: "align-items:flex-start;flex-wrap:wrap" }, h("div", { style: "flex:1;min-width:220px" },
        h("b", {}, "OAuth App"),
        h("div", { class: "help" }, "At GitHub: Settings › Developer settings › OAuth Apps › New OAuth App (any name and homepage). Set its Authorization callback URL to exactly:"),
        h("div", { class: "help mono", style: "word-break:break-all" }, callback),
        h("div", { class: "help" }, "Jardin makes its own sign-in with it (the code is exchanged here); nothing else is needed.")),
        h("div", { class: "row", style: "gap:6px;flex-wrap:wrap" }, id, secret,
          h("button", { class: "small", onclick: saveClient }, g.configured ? "Save changes" : "Save"))));
  }

  function exaRow() {
    const state = h("span", {}, C.overview.exa_configured ? "Configured." : "Not set.");
    const inp = h("input", { type: "password", autocomplete: "off", spellcheck: "false",
      placeholder: C.overview.exa_configured ? "New key (replaces the saved one)" : "exa_…",
      "aria-label": "Exa search API key" });
    const save = async (clear) => {
      try {
        const r = await api("PUT", "api/code/exa", { api_key: clear ? "" : inp.value });
        C.overview.exa_configured = r.configured;
        inp.value = "";
        inp.placeholder = r.configured ? "New key (replaces the saved one)" : "exa_…";
        state.textContent = r.configured ? "Configured." : "Not set.";
        toast(r.configured ? "Exa key saved for new pi sessions" : "Exa key cleared");
      } catch (e) { fail(e); }
    };
    return h("div", { class: "pref-row" }, h("div", {}, h("b", {}, "Exa search API key"),
      h("div", { class: "help" }, "For pi sessions' Exa Lite web search (exa_search), from dashboard.exa.ai/api-keys. Stored with Jardin and never shown again; sessions get it from their next start. ", state)),
      h("div", { class: "row", style: "gap:6px;flex-wrap:wrap" }, inp,
        h("button", { class: "small", onclick: () => save(false) }, "Save"),
        h("button", { class: "small", onclick: () => save(true) }, "Clear")));
  }

  // ------------------------------------------------------------ settings › Code
  function settingsPanel() {
    const panel = h("div", { id: "code-prefs" }, h("div", { class: "skeleton", style: "width:60%" }));
    (async () => {
      let si;
      try {
        if (!C.overview) await load();
        si = await api("GET", "api/code/system-instruction");
      } catch (e) { return fail(e); }
      const a = C.overview.agy || {};
      const r = S.runner || {};
      const num = (key, label, help) => {
        const inp = h("input", { type: "number", min: "0", step: "any", value: r[key] ?? "", onchange: () => saveRunner(key, Number(inp.value)) });
        return h("div", { class: "pref-row" }, h("div", {}, h("b", {}, label), help ? h("div", { class: "help" }, help) : null), inp);
      };
      const txt = (key, label, help) => {
        const inp = h("input", { type: "text", value: r[key] ?? "", onchange: () => saveRunner(key, inp.value) });
        return h("div", { class: "pref-row" }, h("div", {}, h("b", {}, label), help ? h("div", { class: "help" }, help) : null), inp);
      };
      // A runner setting that's on or off; `on` when the server hasn't said.
      const bool = (key, label, help, on = true) => {
        const inp = h("input", { type: "checkbox", checked: r[key] ?? on, "aria-label": label, onchange: () => saveRunner(key, inp.checked) });
        return h("div", { class: "pref-row" }, h("div", {}, h("b", {}, label), help ? h("div", { class: "help" }, help) : null),
          h("label", { class: "toggle" }, inp, h("span")));
      };
      const systemInstructionCard = (() => {
        const ta = h("textarea", { id: "code-system-instruction-text", rows: 10, spellcheck: "false", "aria-label": "System instructions for code sessions",
          style: "width:100%;font-family:var(--mono, monospace);font-size:13px", value: si.text || "" });
        const changed = si.changed || [];
        const act = async (body, done) => {
          try {
            si = await api("PUT", "api/code/system-instruction", body);
            toast(done);
            showPrefsTab("code");
          } catch (e) { fail(e); }
        };
        const warning = si.warning && changed.length ? h("div", { class: "notice warn", id: "code-system-instruction-warning" },
          h("b", {}, "The default system instructions changed since yours were saved."),
          h("div", { class: "help" }, "Dismiss them to keep your text as it is, or append the changed defaults below it."),
          h("ul", { style: "margin:6px 0" }, changed.map((c) => h("li", {}, h("b", {}, c.label || c.id), ": ", c.text))),
          h("div", { class: "row", style: "gap:8px;flex-wrap:wrap;margin-top:8px" },
            h("button", { class: "small", onclick: () => act({ action: "dismiss" }, "Changes dismissed") }, "Dismiss"),
            h("button", { class: "small primary", onclick: () => act({ action: "append" }, "Appended to the system instructions") }, "Append"))) : null;
        return h("div", { class: "card", id: "code-system-instruction" },
          h("label", { class: "field", for: "code-system-instruction-text", style: "margin-top:0" }, "System instructions"),
          h("p", { class: "help", style: "margin-top:0" }, "Global instructions for every code session, put into its AGENTS.md/GEMINI.md. New sessions read what is saved here; the default starts with Jardin's opinion defaults. Only changes to the defaults show a warning here, and it stays until you dismiss or append it."),
          warning, ta,
          h("div", { class: "row", style: "gap:8px;flex-wrap:wrap;margin-top:8px" },
            h("button", { class: "small", onclick: async (ev) => {
              const btn = ev.currentTarget;
              btn.disabled = true;
              try {
                si = await api("PUT", "api/code/system-instruction", { text: ta.value });
                toast("Saved");
                btn.disabled = false;
              } catch (e) { btn.disabled = false; fail(e); }
            } }, "Save")));
      })();
      fill(panel,
        h("p", { class: "help", style: "margin-top:0" }, "Code sessions run agy (the Antigravity CLI) in a sandbox, behind a guard that keeps telemetry off, or pi (any provider pi supports) in the same sandbox, with the network and no guard."),
        h("div", { class: `notice ${a.verified || a.checking ? "" : "bad"}` }, h("b", {}, a.verified ? `agy ${a.version}: the build the guard was checked against. ` : a.checking ? "agy: checking build… " : "agy: not usable. "),
          a.verified || a.checking ? "" : (agyProblem() || ""), h("div", { class: "help mono" }, a.path || "not found")),
        h("div", { class: `notice ${agentProblem("pi") ? "bad" : ""}` }, h("b", {}, agentProblem("pi") ? "pi: not usable. " : "pi: ready. "),
          agentProblem("pi") || "", h("div", { class: "help mono" }, C.overview.pi?.path || "not found")),
        systemInstructionCard,
        accountsCard(),
        num("code_max_running", "Sessions running at once", null),
        bool("code_nix_daemon", "Sessions may use this computer's Nix",
          "agy and pi can install tools with nix through this computer's nix-daemon, which downloads them itself, outside agy's guard. Each session shows whether it may."),
        h("div", { class: "pref-row" }, h("div", {}, h("b", {}, "Project folders"),
          h("div", { class: "help" }, [
            "Each project's folder, kept between its sessions and not a git repository, is in one of the project locations; each session works in it, with its repositories mounted inside it. ",
            ...(C.overview?.project_roots || []).map((r, i) => [i ? " · " : "", h("span", { class: "mono" }, r.path), r.default ? " (default)" : "", r.available ? "" : " (not available now)"])
          ])),
          h("button", { class: "small", onclick: () => { location.hash = "#code"; $(".modal.prefs > .row:last-child button.primary")?.click(); } }, "Projects")),
        txt("colab_account", "Colab account (email)", "Whose compute units and runtimes Code › Colab shows, read through Firefox. With several Google accounts signed in there, this picks the one."),
        num("colab_poll_min", "Check Colab every (min)", "Opens a Colab tab in the server's window for a moment; every 2 minutes while a runtime runs, with the tab kept open."),
        txt("code_colab_credentials", "Colab credential (agy's Colab MCP)", `The file for sessions with Colab access, nothing else: agy-example-flake's colab-login writes it. An agy account can have its own (Settings › Accounts). ${C.overview.colab_available ? "Found." : "Not found."}`),
        exaRow(),
        githubPanel());
    })();
    return panel;
  }

  async function saveRunner(key, value) {
    try { S.runner = await api("PUT", "api/runner-settings", { ...S.runner, [key]: value }); toast("Saved"); } catch (e) { fail(e); }
  }

  return { VIEWS, mode, setMode, route, onEvent, renderSidebar: renderSidebarCode, topbar, topbarEnd, sessionPanel, newSession, settingsPanel, accountsPanel, closeTerminal, load, retheme };
})();
