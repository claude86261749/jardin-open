# Jardin

**jardin-open** is a local, open source web harness for Gemini chats and for coding agents
(**pi** and **agy**) running in sandboxes on your own computer. A Rust server keeps your chats,
settings, projects and sessions; a browser UI and a Firefox extension drive Google AI Studio,
the Gemini app and Colab; and **every input a coding agent receives comes from you**.

This repository is the Rust port of the Python server AI Studio Local. It is an early project:
read [Status and platform support](#status-and-platform-support) and
[Security model and limits](#security-model-and-limits) before relying on it.

![Code sessions in light mode](docs/screenshots/code-light.png)

| Dark | Terminal |
| --- | --- |
| ![Code sessions in dark mode](docs/screenshots/code-dark.png) | ![Code session terminal](docs/screenshots/code-terminal.png) |

## What it does

- **Gemini chats** on Google AI Studio and the Gemini app, kept in Temporary chats, with
  retries, batches, files, skills, function calling, usage limits per account and replay.
- **Code sessions** with **pi** and **agy** (Google's Antigravity CLI), each in a sandbox of
  its own, with projects, GitHub repositories, terminals, embedded previews and an input log.
- **OpenAI models through pi.** The built-in chat pages are Gemini-only; OpenAI models are
  available inside pi code sessions after signing pi in to OpenAI (or another provider) in the
  pi account terminal.
- **Optional integrations:** GitHub pull requests, Google Drive and Colab for pi sessions, Exa
  Lite search, connected pi sessions, and skills.
- **Local by default:** the server listens on `127.0.0.1:8787`, signs browsers in with a link
  printed at startup, stores data in a local SQLite database, and keeps every coding-agent
  input auditable.

## Status and platform support

| Platform | Chat side (AI Studio, Gemini app, Colab) | Code sessions (pi, agy) |
| --- | --- | --- |
| Linux x86_64 / aarch64 | Yes | Yes — requires Nix, bubblewrap, passt/pasta and Chromium |
| macOS aarch64 | Yes, with Nix and your own Firefox | Not packaged |
| Windows | No | No |

- **Installation is Nix-only for now.** There are no prebuilt binaries, installers or containers.
  The first build compiles the Rust workspace and fetches dependencies, including the unfree
  `antigravity-cli` package used for agy.
- **Chat requires Firefox 142+** with the bundled extension loaded or installed. There is no
  signed public `.xpi` release yet; use `nix run .#plugin` for a temporary profile, or sign an
  unlisted build with your own Mozilla AMO credentials (see [The Firefox extension](#the-firefox-extension)).
- **Code sessions are Linux-only.** The sandbox launchers are built by the flake on Linux; the
  host must allow unprivileged user namespaces. On macOS the server and chat side work, but code
  sessions are unavailable.
- **Google chat is browser automation**, not an API integration. Keep a Google account signed in
  in the Firefox profile that has the extension. Page changes at Google can break selectors and
  require an update.
- **agy only runs the exact build the guard was verified against.** The flake pins that build and
  checks its SHA-256. A different or updated agy installation is refused for code sessions.
- The flake supports `x86_64-linux`, `aarch64-linux` and `aarch64-darwin`.

## Two ways Jardin is run

Both ways must keep working. A feature is not done if it only works in one of them.

1. **Local run from a checkout** — `nix run .#serve` (and `nix run .#plugin`), then use the web
   UI. The user does not write or export any environment variables: everything is a default or
   a choice made in the UI, and it works from a fresh clone.
2. **nixbox deployment** — `jardin-deploy` installs the server built from this flake and the
   nixbox module (`configuration/remote-compute/jardin.nix`) runs it as a service with its
   Firefox, gateway, data folder and project roots. It is fully automated; there is no manual
   environment setup on the machine.

Environment variables in the server and sandbox are internal plumbing set by `nix run` or the
NixOS module, not instructions for the user. Feature flags — for example a background-shell
switch — must be wired into the UI as a setting or per-session switch and carried through the
API, the server and the deployment module. A flag that only exists as "export
`JARDIN_PI_BG_SHELL=1` yourself" will never be usable in either mode.

## Quick start

You need [Nix](https://nixos.org/download/) with flakes enabled. From a checkout:

```bash
git clone https://github.com/claude86261749/jardin-open.git
cd jardin-open
nix run .#serve
```

The server prints a sign-in link such as `http://127.0.0.1:8787/?key=…` and writes the same
link to `<data>/signin-url`. Leave the server running, then in a second terminal start Firefox
with the extension in a dedicated profile:

```bash
nix run .#plugin
```

That profile loads the extension temporarily, opens the sign-in link, signs that browser in
with a cookie and pairs the extension. On Linux the flake supplies Firefox; on macOS install
Firefox 142+ yourself. The plugin profile is kept under
`~/.local/share/jardin/firefox-profile` (`JARDIN_PROFILE` overrides it), so sign in to Google
once in that profile.

On Linux, build the Python/Node/Chromium tools used by chat function calling and the sandboxed
agents with the same command; `nix run .#serve` already wraps them. `nix develop` opens a shell
with Rust, Node, Firefox and everything the server runs.

### First chat

1. Open the signed-in page in the Firefox profile that has the extension.
2. Sign in to your Google account in that Firefox profile.
3. Choose **Chat**, pick **AI Studio** or **Gemini app**, and send a message.

The sites see Temporary chats. The conversation, files and settings are kept locally.

### First code session (Linux)

1. Open **Settings › Accounts**.
2. Add an **agy** account: choose **Sign in in a terminal…**, follow the link it shows, and make
   sure agy's own telemetry check reports off, or import the sign-in from a folder where agy
   already signed in. agy sessions copy the account's sign-in.
3. Add a **pi** account: choose **Set up in a terminal…**, run `/login` in the terminal to sign
   in to a provider (subscription or API key, including OpenAI), pick a model with `/model` and
   press Ctrl+S to save the default, or copy an existing `~/.pi/agent` configuration folder.
4. Create a **project** (its folder lives under `<data>/projects/<name>`), attach repositories if
   you want, and start a session with pi or agy.

OpenAI is a pi provider. It is not available as a provider for the built-in AI Studio/Gemini
chat pages.

### Data and configuration

Data lives in `~/.local/share/jardin/server` on Linux and macOS (`$XDG_DATA_HOME/jardin/server`
when set). The old Python server's data folder works unchanged. The variables below are
overrides for development and deployment; a normal local run needs none of them.

| Variable | Meaning |
| --- | --- |
| `JARDIN_DATA` | Data folder (default `$XDG_DATA_HOME/jardin/server` or `~/.local/share/jardin/server`) |
| `JARDIN_PROJECT_ROOTS` | Colon-separated extra roots for project folders; a missing extra root is shown unavailable |
| `PORT`, `--port`, `--host` | Listen port (default `8787`) and address (default `127.0.0.1`); binding elsewhere warns that only browsers with the sign-in link get in |
| `JARDIN_PROFILE` | Firefox profile used by `nix run .#plugin` |
| `JARDIN_AGY`, `JARDIN_PI`, `JARDIN_CHROMIUM`, `JARDIN_UI` | Override packaged paths (development) |
| `JARDIN_GPUQ` | Optional `gpuq` command and `/run/gpuq` socket for the nixbox GPU queue |
| `WEB_EXT_API_KEY`, `WEB_EXT_API_SECRET` | Mozilla AMO credentials for `nix run .#sign` |

Project folders live under `<data>/projects` by default. `JARDIN_PROJECT_ROOTS` adds locations
such as a second disk (`/data/jardin/projects` on nixbox).

## The Firefox extension

The extension in `extension/` is MV2, requires Firefox 142+, keeps no state itself, and drives
AI Studio, the Gemini app and Colab through WebSockets to the local server.

- **Temporary development profile:** `nix run .#plugin` (loads the extension with `web-ext run`
  and opens the sign-in link). This is the easiest way to try the project.
- **Lint like Mozilla's add-on store:** `nix run .#lint`.
- **Build an unsigned `.xpi`:** `nix build .#xpi` (not installable permanently in normal Firefox).
- **Sign for permanent installation:** create an AMO API key at
  `addons.mozilla.org/developers/addon/api/key/`, then run:

  ```bash
  WEB_EXT_API_KEY=your-key WEB_EXT_API_SECRET=your-secret nix run .#sign
  ```

  Install the signed `.xpi` from `./dist` in Firefox. There is no published signed extension
  release yet.

## Optional integrations

- **GitHub** — Settings › Code › GitHub asks for your own GitHub OAuth App's Client ID and
  Client secret (callback URL `api/github/callback`). An enabled code session can request the
  connected account's OAuth token through its socket for an attached repository. This is a
  broad account token, not a per-repository or branch-scoped grant; use branch protection.
- **Google Drive and Colab** — Settings › Accounts › Google accepts an `rclone authorize
  "drive"` token (or an rclone remote, a Colab credential, or a refresh token) plus its OAuth
  client if it has one. The refresh token stays on the server; pi sessions receive short-lived
  access tokens from their own sockets.
- **Exa Lite search** — save an Exa API key in Settings › Code to give pi sessions the
  `exa_search` tool.
- **Connected pi sessions** — connect sessions you choose in the session panel so they can
  message each other. Connections are two-way, delete-on-disconnect, bounded (32 KB per message,
  30/minute, at most 200 queued) and capped at 25 deliveries between your inputs.
- **Gated previews** — when `/run/jardin-forward.sock` exists, pi sessions get a `forward` tool
  for previews registered with nixbox's broker. Previews are visible to anyone with access to
  the browser gate; serve only dedicated preview directories.
- **Skills** — shared `SKILL.md` library for chats; a pi session keeps a snapshot from its start.

## Security model and limits

The full source review and open decisions are in [REVIEW.md](REVIEW.md). The main guarantees and
limits:

- **Coding agents are driven by you.** The server never types prompts, answers questions,
  starts or resumes a session, or retries on its own. The only exception is an alarm you set,
  which is pasted with a preamble saying it is automatic and is recorded as yours. Connected pi
  agents can message each other, but those messages are labelled and do not pass as human input.
- **Only human input reaches the terminal.** `HumanInput` cannot be constructed outside the
  terminal WebSocket; a test fails the build if another file gains that ability.
- **Inputs are recorded and checked.** Each session keeps a hash-chained `inputs.jsonl` outside
  the sandbox. agy's log and pi's session file are compared against it; unexplained inputs
  appear as a warning badge.
- **agy telemetry stays off.** The guard holds network traffic until agy's own check reports
  telemetry off, refuses switches that turn it on, blocks this computer and the local network,
  and only runs the verified agy build. Bubblewrap and a separate network namespace contain pi;
  only explicitly allowed local model ports are reachable.
- **What this cannot promise:** that the person at the browser is not a script of your own. A
  project folder and a pi account are shared trust domains; use separate projects/accounts for
  unrelated work. The GitHub token delivered to an enabled session is an account OAuth token.
  Browser drafts persist locally. Preview audiences are gate-wide.
- **Sandbox escapes found in the old server are closed** in this Rust rewrite: no localhost or
  LAN access, origin-checked and authenticated API, symlink-safe file handling, no network
  sharing for pi, no option injection in repository logs, and Nix daemon access declared per
  session. The old trust of untrusted requests and the old git store are gone.

## Development

```bash
nix develop -c cargo test --workspace
tests/run-e2e.sh    # server, headless Firefox with extension, mock AI Studio page
node tests/test_gemini_modes.js
node tests/test_scroll.js "$(nix build .#serve --no-link --print-out-paths)/bin/jardin-serve"
nix develop -c node tests/test_pi_google.js "$JARDIN_PI"
nix develop -c node tests/test_pi_forward.js "$JARDIN_PI"
nix develop -c node tests/test_pi_exa.js "$JARDIN_PI"
nix develop -c node tests/test_pi_google_sandbox.js "$JARDIN_PI"
nix develop -c node tests/test_pi_sessions.js "$JARDIN_PI"
nix develop -c node tests/test_sessions_live.js target/debug/jardin "$JARDIN_PI"
nix develop -c node tests/test_code_ui.js target/debug/jardin
JARDIN_UI_UNDER=/studio/ nix develop -c node tests/test_code_ui.js target/debug/jardin
```

### Repository layout

```text
browser UI  http://127.0.0.1:8787   (signed in with the link the server prints)
      ⇅  HTTP + WebSocket
jardin       Rust: axum + SQLite. chats, queue, retries, batches, tools, GitHub, code sessions
      ⇅  WebSocket (/ws/bridge, paired with a token)
extension/   Firefox extension: drives AI Studio, the Gemini app and Colab
      ⇅
code sessions: agy behind its guard, pi in a network namespace, both in bubblewrap
```

| Path | What |
| --- | --- |
| `crates/core` | Shared errors, ids, time, UI event hub and crate seams |
| `crates/store` | SQLite connection and migrations compatible with the old server's schema |
| `crates/provenance` | `HumanInput`, input ledger and agent-received input checks |
| `crates/code` | Code sessions, agy and pi, projects, accounts, terminals, peering sockets |
| `crates/guard` | agy's egress guard and per-build policies |
| `crates/agents` | Reading agy's log/screen/conversation and pi's session/live files |
| `crates/github` | GitHub OAuth App sign-in, pull requests and session git credentials |
| `crates/skills` | Skills library and snapshots for chats and sessions |
| `crates/chat` | Chats, runner, AI Studio and Gemini app providers, batches |
| `crates/pages` | Reading AI Studio and Gemini app answers into Markdown |
| `crates/bridge` | Extension WebSocket protocol |
| `crates/tools` | Function-calling tools, shell sandbox and headless browser |
| `crates/colab` | Colab compute units and runtimes |
| `crates/google` | Google sign-ins and short-lived access tokens |
| `crates/dither` | The UI's 1-bit dithered art |
| `crates/server` | The `jardin` binary: HTTP, WebSockets, sign-in |
| `sandbox/` | Sandbox launchers, the agent's `pr` helper and git credential helper |
| `extension/`, `ui/`, `agents/pi_*.ts` | Firefox extension, web UI and pi extensions |

## License

MIT — see [LICENSE](LICENSE).
