//! The factual texts and fixed names code sessions use. The opinions that used to be mixed into
//! the generated instructions are in [`crate::opinions::OPINION_DEFAULTS`], editable in Settings ›
//! Code as the global system instruction.

pub const INSTRUCTIONS: &str = r#"# This workspace

{top}
{git}
{global}## Showing images

Your replies are read as Markdown in a chat view, which shows images saved in this folder with
Markdown image syntax: PNG, JPEG, GIF, WebP, SVG, AVIF and BMP. An image from the web
(https://...) isn't shown.
{notes}"#;

pub const GLOBAL_INSTRUCTIONS: &str = r#"
## Global system instructions

{text}
"#;

pub const GITHUB_INSTRUCTIONS: &str = r#"Each repository is checked out on a branch of this session's own, with its origin on GitHub.

`pr open` opens (or updates) the pull request on GitHub and prints its URL; `pr status` shows
all pull requests in the attached repositories. Pushing and `pr open` work from the sandbox without a GitHub token
of yours: Jardin lends the session its GitHub connection over a socket only the session can
reach.
"#;

pub const PROJECT_TOP: &str = r#"You are working in a Jardin code session of the project **{name}**{about}.
This folder is the project folder, `{path}`. The repositories are folders in it:

{repos}

## The project folder is not a git repository

Only the repository folders listed above are git repositories. The project folder around them
is not one. The project folder is kept between sessions: what you keep here outside the
repositories (data, downloads, models, build caches, notes) is still here in the project's later
sessions, and other sessions of this project may be using it at the same time. It is not version
controlled and isn't part of any repository.
"#;

pub const LEGACY_TOP: &str = r#"You are working in a Jardin code session. The repositories are folders here:

{repos}
"#;

pub const PROJECT_NOTES: &str = r#"
## The project's own notes

From {file} in the project folder, written by the user (in this session you see this file in
its place, so it can't be changed from here):

{text}
"#;

/// What an agy sign-in is made of: copied from the account into every new session.
pub const SIGNIN_FILES: &[&str] = &[
    "local/share/keyrings",
    "local/share/pki",
    "gemini/antigravity-cli/jetski_state.pbtxt",
    "gemini/antigravity-cli/installation_id",
    "gemini/antigravity-cli/cache/onboarding.json",
    "gemini/antigravity-cli/cache/nux_state.json",
    "gemini/antigravity-cli/cache/default_project_id.txt",
    "gemini/config",
    "gemini/GEMINI.md",
];
/// Who a session is signed in as: replaced when it changes accounts (its MCP servers and
/// global instructions stay).
pub const IDENTITY_FILES: &[&str] = &[
    "local/share/keyrings",
    "local/share/pki",
    "gemini/antigravity-cli/jetski_state.pbtxt",
    "gemini/antigravity-cli/installation_id",
    "gemini/antigravity-cli/cache/onboarding.json",
    "gemini/antigravity-cli/cache/nux_state.json",
    "gemini/antigravity-cli/cache/default_project_id.txt",
];
/// A pi configuration is its whole state folder but these (its conversations, pi's locks).
pub const PI_SKIP: &[&str] = &["auth.json.lock", "sessions", "settings.json.lock"];
pub const PI_CONFIG_FILES: &[&str] = &["auth.json", "models.json", "settings.json", "mcp.json"];
/// Names in the project folder that are the session's own in the sandbox, not the project's.
pub const RESERVED: &[&str] = &["agents.md", "gemini.md"];
/// The images the chat view shows from a session's folder, and the type each is sent as.
pub const IMAGE_TYPES: &[(&str, &str)] = &[
    (".png", "image/png"),
    (".jpg", "image/jpeg"),
    (".jpeg", "image/jpeg"),
    (".gif", "image/gif"),
    (".webp", "image/webp"),
    (".svg", "image/svg+xml"),
    (".avif", "image/avif"),
    (".bmp", "image/bmp"),
];
pub const IMAGE_MAX: u64 = 50 * 1024 * 1024;
/// How much of a terminal's output a client that comes later is sent first.
pub const SCROLLBACK: usize = 2 * 1024 * 1024;
/// agy approves every tool call without asking: the user's choice for these sessions, whose
/// sandbox and guard are the boundary.
pub const SKIP_PERMISSIONS: &str = "--dangerously-skip-permissions";
/// agy's permission rule for every tool of the "colab" MCP server.
pub const COLAB_ALLOW: &str = "mcp(colab/*)";
/// Google's Colab MCP (legacy credential file), for agy sessions without a Jardin Google sign-in.
pub const COLAB_MCP: &str = r#"{"serverUrl": "https://colaboratory.googleapis.com/mcp", "authProviderType": "google_credentials", "timeoutSeconds": 600}"#;
/// Where Jardin mounts `agents/agy_jardin_mcp.py` inside agy's sandbox.
pub const AGY_MCP_SCRIPT: &str = "/run/jardin/agy_jardin_mcp.py";
/// Google's Colab MCP via Jardin's short-lived token bridge (stdio MCP server).
pub const COLAB_TOKEN_MCP: &str = r#"{"command": "python3", "args": ["/run/jardin/agy_jardin_mcp.py", "colab"]}"#;
/// agy's permission rule for every tool of the "drive" MCP server.
pub const DRIVE_ALLOW: &str = "mcp(drive/*)";
/// Jardin's Google Drive MCP server (stdio MCP, short-lived tokens from `$JARDIN_SOCK`).
pub const DRIVE_MCP: &str = r#"{"command": "python3", "args": ["/run/jardin/agy_jardin_mcp.py", "drive"]}"#;
/// agy's permission rule for every tool of the "sessions" MCP server.
pub const SESSIONS_ALLOW: &str = "mcp(sessions/*)";
/// Jardin's connected sessions MCP server (stdio MCP, over `$JARDIN_SOCK`).
pub const SESSIONS_MCP: &str = r#"{"command": "python3", "args": ["/run/jardin/agy_jardin_mcp.py", "sessions"]}"#;
/// Hook name in agy's `hooks.json` for injecting connected-session messages mid-turn.
pub const SESSIONS_HOOK_NAME: &str = "jardin-sessions";
