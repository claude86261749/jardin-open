# Jardin UX audit — findings, reproductions, and fixes

**Scope.** A measured audit of the web UI (`ui/`) and the conversation-loading & live-session
paths (`crates/server`, `crates/code`, `crates/agents`). Every finding below cites measured runs
and `file:line` references, and tracks the fixes applied on this branch.

**Tools added/updated in this branch** (zero npm dependencies; Chromium driven over raw CDP via
`tests/cdp.js`, matching `tests/test_code_ui.js`):

- `tests/cdp.js` — minimal zero-dep Chromium DevTools Protocol driver with CDP network presets
  (`lan`, `fast-3g`, `slow-3g`, `2g`), request byte accounting, and key dispatch.
- `tests/mock_conversation.js` — reusable mock pi conversations (linear, mixed roles, procedural
  PNGs) and one-call stopped-session setup.
- `tests/bench_conversation.js` — benchmarks real pi conversations, mock conversations, and a
  cold 1 MB cut message (`--long-msg`) across network profiles, reporting wire bytes, encodings,
  per-page delta bytes, and scroll-anchor drift.
- `tests/ux_audit.js` — measures 6 viewports × light/dark × views (overflow, tap targets,
  accessible names, alpha-composited contrast, right-hand `#settings` panel, Settings modal focus
  trap), keyboard focus rings, reduced motion, accumulating markdown/code/math streaming (with
  lazy KaTeX), user-image opening, slow-3g phone load, and bad-session recovery.
- `tests/test_session_didnt_answer.js` — live regression tests with a real `pi` session in
  `jardin-pi-sandbox`: lazy `xterm.js` loading + `?pty=0`, TCP-throttled `slow-3g` send latency
  (no head-of-line blocking), half-open/blackholed WebSocket detection & reconnect, and bounded
  server PTY writes (SIGSTOP + >64 KB write cancelled before Enter).

Environment: headless Chromium 158 (over CDP), `jardin-server` debug build (`cargo build -p
jardin-server`), `pi` 1.10.0 (`@earendil-works/pi-coding-agent` from `nix develop`).

---

## 1. Before / After summary

| Area | Before (`c591e4c`) | After (this branch) |
|---|---|---|
| Cold `GET /api/code` | **6,463–10,582 ms** (`agy` binary hashed synchronously on request thread) | **11–81 ms** (hashed off-thread at startup, pushed via `code_agy` UI event) |
| Cold open wire bytes | **1,335,601 B** (uncompressed, eager `xterm.js` + `katex.min.js`) | **190–193 KB** (7× smaller: Brotli/gzip + lazy `xterm.js` and `katex`) |
| Cold open, `lan` (real pi 10 turns) | 7,036 ms (blocked by `/api/code`) | **363 ms** |
| Cold open, `fast-3g` (real pi 10 turns) | 7,879 ms | **1,974 ms** (4.0× faster) |
| Cold open, `slow-3g` (real pi 10 turns) | 29,623 ms | **6,332 ms** (4.7× faster) |
| Cold open, `2g` (mock 250 / real pi 10) | ~45,282 ms (audit baseline) | **7,589–8,474 ms** (5.3× faster) |
| Pagination scroll drift (real pi) | **1,291 / 0 / 222 px** (audit: 446–2,183 px on every work-group boundary) | **0 / 0 / 0 / 0 / 0 px** (every page, mock and real pi) |
| Phone `#settings` panel flash (390×844) | Visible ~300–600 ms on every phone load | **`noSettings: true`, `visibility: hidden`, `transition: none`** before first paint |
| Half-open / blackholed `/ws/term` | Misleading **"The session didn't answer"** at **10,122 ms**; message delivered anyway | Detected by liveness ping at **6.5 s**, reconnects, warns to check delivery |
| Slow-3g TCP link (50 KB/s) chat send | Single unbounded WS FIFO (control frames queued behind PTY output) | Separate `ctrl_tx` + biased `PtyQueue` (16 KB chunks, `?pty=0` in chat view); send accepted in **225–324 ms** |
| Frozen agent (`SIGSTOP`) + 66 KB paste | Writer thread blocked indefinitely; 10 s client timeout; duplicate Enter on resume | Server write times out at **6.1 s**, returns explicit refusal, cancels before Enter (`[45,47,42]`) |
| User-message images | Inert text chip only | Same `imageButton` viewer as tool-result images (verified 216 ms decode) |
| Modal keyboard / touch | No Tab trap, background not `inert`, `onmousedown` backdrop | Tab focus trap, `#app.inert = true`, `onpointerdown` backdrop, fallback focus on dialog |
| Small icon buttons (`.small-icon`) | 22×22 px (< 24 px WCAG 2.5.8 AA) | `min-width: 24px; min-height: 24px` |
| P2 rough edges | Dead-end "No such session", title missing Enter, sync `localStorage` draft write, fixed 1500 ms `/ws/ui` retry | Retry + Back buttons, Enter/Space title rename, 250 ms debounced draft write, exponential backoff reconnect |

---

## 2. Findings and fixes in detail

### 2.1 P0 — Cold `GET /api/code` stalled 6.5–10.6 s hashing `agy` (discovered during reproduction)

- **Root cause.** `Code::agy()` (`crates/code/src/lib.rs`) read and SHA-256-hashed the entire `agy`
  binary synchronously while holding `agy_check`'s mutex on the first `GET /api/code` request.
  Because `ui/code.js` waits for `api/code` before rendering any code route, every fresh server
  start stalled the UI on `"Loading sessions…"` for **6.5–10.6 s** (debug build).
- **Fix.** Pre-hash `agy` on a background thread at `Code::new()` and broadcast a `code_agy` UI
  event when complete. `overview()` calls non-blocking `agy_for_overview()`, returning a
  `checking: true` placeholder until the hash finishes. Cold `GET /api/code` dropped to
  **11–81 ms**.

### 2.2 P0 — "Show earlier history" scroll jump on work-group boundaries

- **Root cause.** `earlierPage()` (`ui/codechat.js`) anchored scroll compensation on
  `button.nextElementSibling` and skipped compensation when it disconnected. When prepended
  entries merged into the boundary `cc-work` group, `items[0].key` changed and replaced the node.
  The `button.previousStart` path also had no scroll compensation at all.
- **Fix.** Added `withSteadyPrepend(owner, fn)` in `ui/codechat.js` (used by both `earlierPage()`
  and `previousStart`), anchoring on surviving `.turn`, `details.cc-thinking-block`, or `.cc-step`
  nodes with fallback lookup by `data-key` / `data-id`. Verified **0 px drift** across all 6 mock
  pages and all 5 real `pi` pages.

### 2.3 P0 — Phone `#settings` panel flash on load

- **Root cause.** `#settings` was visible by default until `app.js` executed, and had
  `transition: transform .25s, visibility .25s` plus `transform: none` at `≤780 px`.
- **Fix.** Added an inline pre-paint script in `ui/index.html` right after `<div id="app">` to
  apply `no-settings` immediately (matching the theme script), and set `transition: none` and
  `visibility: hidden` for `#app.no-settings #settings` at `≤780 px` / `(pointer: coarse)` in
  `ui/app.css`.

### 2.4 P0 — Cold load payload on slow links (30–45 s → 6.3–8.5 s)

- **Root cause.** No HTTP compression (`tower-http` lacked `compression-gzip` / `compression-br`),
  no immutable caching for vendored libraries/fonts, and eager parser-blocking `xterm.js` (489 KB)
  + `katex.min.js` (273 KB).
- **Fix.**
  - Enabled `compression-gzip` and `compression-br` in `Cargo.toml` and attached
    `CompressionLayer::new()` in `crates/server/src/main.rs`.
  - Set `Cache-Control: public, max-age=31536000, immutable` for `/static/katex/`,
    `/static/xterm/`, and `/static/fonts/` in `crates/server/src/web.rs` while keeping `no-cache`
    for app JS/CSS.
  - Lazy-loaded `katex` on demand in `ui/app.js` (`loadKatex()`) only when `.math[data-tex]`
    appears, and lazy-loaded `xterm.js` / `addon-fit.js` in `ui/code.js` (`loadXterm()`) only
    when opening the Terminal pane or account sign-in terminal.

### 2.5 P1 — "The session didn't answer" & duplicate-delivery hazard

The original audit only reproduced the contrived case (`SIGSTOP` + >64 KB write to fill the Linux
PTY buffer). This branch reproduces and fixes all three real causes:

1. **Half-open / blackholed WebSocket (most common on phones).** Neither side sent keepalive
   pings on `/ws/term/{sid}`, so a dead socket after phone sleep or relay drop stayed `readyState
   === OPEN` and hit the 10 s timeout (`"The session didn't answer"`) while the message may
   already have been delivered (reproduced live via TCP blackhole proxy at **10,122 ms**, with
   `pi` actually receiving `"are you still there?"`).
   - **Fix.** Server sends WebSocket `Ping` every 15 s and answers JSON `{"type":"ping"}` with
     `pong` (`crates/server/src/term_ws.rs`). Client probes with `ping` every 15 s, on
     `visibilitychange`/`online`, and **3 s** into any pending request; on timeout (3.5–4 s) it
     closes and immediately invokes `ws.onclose?.()` to reconnect and warn to check delivery
     before resending. Verified detection at **6.6 s**.
2. **Head-of-line blocking between bulk PTY output and control frames.** Raw binary PTY output,
   `steps`, and `done`/`refused` previously shared a single unbounded FIFO channel, and
   `serve()` awaited `send_message()`/`choose()`/`submit()` serially.
   - **Fix.** Split `ctrl_tx` (high-priority JSON) from a bounded coalescing `PtyQueue` (16 KB
     chunks, 2 MB cap) using biased `tokio::select!`. Chat view connects with `?pty=0` to skip
     raw PTY scrollback/output entirely until switching to Terminal (`{"type":"pty","on":true}`).
     Input/message/choose handlers run via `tokio::spawn`.
3. **Unbounded blocking PTY write when an agent wedges (`SIGSTOP` + >64 KB).**
   - **Fix.** `Term::write` / `Term::write_alarm` (`crates/code/src/term.rs`) now enforce a 6 s
     `WRITE_TIMEOUT`, write in 4 KB chunks checking an `AtomicBool` cancel flag, and abort before
     sending Enter (`\r`). Resuming the frozen agent no longer silently submits the timed-out
     oversized message.
4. **Honest client timeout wording.** The 10 s fallback error in `ui/code.js` now says:
   `"The session didn't answer in time. Check the conversation before resending — it may still have been delivered."`

### 2.6 P1 & P2 UX fixes

- **User-message images (`ui/codechat.js`).** User messages with image blocks now render inline
  once loaded or offer the same `imageButton` (`Show the image`) as tool results.
- **Modal focus trap & touch backdrop (`ui/app.js`).** `modal()` now sets `#app.inert = true`
  while open, traps `Tab`/`Shift+Tab` within the topmost dialog, focuses the dialog itself as a
  fallback if no focusable input exists, and closes on `onpointerdown` instead of `onmousedown`.
  (Note: the earlier audit claim about desktop initial focus staying on `<body>` was inaccurate —
  `.row .primary` `Close` is synchronously in the DOM on desktop; touch intentionally skips
  auto-focus.)
- **Tap targets (`ui/app.css`).** Raised `button.icon.small-icon` to `min-width: 24px; min-height: 24px`.
- **P2 rough edges.**
  - `"No such session."` (`ui/code.js`) now includes `Retry` and `Back to sessions` buttons.
  - Code-session topbar title (`ui/code.js`) handles `Enter` / `Space` to rename.
  - Code composer draft writes (`ui/codechat.js`) are debounced by 250 ms and flushed on leave /
    send / `beforeunload`.
  - `/ws/ui` reconnect (`ui/app.js`) uses exponential backoff (1.5 s → 15 s cap).

---

## 3. Benchmark appendix (after fixes, `tests/bench_conversation.js`)

| conversation | profile | cold open | wire bytes | enc | xterm/katex | page median | drift px | extra |
|---|---|---|---|---|---|---|---|---|
| mock 1002 | lan | 386 ms | 191,301 B | br | false/false | 112 ms | `0,0,0,0,0,0` | image 178 ms |
| mock 1002 | fast-3g | 1,949 ms | 191,301 B | br | false/false | 246 ms | `0,0,0,0,0,0` | image 290 ms |
| mock 1002 | slow-3g | 6,355 ms | 191,301 B | br | false/false | 529 ms | `0,0,0,0,0,0` | image 809 ms |
| mock 1002 | 2g | 7,589 ms | 192,919 B | br | false/false | 463 ms | `0,0,0,0,0,0` | image 959 ms |
| real pi 164 | lan | 363 ms | 191,982 B | br | false/false | 111 ms | `0,0,0,0,0` | image 136 ms |
| real pi 164 | fast-3g | 1,974 ms | 191,982 B | br | false/false | 261 ms | `0,0,0,0,0` | image 492 ms |
| real pi 164 | slow-3g | 6,332 ms | 191,982 B | br | false/false | 522 ms | `0,0,0,0,0` | image 1,527 ms |
| real pi 164 | 2g | 8,474 ms | 191,982 B | br | false/false | 474 ms | `0,0,0,0,0` | image 2,062 ms |
| cold 1 MB msg | lan | 422 ms | 190,036 B | br | false/false | — | — | expand 642 ms / 441 B br |
| cold 1 MB msg | fast-3g | 1,931 ms | 190,036 B | br | false/false | — | — | expand 560 ms / 441 B br |
| cold 1 MB msg | slow-3g | 6,038 ms | 191,656 B | br | false/false | — | — | expand 859 ms / 441 B br |

---

## 4. Verification commands

```bash
nix develop -c cargo build -p jardin-server
nix develop -c cargo test -p jardin-code -p jardin-server
nix develop -c node tests/test_md.js
nix develop -c bash -c 'node tests/test_session_didnt_answer.js target/debug/jardin "$JARDIN_PI"'
nix develop -c node tests/ux_audit.js target/debug/jardin
nix develop -c bash -c 'node tests/bench_conversation.js target/debug/jardin --pi "$JARDIN_PI" --turns 250 --real-turns 10 --pages 6 --profile all --long-msg'
```
