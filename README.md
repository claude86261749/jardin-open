# Jardin

A local chat UI for Google AI Studio and the Gemini app, and coding agents (agy, pi) in
sandboxes of their own. Everything runs on your computer: a Rust server keeps your chats,
settings, repositories and code sessions; the sites only ever see Temporary chats, driven by a
Firefox extension; and **every input a coding agent receives comes from you**.

Jardin began as AI Studio Local, a Python server; this is its Rust port (from as-plugin's
`pi-sessions` branch), in the `jardin-open` repository. The extension, the web UI and the data
folder's layout are the same; the server was rewritten, the holes a review found were closed
(below), and the UI wears jardin.dev's palette and dithering.

```
browser UI  http://127.0.0.1:8787   (signed in: the link the server prints)
      ⇅  HTTP + WebSocket
jardin       Rust: axum + SQLite. chats, queue, retries, batches, tools, GitHub, code sessions
      ⇅  WebSocket (/ws/bridge, paired with a token)
extension/   Firefox extension, keeps no state; drives AI Studio, the Gemini app, Colab
      ⇅
code sessions: agy behind its guard, pi in a network namespace of its own, both in bubblewrap
```

## Screenshots

| Light | Dark |
| --- | --- |
| ![Code sessions in light mode](docs/screenshots/code-light.png) | ![Code sessions in dark mode](docs/screenshots/code-dark.png) |

Code sessions with a project's conversation, agent reasoning and tool work, and the session panel.

A code session in its terminal view:

![Code session terminal](docs/screenshots/code-terminal.png)

## Running it

```bash
nix run .#serve
```

The server prints a sign-in link, `http://127.0.0.1:8787/?key=…`, and writes it to
`<data>/signin-url`. Open it once in the Firefox that has the extension: it signs that browser
in (a cookie) and pairs the extension. For development, start Firefox with the extension loaded
temporarily, in a profile of its own (it opens the sign-in link when the server has written it):

```bash
nix run .#plugin
```

Data lives in `~/.local/share/jardin/server` (`JARDIN_DATA` moves it; the data folder of the
Python version, AI Studio Local, works as it is: the database and folders have the same layout). Project folders
live under `<data>/projects` by default; `JARDIN_PROJECT_ROOTS` (colon-separated paths) adds more locations to pick
from when making a project, e.g. a second disk (`/data/jardin/projects` on nixbox); a missing extra root is shown as
unavailable rather than stopping the server. `nix develop` gives a shell with Rust and everything the server runs.

The extension installs for good once signed by Mozilla as "unlisted": `nix run .#sign` with
your AMO API credentials in `WEB_EXT_API_KEY` / `WEB_EXT_API_SECRET`, then install the `.xpi`
from `./dist`. `nix run .#lint` runs AMO's checks.

## What you can count on

### Coding agents are driven by you

A code session runs agy (Google's Antigravity CLI) or pi in a terminal of its own. The app
**never types into it on its own**: it never sends a prompt, never answers a question for you,
never starts or resumes a session, and never retries one. The one exception is an **alarm you
set**: your message, pasted at the times you chose, behind a preamble that says so. (And pi
sessions you connect to each other message each other by themselves: see *Connected pi sessions*.
Their messages don't go through the terminal and are never taken for yours.)

- **Only your input reaches the agent.** The agent's terminal accepts one kind of value,
  `HumanInput` (crates/provenance), which can't be built, copied or read from JSON anywhere in
  the server except the terminal WebSocket, where each frame a signed-in browser sends (a key,
  a paste, the chat view's Send, a click on one of the agent's options) becomes one input. A
  test fails the build if any other file can make one.
- **Every input is recorded.** Each session keeps `inputs.jsonl` (outside the sandbox): when,
  what kind, how many bytes and their SHA-256, which browser tab, and the start of a message
  (never of keystrokes, which may be a password). Each line carries the hash of the one before,
  so a line changed or removed later shows. *Input log* in the session's top bar shows it.
- **What the agent received is checked against it.** agy's log and pi's session file record the
  agent's inputs. Any that no input of yours accounts for (something else typed into the agent:
  a pi extension, a program in the sandbox) is listed as a warning, with a badge on the session.
- **Alarms are yours, and say so.** In the session's panel you can set a message for the agent
  to get after N minutes, once, a set number of times, or repeating until turned off, while the
  session runs (even while it works; not while agy shows a question, where an Enter would answer
  it). Setting one is your input, recorded in `inputs.jsonl` with its exact text and schedule; the
  server keeps only when to fire. Each time, it reads the alarm back from that line (its hash as
  written, the chain intact past it) and pastes only that text, after `[Automatic alarm from Jardin,
  set by the user on …; repeats every N minutes …; not typed just now]`. Each firing is recorded as
  an alarm, pointing at the line that set it, and the check above counts it as yours. A changed line
  turns the alarm off.
- **Pi background tools, 300s non-blocking limit, and one-shot agent timers** (`agents/pi_background.ts`).
  Pi can run any tool (shell/bash, Google Drive, Exa, Colab MCP, etc.) in the background via
  `bg_run` (plus `bg_list`, `bg_status`, `bg_cancel`) with no job/timer count cap, and automatically
  receives a custom message when a background job finishes (waking pi if idle; deferred cleanly
  while context compaction is running). Any foreground tool running longer than 300 seconds is
  automatically moved to the background and notifies the agent immediately so nothing blocks past
  300 seconds. Pi can also schedule non-blocking, one-shot (non-repeating) self-timers between
  1 minute and 2 hours via `timer_set` (`timer_list`, `timer_cancel`), delivered as clearly labelled
  extension messages (never user input). State and truncated output files persist on disk in
  `state/pi-live/background.json` and `state/pi-live/bg-output/` so active timers (rescheduled or
  fired on resume), interrupted-job notices, deferred wakeups, and read-only UI observability survive
  pi and server restarts. Every image returned by a background tool is strictly re-encoded to WebP
  quality 80 (omitted with a notice if conversion fails), matching `pi_images.ts`.
- **Long messages arrive whole.** The old server wrote without waiting and dropped what didn't
  fit; a long message reached the agent cut off.
- **What a session runs with is declared**, under *Runs with*: agy approves its own actions
  (`--dangerously-skip-permissions`: your choice for these sessions; the sandbox is the
  boundary), the folder it trusts, its own terminal sandbox off (it runs in ours), its network,
  the ports it may reach, whether it may use this computer's Nix, its MCP servers.
- **GitHub is for trusted sessions only.** Jardin stores the OAuth App sign-in on the server.
  An enabled sandbox can request the actual OAuth token through its socket for an attached
  repository. This is **not** a per-repository or branch-scoped token. Its GitHub permissions
  follow the OAuth grant. `pr merge` requires `--asked`, the agent's record of your request,
  not independent proof of approval; `pr status` lists all pull requests in the attached
  repositories and `pr close` can close any of them. Use GitHub branch protection for enforced review.
  GitHub and Exa are opt-in for new sessions in the UI and HTTP API. This does not revoke
  existing grants. Review existing sessions and stop/restart after changing their switches.
- **Only you connect sessions.** pi sessions talk to each other only over connections you made in
  the app, and only while you keep them (below).

What this can't promise: that the person at the browser isn't a script of your own.

### Sandboxes have no hidden ways out

A review of the old server found ways out of the sandboxes; each is closed, and what the agent
is meant to be able to do is kept:

| Was | Now |
|---|---|
| agy's guard forwarded anything that wasn't Google, including `127.0.0.1`: the agent could call this server's API, type into any session, merge pull requests, or run code outside every sandbox | The guard refuses this computer and the local network (it resolves a name once and connects to the address it checked), and the API needs a sign-in no sandbox has |
| The API trusted any request without an `Origin`; the extension's socket any client claiming to be an extension | Sign-in (cookie, or a Bearer key for scripts), and the extension pairs with a token only a signed-in page has |
| The guard decided on the `Host` header, so a request for Google's telemetry with another name in `Host` went through | It decides on where the connection goes; a `Host` that doesn't match is refused |
| The server followed symlinks the agent planted in folders it can write (`.pr`, agy's state, pi's account folder, the project folder): it could write files anywhere you can, read your files into the agent's instructions, or hang on a FIFO | Those folders are read and written one name at a time without following symlinks, only regular files, with size caps |
| pi shared this computer's network: this server, every local service, and the desktop's X11 and D-Bus sockets | pi has a network namespace of its own (pasta): the internet, and only the ports on this computer its account lists (local model servers) |
| `GET /api/repos/{name}/log?ref=--output=…` on the old server's git store overwrote any file | Refs and branches can't be options to git; that store has since been replaced by GitHub clones |
| The Nix daemon socket was a way to the network outside the guard nobody was told of | Declared on every session; Settings › Code can turn it off |

agy's telemetry stays off, as before: the guard holds everything you or the agent write until
agy's own check of your account says telemetry is off, uploads never leave, switching it on is
refused, and only the agy build its rules were checked against runs (by sha256).

**A machine's GPU queue.** Where the server is given `JARDIN_GPUQ` (the `gpuq` command of nixbox's
GPU queue), both sandboxes get the queue's socket (`/run/gpuq`) and that command, and an agent runs
GPU work with `gpuq run -- COMMAND`. The queue knows the caller by the server's systemd unit, and runs
each job in a sandbox of its own, with the GPU, the project folder it was started from, and no
network, so it is no way around agy's guard. Without `JARDIN_GPUQ`, nothing of it is there.

### Google Drive and Colab for pi, with access tokens only

A pi session can have **Google Drive** (Jardin's tools: search, list, read, download, upload,
new folder) and **Colab** (Google's own MCP server, `colaboratory.googleapis.com/mcp`) on.

- **You give the sign-in in the UI, nowhere else.** Settings › Accounts › Google: paste what
  `rclone authorize "drive"` prints (or a remote as `rclone config show <remote>` prints it, or
  agy-example-flake's Colab credential, or a refresh token), with its OAuth client if it has one of
  its own (else rclone's). The server asks Google once with it before keeping it, shows what it
  allows (Drive: every file, read only, or the app's files; Colab), and keeps it in its database.
  No API answer, page, event or log shows it again; it can be replaced or removed, not read back.
- **The refresh token never leaves the server.** Access tokens are made from it when needed, kept
  in memory until five minutes before they expire, and handed out. **Access token** gives you one,
  to use elsewhere for its hour.
- **A session gets access tokens, and only from its own socket.** While a pi session with Drive or
  Colab on runs, the server listens on a socket of that session's (mode 0600), mounted read-only in
  its sandbox alone (`/run/jardin/google.sock`). It answers only for the services that session has
  on, a few small requests at a time, and closes when the session stops. pi's extension for it
  (`agents/pi_google.ts`, mounted read-only, loaded only then) keeps tokens in memory: no token is
  written to a file the session can see. Each token handed out is logged in the session's folder
  (`google.jsonl`, outside the sandbox): when, which service and sign-in, until when; never the token.
- **What a token can do is what the sign-in allows, for an hour.** The agent can read it (it runs
  in the same sandbox as pi), and Google can't call back one access token alone (revoking it
  revokes the sign-in). A read-only sign-in gets only the tools that read; for less than every
  file, connect an rclone remote made with `scope = drive.readonly` or `drive.file`.
- **On or off, by you.** Settings chooses the sign-in each service uses and whether new pi sessions
  start with it on (off unless you say). Each session has its own Drive and Colab chips (from its
  next start) and declares them under *Runs with*; one with a service on but no sign-in for it
  doesn't start, and says why. In pi, Colab is an MCP server (`/mcp`) and Drive's tools can be
  left out with pi's own `defaultTools`.
- pi follows its own rules for both: Colab is registered with `pi.registerMcpServer` and
  `auth: { provider }`, which asks for the token on every call (so a new one applies without
  reconnecting); Drive's tools with `pi.registerTool`, in a `drive` namespace, marked read-only or
  not. The extension sends no messages: what the agent receives is still only yours.
- Removing a sign-in here doesn't revoke it at Google: rclone, or wherever it came from, keeps
  working.

### Gated previews for Pi (nixbox)

When the host supplies `/run/jardin-forward.sock`, Pi code sessions have a `forward` tool.
Start an HTTP server on `127.0.0.1` serving only the intended preview, keep it running, and
call `forward` with `{ "port": 5173 }` (or its actual port). Never serve the project root,
credentials or private data. A successful registration returns an HTTPS URL for a signed-in
browser, not proof the page rendered. People with access through the browser gate can use it.
Failures (including no free name) are tool errors. Repeat the same request to recover its URL.
Stop the listener or Pi to end it. Closing a browser tab does not stop Pi.

This needs both nixbox's preview broker and the updated `jardin-pi-sandbox`; no new network
listener runs on the host. A machine without the broker has no tool. After deployment start a
new session or stop/resume an existing one to pick up the socket and extension.

### Exa Lite web search for pi

Pi sessions with Exa enabled get `exa_search` (`agents/pi_exa.ts`) when a key is saved in
Settings › Code (*Exa search API key*, from dashboard.exa.ai/api-keys). The server keeps the key
in its database and never shows it back. It calls Exa's Search API with `type: "lite"` (fast,
cached, no live crawl) and `contents: { highlights: true }`, and returns ranked titles, URLs,
dates and highlights. The tool is read-only and never sends messages to pi. A running pi session
gets the key from its next start in its sandbox's environment so pi's extension can call Exa
directly; an agent can read it, so use a key with limits you're comfortable with. Without a saved
key, the extension adds no tool.

### Connected pi sessions

pi sessions you connect can message each other, so agents working on different parts of a
project can ask and answer each other.

- **Only you connect them**, in a session's panel (*Connected sessions* › *Connect…*), whether they
  run or not; a connection works both ways and takes effect at once, also for sessions that
  already run. An agent only ever learns of the sessions you connected to its own. *Disconnect*
  ends it, and deletes the messages between them.
- **A message reaches the other agent by itself.** Each running pi session has a socket to this
  server of its own (mode 0600, mounted read-only only in its sandbox, at
  `/run/jardin/jardin.sock`, closed when it stops): it answers only for that session, only over
  its connections (and Google's tokens, above). pi's extension for it (`agents/pi_sessions.ts`,
  read-only) waits there and adds each message to the conversation as a message from that
  session, never as yours: it starts a turn if the agent is idle, and arrives at its next step if
  it's working. A stopped session gets its messages when it starts. Replies go with the agent's
  `session_send` tool; `session_peers` lists the connected sessions; both are on only while there
  is a connection, and the system prompt names the connected sessions.
- **They're messages from another agent, and say so**: labelled with the session they came from,
  kept by pi as messages of that extension (not as user messages, so the input check above never
  takes them for yours), shown in the chat view as *Message from “…”*, and the agent is told to
  weigh them as a colleague's and to ask you before doing anything one asks that you wouldn't
  expect.
- **Two agents can't keep each other running without you.** A session is woken by at most 25
  deliveries since your last input to it (a message, a key, an alarm of yours); after that its
  messages still arrive, for its next turn, and its panel says so until you write to it.
- **Bounded**: a message is at most 32 KB, without control characters; a session sends at most 30
  a minute, and at most 200 wait undelivered for another. You read everything between two
  sessions in the app (*Messages*), with whether each was taken.

## The rest

The chat side works as the Python version's did: chats on AI Studio or the Gemini app in Temporary
chats, hot tabs and replay, retries with backoff, usage limits per account, function calling
answered by the server (your Python tool files, a shell sandbox, a headless browser), batches,
skills, files, the reader, Colab's compute units. Code mode has projects (their folders keep the
GitHub clones the project works on), pull requests opened on GitHub through Jardin's own OAuth
App connection (see the credential scope above), agy and pi accounts, per-session switches for
Jardin's own features (Google Drive, Colab, Exa search, connected sessions, GitHub), and Jardin's
skills (the same library chats use; a pi session keeps a copy from when it starts). The Python version's
README (as-plugin) describes the chat side in detail; it applies here as written.

## The code

| Crate | What |
|---|---|
| `crates/core` | Errors as the API answers them, ids, time, the UI event hub, the seams between crates |
| `crates/store` | SQLite: one connection, versioned migrations per module that accept the old schema |
| `crates/provenance` | `HumanInput`, the input ledger, the check of what an agent received |
| `crates/code` | Code sessions: agy and pi, projects, accounts, the terminal, a pi session's socket, connected sessions |
| `crates/guard` | agy's guard: the egress proxy, its policy per verified agy build (`policies/`) |
| `crates/agents` | Reading agy's log, screen and conversation file, pi's session and live files |
| `crates/github` | GitHub's OAuth App sign-in, the token kept on the server, REST calls for pull requests, and the session socket's GitHub routes (push credential, `pr`) |
| `crates/skills` | Jardin's skills library (`SKILL.md` files in `skills/`): snapshots for chats and code sessions |
| `crates/chat` | Chats: the store, the runner, the providers (AI Studio, the Gemini app), batches |
| `crates/pages` | Reading AI Studio's and the Gemini app's answers into Markdown |
| `crates/bridge` | The extension's WebSocket protocol |
| `crates/tools` | Function calling: tool files, the shell sandbox, the browser |
| `crates/colab` | Colab's compute units and runtimes |
| `crates/google` | Google sign-ins, access tokens made from them, what a pi session's socket answers about them |
| `crates/dither` | The UI's 1-bit dithered art |
| `crates/server` | The `jardin` binary: HTTP, WebSockets, sign-in |
| `sandbox/` | The sandbox launchers (built by the flake), the agent's `pr` tool and git's credential helper (`git-credential-jardin`) |
| `extension/`, `ui/`, `agents/pi_*.ts` | The Firefox extension, the web UI, pi's extensions: what pi is doing (`pi_live`), connected sessions (`pi_sessions`), Google Drive and Colab (`pi_google`), Exa Lite search (`pi_exa`) |

```bash
nix develop -c cargo test --workspace
tests/run-e2e.sh    # the server, headless Firefox with the extension, and a mock AI Studio page
node tests/test_gemini_modes.js   # the extension's Gemini mode picking, on a copy of the app's picker
node tests/test_scroll.js "$(nix build .#serve --no-link --print-out-paths)/bin/jardin-serve"   # nothing you read moves while an answer streams
nix develop -c node tests/test_pi_google.js "$JARDIN_PI"           # pi's Google extension in real pi, against stand-ins for Drive and Colab
nix develop -c node tests/test_pi_forward.js "$JARDIN_PI"         # real Pi, simulated preview broker
nix develop -c node tests/test_pi_exa.js "$JARDIN_PI"              # pi's Exa search extension in real pi, against a stand-in for Exa
nix develop -c node tests/test_pi_google_sandbox.js "$JARDIN_PI"   # the same in the real sandbox: what an agent there can see and do
nix develop -c node tests/test_pi_sessions.js "$JARDIN_PI"         # connected sessions' messages in real pi: woken, labelled, replied to
nix develop -c node tests/test_sessions_live.js target/debug/jardin "$JARDIN_PI"   # two live pi sessions ping and pong, nothing typed but your message
nix develop -c node tests/test_code_ui.js target/debug/jardin      # Settings › Accounts › Google, a session's chips, connecting sessions, in headless Chromium
JARDIN_UI_UNDER=/studio/ nix develop -c node tests/test_code_ui.js target/debug/jardin   # the same under a path, as nixbox serves it

python3 tests/mock_state.py /tmp/jardin-mock   # mock data for UI renders: 4 chats, 2 projects, 4 code sessions
JARDIN_DATA=/tmp/jardin-mock JARDIN_UI="$PWD/ui" target/debug/jardin   # then open the URL in signin-url
```
