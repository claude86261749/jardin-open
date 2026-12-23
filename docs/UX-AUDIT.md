# Jardin UX audit — smoothness, rough edges, and conversation loading

**Scope.** A source-level and measured audit of the web UI (`ui/`) and the conversation-loading
path (server → HTTP → browser), against the bar "butter smooth, no edges". Every finding below
carries its evidence: measurements from real runs, and `file:line` references. Nothing here is a
skim; each claim was reproduced.

**When / what.** 2026-12-23, on commit `c591e4c` (`jardin-open`), with the tools added in this
change:

- `tests/mock_conversation.js` — reusable mock pi conversations (long, linear, with images) and
  one-call session setup, so every measurement below is reproducible in seconds.
- `tests/bench_conversation.js` — loading benchmarks through the real server and real UI in
  Chromium: a **real conversation written by real pi** (pi 1.11.0, scripted model, real tool
  calls and real image blocks) and mock conversations of any size, on loopback and under
  throttled network profiles (Chrome DevTools presets: fast-3g, slow-3g, 2g) that simulate
  reaching Jardin over slow internet through a gateway or relay (Jardin itself is loopback;
  phones reach it through nixbox's relay, see `MOBILE.md`).
- `tests/ux_audit.js` — the measured UI audit: 6 viewports (320×568, 390×844, 430×932, 768×1024,
  1280×800, 2560×1440) × light/dark × 5 views (code list, project, code chat, new chat, settings
  open): layout overflow, tap-target sizes, accessible names, text contrast, ARIA state, reduced
  motion, streaming smoothness (long tasks, frame gaps, layout shift), image opening, the
  composer, and loading/error states on a slow link.
- `tests/test_session_didnt_answer.js` — a live reproduction of the "The session didn't answer"
  error with a real pi session (frozen with SIGSTOP), including what the agent actually
  received (§3.7).
- Follow-up probes for keyboard focus (real `Tab` presses), modal focus trapping, input font
  sizes, and the settings-panel flash (timeline below).

Environment: headless Chromium 161 (Playwright), the server built from this commit
(`cargo build -p jardin-server`, debug), pi 1.11.0 (`@earendil-works/pi-coding-agent`).

---

## 1. Headline results

| Question | Answer | Evidence |
|---|---|---|
| Is streaming smooth? | **Yes.** 40 incremental answer updates in ~660 ms (two runs: 657/663 ms), **0 long tasks, 0 layout shifts, worst frame gap 16.8 ms (60 fps), 0 frames over 50 ms** | `tests/ux_audit.js` smoothness |
| Is pagination smooth? | **No — a real bug.** "Show earlier history" yanks the reader down **446–6184 px** whenever the page boundary falls inside a work stretch; a **real pi conversation hits it on every page** | §3.1 |
| Does a phone load start clean? | **No — a real bug.** The settings panel **covers the screen for ~300–600 ms on every phone load** before vanishing | §3.2 |
| How does loading feel on slow internet? | **Bad.** Cold open to first turn: **295 ms lan → 7.8 s fast-3g → 30 s slow-3g → 45 s 2g**. The server reads pages in 6–11 ms; the payload is the bottleneck (1.23 MB uncompressed, no compression, terminal+math bundles eager) | §3.3, §5 |
| Any layout overflow? | **None.** `document.scrollWidth == innerWidth` at every viewport 320–2560, every view, both themes; zero right-edge protrusions | `tests/ux_audit.js` |
| Contrast / names / labels? | **Clean.** 0 contrast failures (WCAG AA) across all views × themes; 0 unnamed buttons/links; 0 images without alt; 0 unlabelled inputs | `tests/ux_audit.js` |
| Keyboard focus visible? | **Yes** — 2 px solid `:focus-visible` rings on every tabbed-to control; search field ring via `:focus-within` | follow-up probe |
| Reduced motion? | **Respected** — 0 animated elements under `prefers-reduced-motion: reduce` | `tests/ux_audit.js` |
| Tap targets? | **Mostly dense.** 2–4 controls under 24 px (WCAG 2.5.8 AA failures: 22×22 icon buttons); 17–86 controls in the 24–44 px band per view | §3.6 |
| Modal keyboard behaviour? | **Broken.** `aria-modal="true"` but **no focus trap** (Tab escapes to the background) and initial focus stays on `<body>` | §3.5 |
| "The session didn't answer"? | **Reproduced live** (§3.7): frozen agent + a message larger than the PTY buffer → the error at **10.1 s**, draft kept — and the "failed" message **is delivered anyway** on resume | §3.7 |
| Images in conversations? | Tool-result images open in 29–97 ms locally with **0 long tasks and at most 0.08 layout shift** (two runs: 0 and 0.082); but **user-message images cannot be viewed at all** (text chip only) | §3.4 |

---

## 2. What was checked, and how

**Static read (line-level).** All of `ui/app.js` (2858 lines), `ui/code.js` (1948),
`ui/codechat.js` (901), `ui/md.js`, `ui/app.css`, `ui/tokens.css`, `ui/index.html`, plus
`MOBILE.md`'s 20-point phone checklist re-verified against the current code (status in §6), and
the server paths involved in loading (`crates/code/src/lib.rs` `chat_page`/`conv_path`,
`crates/agents/src/piconv.rs` `page`, `crates/server/src/web.rs` headers).

**Dynamic, measured.** Everything in §1 and §3 was measured in Chromium against the real server;
the scripts are committed so each number can be re-derived:

```bash
node tests/bench_conversation.js target/debug/jardin --pi "$(which pi)" \
  --turns 250 --real-turns 10 --pages 8 --profile all --json /tmp/bench.json
node tests/ux_audit.js target/debug/jardin --json /tmp/ux.json --shots /tmp/shots
```

---

## 3. Findings

### 3.1 P0 — "Show earlier history" jumps the reader by up to a full page (deterministic)

**What.** When loading an earlier page of a stopped session's conversation, the view must stay on
what you are reading. It does when the node under the button is a message turn — and **jumps by
the height of the whole prepended page when it is a work group** (`cc-work`). In a real,
tool-heavy pi conversation the boundary is a work group on **every** page, so every click of
"Show earlier history" throws the reader down 446–2183 px (measured), losing their place.

**Evidence** (`tests/bench_conversation.js`, Chromium 1280×800, probe = first visible turn, px it
moved after the click; identical under all four network profiles, so it is content- not
timing-dependent):

| conversation | per-page drift (px) |
|---|---|
| mock, 1002 entries, images | `6171, 0, 5971, 0, 5967, 0, 6184, 0` |
| **real pi, 164 entries** (pi 1.11.0 wrote the file) | **`2183, 2058, 2183, 2183, 446` — every page** |

**Root cause.** `earlierPage()` anchors the scroll compensation on `button.nextElementSibling`
(`ui/codechat.js:325`) and applies it only `if (first?.isConnected && box.clientHeight)`
(`ui/codechat.js:328-329`). Work-group nodes are cached by their **first item's key**
(`group()`, `ui/codechat.js:589-611`); when the older entries being prepended extend the work
run at the boundary, that first key changes, `render()` builds a **new** group element, the old
one is disconnected, the guard skips the compensation — and `steadyScroll.settle()` cannot
recover either, because its anchor lived inside the replaced node and its key lookup
(`g:<first>`) no longer matches. With a `turn user` node under the button (the all-user-message
conversation `tests/test_scroll.js` uses), the node survives and the drift is 0 px — which is
why the existing test never caught this.

**Repro.** Open a stopped pi session with a tool-heavy conversation, scroll to the top, click
"Show earlier history"; or run the bench above and read the drift column.

**Suggested fix.** Anchor the compensation on a node that survives re-render (the first `.turn`
in view, or a keyed lookup like `steadyScroll`'s), or keep group identity stable across boundary
changes; at minimum, fall back to the keyed anchor when `first` is disconnected instead of
skipping. Add a regression test with a **mixed-role** conversation (the mock module makes this a
one-liner: `mock.linear({ turns: 60, images: true })`).

### 3.2 P0 — The settings panel covers the screen for ~300–600 ms on every phone load

**What.** On a phone (≤780 px), every full page load shows the Run settings / session panel
covering the whole screen, then it disappears. Measured timeline at 390×844 (fresh load of
`/#code`):

| t after navigation commit | `#app` class | `#settings` visibility | panel on screen |
|---|---|---|---|
| 51 ms | *(none yet)* | visible | **yes, full-width (340 px)** |
| 151 ms | `no-settings` | visible (transition pending) | **yes** |
| 300 ms | `no-settings` | visible | **yes** |
| 600 ms | `no-settings` | hidden | no |

**Root cause.** Three things stack:
1. `#settings` is visible by default in HTML/CSS; the `no-settings` class is only added by JS when
   `app.js` executes (`ui/app.js:2845`) — so the panel is on screen before any JS runs (the theme
   script in `ui/index.html` prevents a theme flash; nothing prevents this one).
2. `#settings` carries `transition: transform .25s, visibility .25s` (`ui/app.css:388`); a
   visibility transition keeps the element **visible until the transition ends**, so even after
   the class lands, the panel lingers ~250 ms.
3. At ≤780 px, `ui/app.css:1007` sets `#app.no-settings #settings { transform: none }`, so there
   is no slide-out animation — the panel just sits there and then pops away.

**Evidence.** The timeline above (probe script sampling computed style every ~150 ms), and the
audit screenshots taken within the window (`phone-light-codeList.png`, `phone-light-codeChat.png`,
`phone-light-newChat.png` all show the panel over the content). At 781–1180 px the same class
slides the panel out over 250 ms (`ui/app.css:389`), which reads as an intentional animation; at
≤780 px it is a flash-and-vanish.

**Suggested fix.** Hide `#settings` by default in CSS and only show it under
`#app:not(.no-settings)` (or set the class in the `index.html` pre-paint script, like the theme),
and drop `visibility` from the transition at ≤780 px. This is the first thing a phone user sees;
it is the opposite of "no edges".

### 3.3 P0 — Cold load on slow internet: 30 s (slow-3g), 45 s (2g) to the first turn

**What.** Opening a session cold — app shell plus first conversation page — measured end to end
(first turn drawn in the UI):

| profile | mock 1002 entries | real pi 164 entries | first chat page (server) |
|---|---|---|---|
| lan (loopback) | 298 ms | 261 ms | 9–11 ms / ~18 KB |
| fast-3g (1.6 Mbps, 150 ms RTT) | 7811 ms | 7806 ms | — |
| slow-3g (400 kbps, 400 ms RTT) | 30024 ms | 30012 ms | — |
| 2g (250 kbps, 300 ms RTT) | 45286 ms | 45282 ms | — |

The two conversations differ 6× in size yet load in the same time: **the cost is the app shell,
not the conversation.** The server reads every page in 6–11 ms (median 7–8 ms over 33 pages of
the 3.4 MB mock file); pagination in the browser costs 65 ms/page on lan, ~300 ms fast-3g,
~850 ms slow-3g, ~950 ms 2g — network-bound, as expected.

**Root cause.**
- **No compression anywhere.** `tower-http` is built with only `fs` and `set-header`
  (`Cargo.toml`); there is no `CompressionLayer` in `crates/server/src/web.rs`. The initial
  payload is **1,233,593 bytes raw → 325,926 bytes gzipped (3.8×)** across `app.js` (154 KB),
  `code.js` (136 KB), `codechat.js` (48 KB), `app.css` (82 KB), `katex.min.js` (273 KB),
  `xterm.js` (489 KB) and friends, plus 62 KB of fonts.
- **Eager bundles.** `ui/index.html` loads `katex.min.js` (273 KB) and `xterm.js` (489 KB) on
  every page, though KaTeX is only needed when an answer contains maths and xterm only for the
  terminal pane. ~760 KB of the 1.23 MB is deferrable.
- Static assets are served `Cache-Control: no-cache` (`crates/server/src/web.rs:78`) — a
  deliberate choice (comment: revalidate so an update never leaves an old script running against
  a new server). Revalidation makes *repeat* loads cheap (304s), but the *first* load still
  transfers everything uncompressed; compression and deferred bundles don't conflict with that
  policy.

**Evidence.** The table above; byte counts from the repo files and `gzip -c`; the 30 s slow-3g
load also reproduced in the audit's phone profile (`msToFirstTurn: 29682`, with the
"Reading the conversation…" status shown meanwhile — that part is good, see §4).

**One cold long message, measured separately** (a single 1 MB text block as the newest entry;
the server cuts page texts at 12,000 chars, `CUT` in `crates/agents/src/convmodel.rs:39`):

| measurement | lan | slow-3g | 2g |
|---|---|---|---|
| server first page | 20 ms, **12.5 KB** (988,035 chars cut) | — | — |
| cold open → first (cut) render | 286 ms | 29.5 s | 45.3 s |
| expand the full message ("Show all") | **167 ms** | **20.5 s** | **32.4 s** |

The expansion is exactly **one 1,000,218-byte HTTP fetch** of the full entry (verified per
target — no duplicate push), plus one **126–145 ms long task** while the UI markdown-renders
1 MB into the DOM. So on a slow link a single 1 MB message costs ~20–32 s to open (pure
network at 50/31 KB/s), and even on lan expanding it blocks the main thread ~130 ms.

**Suggested fix.** Add `CompressionLayer` (gzip, maybe brotli) for `/static` and API JSON; load
xterm only when the terminal pane is first shown and KaTeX only when a maths element appears;
consider `immutable` caching for the font/katex files that never change between deploys.

### 3.4 P1 — Images you send cannot be viewed in the chat view

**What.** A pi user message with an image attachment renders as a text chip — `🖼 image/png,
16 KB` — with **no way to open the image**. Tool-result images get a "Show the image" button that
fetches the full entry and renders it (`imageButton`, `ui/codechat.js:781-800`); user-message
images get nothing (`userNode`, `ui/codechat.js:459-470`, the chip at :469).

**Evidence.** `tests/mock_conversation.js` `linear({ images: true })` puts image blocks in user
messages and in `read` tool results; in the UI the former are inert text, the latter open
(measured: 97 ms lan / 2847 ms 2g for the real pi conversation's 71 KB image entry, 0 layout
shift). The data itself is available — `GET /api/code/sessions/{sid}/chat/{eid}` returns the
base64 — the UI simply never offers it for user messages.

**Suggested fix.** Render the same `imageButton` for user-message image blocks (the full-entry
fetch already works for any entry id).

### 3.5 P1 — Modals claim `aria-modal` but don't trap focus, and don't take it

**What.** `modal()` (`ui/app.js:2555-2573`) sets `role="dialog" aria-modal="true"`, handles
Escape, restores focus on close, and focuses the first input — but:
- **No focus trap.** With the Settings modal open, pressing Tab repeatedly moves focus **out of
  the modal into the background** (measured: escaped to `BUTTON.nav-item "Colab"` after tabbing
  past the last control). `aria-modal="true"` tells screen readers the background is inert; it
  isn't.
- **Initial focus can stay on `<body>`.** Measured with the prefs modal open:
  `document.activeElement` was `BODY` before any Tab — the initial-focus `setTimeout` found
  nothing to focus in that dialog's initial (skeleton) state.
- The backdrop closes on `mousedown` (`ui/app.js:2570`), while every other popover was moved to
  `pointerdown` (`watchPopover`, `ui/app.js:628-632`); on touch, synthesized mouse events arrive
  late, so tap-outside-to-close lags or misses (MOBILE.md #14 — fixed everywhere except here).

**Suggested fix.** Trap Tab within the topmost modal (and make the background `inert`), focus the
dialog itself (or its first control) on open even when the body is still loading, and switch the
backdrop to `pointerdown`.

### 3.6 P1 — Tap targets: a few under the 24 px AA minimum, many under 44 px

**What.** Measured per view at phone widths (390×844, touch):
- **Under 24 px (WCAG 2.5.8 AA failures):** `button.icon.small-icon` at **22×22** — "New project"
  and "New session in <project>" in the code sidebar/project page (2 per view, both themes).
  (The 13×13 checkbox *inputs* the audit also flags are wrapped in `label.toggle` whose span is
  the real target — not failures.)
- **24–44 px (below the 44 px Apple / 48 dp Android guideline):** 17 controls on the code list,
  81 on a code session chat (chips, `.small` buttons, nav items at 34 px, the brand link at 26 px
  high, fold buttons at 24×28). `@media (hover: none)` raises *some* icon buttons to 40 px
  (`ui/app.css:996-999`) — still under 44.

**Suggested fix.** Raise `.small-icon` to ≥24 px (AA) and consider 44 px minimums on
`(pointer: coarse)` for primary actions.

### 3.7 P1 — "The session didn't answer": reproduced live, and the "failed" message is delivered anyway

**What.** Sending a message from a running session's chat view can fail with the toast
**"The session didn't answer"** after ~10 s (`ui/code.js:1682` — a client-side timer on
requests over the session's terminal WebSocket). Reproduced live with a real pi session, the
real server, and the real UI in Chromium (`tests/test_session_didnt_answer.js`, all checks
pass):

| step | result |
|---|---|
| agent frozen (SIGSTOP) + small message | **no error** — the write fits the PTY input buffer, `done` arrives, draft clears (control) |
| agent frozen + 66 KB message | **toast "The session didn't answer" at 10,120 ms**, 67,500-char draft kept in the composer, console error stack at `ui/code.js:1682` |
| agent resumed (SIGCONT) | next message answered at once, no toast, draft clears |
| pi's own session file afterwards | user messages received: **sizes [29, 67526, 54]** — all three, **including the one reported as failed** |

**Mechanism.** The server answers `done`/`refused` only after `Term::write` returns
(`crates/server/src/term_ws.rs:133-140`); `Term::write` awaits a oneshot reply from the
session's writer thread (`crates/code/src/term.rs:318-343`), which does a **blocking
`write_all` to the agent's PTY** (`term.rs:128-141`). An agent that never reads its stdin
(frozen, hung, or dead with the PTY still open) plus a write larger than the PTY input buffer
blocks that thread forever → no answer → the browser's 10 s timer fires. Each session has
**one sequential writer thread**, so one blocked write also queues *all* later input to that
session behind it.

**The hazard.** The message the UI reported as failed **is delivered when the agent resumes**
(the blocked write completes late; the late `done` is dropped because the client already
forgot the request id). The UI keeps the draft and says "didn't answer", so the natural
response — pressing send again — **delivers the message twice**. The connection-closed path
at least warns "Check for delivery before resending" (`rejectPending`, `ui/code.js:1686`);
the timeout path says nothing about delivery being unknown.

**Suggested fix.** Server-side: bound the PTY write (non-blocking write with a timeout) and
answer `refused` with "the agent isn't reading its terminal" instead of hanging the request
(and the session's whole input queue). Client-side: word the timeout as "delivery unknown —
check the conversation before resending", not "didn't answer".

### 3.8 P2 — Smaller rough edges (each verified in code)

1. **"No such session" is a dead end.** An unknown `#code/<id>` renders only the text
   "No such session." (`ui/code.js:1219`) — no Retry, no link back to the list (measured:
   `retry: false`). Every other loading error in the app offers a Retry (`loadStopped`,
   `ui/codechat.js:300-303`).
2. **The code-session title is focusable but not keyboard-activatable.** `ui/code.js:251` gives
   the `h1` `tabindex="0"` and an `onclick` to rename, but no `onkeydown`; the chat title has
   `onkeydown` Enter (`ui/app.js:531-532`). Keyboard users can focus the session title and nothing
   happens.
3. **The code composer writes localStorage on every keystroke.** `ui/codechat.js:196`
   (`store(key, ta.value || null)` in the `input` handler) — a synchronous storage write per
   keystroke; the chat composer debounces the same thing by 250 ms (`saveDraftSoon`,
   `ui/app.js:1607`). Jank risk on low-end phones, and inconsistent with the chat side.
4. **WebSocket reconnect is a fixed 1500 ms retry with no backoff** (`connect()`,
   `ui/app.js:237-251`) — a down server means a retry storm at a constant rate.
5. **Transient wrong title during load.** The topbar is debounced 100 ms
   (`renderTopbarSoon`, `ui/app.js:502`); opening a session directly can show the placeholder
   title "Session" (`ui/code.js:250`) until the session list arrives. Self-corrects; noticed in
   screenshots.

---

## 4. What is verified good (measured, not assumed)

Balance matters in an audit; these were checked and pass:

- **Streaming is genuinely butter-smooth.** 40 incremental updates of a growing markdown answer
  (with code blocks): ~660 ms total across two runs, **0 long tasks (>50 ms), 0 layout shifts,
  worst frame gap 16.8 ms, 0 frames over 50 ms**. The design behind it (nodes kept and updated in
  place, `streamMd`/`patchChildren`, `ui/app.js:945-985`, `ui/codechat.js:474-505`) works.
- **Opening an image: 29–30 ms, 0 long tasks, layout shift 0–0.08** (mock, lan, two runs); real
  pi image entry 97 ms lan. Work rows build lazily on open and preserve their inner scrolls
  across rebuilds (`ui/codechat.js:659-680`).
- **No layout overflow anywhere**: `overflowPx = 0` at 320/390/430/768/1280/2560 × 5 views × 2
  themes; zero elements protrude past the right edge (the 45–55 "offenders" the probe lists are
  the closed left drawer, off-screen by design). MOBILE.md #1/#4/#20's overflow class is fixed.
- **Contrast: 0 WCAG AA failures** across every view in **both** themes — `tokens.css`'s claim
  ("every text colour reaches AA") holds under measurement, including `--faint` help text.
- **Accessible names**: 0 unnamed buttons/links, 0 images without `alt`, 0 unlabelled inputs;
  `#mode-seg` radios carry `aria-checked`; toasts are `aria-live="polite"`; the conversation's
  loading line is `role="status"` ("Reading the conversation…", seen on the slow-3g load).
- **Keyboard focus is visible**: real `Tab` presses show a 2 px solid `:focus-visible` outline on
  every control reached; the search field shows its ring via `.search:focus-within`
  (`ui/app.css:71`); toggles via `.toggle input:focus-visible + span` (`ui/app.css:309`).
- **Reduced motion**: under `prefers-reduced-motion: reduce`, **0 elements** have a running
  animation (`ui/app.css:406` kills them all).
- **Phone specifics from MOBILE.md now in place**: safe-area insets (`ui/app.css:1001-1027`) +
  `viewport-fit=cover`; inputs at 16 px on phones so iOS doesn't zoom on focus
  (`ui/app.css:1019`, verified computed); user-message actions visible without hover on touch
  (`ui/app.css:996-999`); popovers close on `pointerdown`; chat actions collapse into a "⋯"
  sheet; the pane switch is a single labelled toggle on phones (`ui/code.js:334-341`); the
  settings panel starts closed on phones (after the §3.2 flash); composer drafts survive view
  switches (measured); send is disabled when empty/stopped/asking (`ui/codechat.js:139-146`);
  text typed during a send is preserved (`ui/codechat.js:176-178`).
- **Terminal**: `minimumContrastRatio: 4.5` (`ui/code.js:1593`), font-load-aware cell measuring,
  touch key row.
- **Markdown rendering** escapes first and keeps only http(s) links with
  `rel="noopener noreferrer"` (`ui/md.js`); web images stay links (privacy), workspace images
  load lazy with an error explanation (`ui/codechat.js:555-575`).
- **Server loading path is fast**: first page 9–11 ms, earlier pages median 6–8 ms even on a
  3.4 MB / 1002-entry file (64 KiB backward block reads, `crates/agents/src/piconv.rs:488+`);
  security headers on every response (no-referrer, nosniff, XFO DENY, CSP frame-ancestors,
  no-store for API) (`crates/server/src/web.rs:72-95`).

---

## 5. Benchmark appendix — conversation loading, full numbers

Setup: real server (debug build), real UI in Chromium 1280×800; mock = 1002 entries / 3.37 MB
(linear, images every 4th turn, built in **191 ms** by `tests/mock_conversation.js`); real =
164 entries / 806 KB **written by pi 1.11.0 itself** (10 user turns, real bash/read/edit tool
calls, real PNG reads → real image blocks; generated in 7.6 s, cached for reruns). Pages are 30
entries (server `CHAT_PAGE`).

**Server-side page reads** (plain fetch, loopback): mock — first page 9 ms / 17.7 KB, 33 earlier
pages median 7 ms max 9 ms, 634 KB total; real — first page 11 ms / 18 KB, 5 pages median 8 ms,
93 KB total.

**Browser, cold open → first turn drawn, and per-page "Show earlier history":**

| conversation | profile | cold open | page ms (8 or 5 pages) | image open | drift px per page |
|---|---|---|---|---|---|
| mock 1002 | lan | 298 ms | 63,63,65,65,65,64,65,65 | 162 ms / 22.7 KB | 6171,0,5971,0,5967,0,6184,0 |
| mock 1002 | fast-3g | 7811 ms | 298–316 | 346 ms | same |
| mock 1002 | slow-3g | 30024 ms | 798–899 | 1344 ms | same |
| mock 1002 | 2g | 45286 ms | 897–1047 | 1346 ms | same |
| real pi 164 | lan | 261 ms | 80,65,65,65,65 | 97 ms / 71 KB | **2183,2058,2183,2183,446** |
| real pi 164 | fast-3g | 7806 ms | 231–299 | 830 ms | same |
| real pi 164 | slow-3g | 30012 ms | 548–814 | 2347 ms | same |
| real pi 164 | 2g | 45282 ms | 531–915 | 2847 ms | same |

Long tasks during cold open: **none** in any run; page errors: **none**. The drift column is
finding §3.1; the cold-open column is finding §3.3. Network profiles are the Chrome DevTools
presets (CDP `Network.emulateNetworkConditions`): fast-3g 1.6 Mbps/750 kbps/150 ms,
slow-3g 400 kbps/400 ms, 2g 250 kbps/50 kbps/300 ms.

---

## 6. MOBILE.md checklist — status re-verified

MOBILE.md is the original phone plan, not a bug list; REVIEW.md records implementations. Re-checking
each numbered item against this commit:

| # | Item | Status now |
|---|---|---|
| 1 | Chat top bar wider than screen | Fixed — overflowPx 0 at 320–430; actions in a "⋯" sheet |
| 2 | Status popover off left edge | Not reproduced (popover measured inside viewport) |
| 3 | Code-chat message bar overflow | Fixed — overflowPx 0 on code chat at 320–430 |
| 4 | Code top bar title squeezed | Improved — pane switch is one toggle on phones; title still truncates (by design, ellipsis) |
| 5 | Panel open after reload on phones | **Still broken differently — see §3.2 (flash on every load)** |
| 6 | Settings dialog cramped on phones | Modal measured: overflowPx 0; tab strip scrolls |
| 7 | Tables cramped on phones | Project page measured: overflowPx 0 at 320–430 |
| 8 | 15 px inputs → iOS zoom | **Fixed** — 16 px at ≤780/coarse (`ui/app.css:1019`), verified computed |
| 9 | Hover-only message actions | **Fixed** — `@media (hover: none)` shows them (`ui/app.css:996`) |
| 10 | Rail overlaps content on touch | Rail present; no overflow measured; overlap not re-measured |
| 11 | Small touch targets | **Partially** — some 40 px minimums on touch; 22 px icons remain (§3.6) |
| 12 | No safe-area handling | **Fixed** — `env(safe-area-inset-*)` throughout (`ui/app.css:1001-1027`) |
| 13 | Keyboard covers composer on iOS | Addressed — `visualViewport` → `--visible-h` (`ui/app.js:258-270`), `interactive-widget=resizes-content`; not device-tested here |
| 14 | mousedown close on touch | **Fixed** for popovers/settings; **modal backdrop still mousedown** (§3.5) |
| 15 | Composer note takes two lines | Not re-measured |
| 16 | Shortcuts without touch equivalent | Unchanged (documented trade-offs) |
| 17–20 | Landscape/tablet/desktop polish | No overflow measured at any tested size; #20's hidden-panel overflow fixed (`overflow: clip`, `ui/app.css:994`) |

---

## 7. Recommended order of work

1. **§3.1 pagination jump** — the worst smoothness bug; deterministic, real-conversation
   repro, small fix surface (`ui/codechat.js:325-329` + a mixed-role regression test).
2. **§3.2 phone panel flash** — first impression on every phone load; CSS/inline-script fix.
3. **§3.3 slow-link cold load** — compression + deferred xterm/katex; the difference between
   45 s and a few seconds on 2g.
4. **§3.4 user-image viewer**, **§3.5 modal focus trap**, **§3.6 22 px buttons**,
   **§3.7 the "didn't answer" timeout** (server-side write bound + honest client wording) —
   functional/a11y gaps with known fixes.
5. §3.8 polish items as time allows.

All measurements above are reproducible with the committed scripts; the mock module turns any
conversation shape (size, images, roles) into a 200 ms setup.
