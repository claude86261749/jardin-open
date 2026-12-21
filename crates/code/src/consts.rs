//! The texts and fixed names code sessions use. The instruction templates are verbatim from
//! the Python server (codesessions.py on as-plugin's pi-sessions branch); their `{name}` holes
//! are filled by [`crate::instructions`].

pub const INSTRUCTIONS: &str = r#"# This workspace

{top}
{git}
## Showing images

Your replies are read as Markdown in a chat view, which shows images. Whenever the user
asks for a screenshot or wants to see an image (a plot you made, a screenshot, a diagram, a
picture you found), show it this way: save it in this folder and put it in your reply with
Markdown image syntax, on a line of its own, its path relative to this folder or absolute:

    ![Loss per epoch](myrepo/out/loss.png)

PNG, JPEG, GIF, WebP, SVG, AVIF and BMP are shown, only from this folder: an image from the
web (https://...) isn't, so download it here first.
{notes}"#;

pub const GITHUB_INSTRUCTIONS: &str = r#"Each repository is checked out on a branch of this session's own, with its origin on GitHub. Work
and commit there; when the task is done, push the branch and open a pull request for each
repository you changed:

    git push origin HEAD
    pr open --repo NAME --title "What changed" <<'EOF'
    Why, what, and how it was checked.
    EOF

`pr open` opens (or updates) the pull request on GitHub and prints its URL; `pr status` shows
this session's pull requests. Pushing and `pr open` work from the sandbox without a GitHub token
of yours: Jardin lends the session its GitHub connection over a socket only the session can
reach.

The user reviews and merges pull requests on GitHub. You may merge one of yours only when the
user explicitly asks for it, in this conversation:

    pr merge --repo NAME --number N --asked "the user's words asking for it"

Never merge on your own: not to finish a task, not because the tests pass, not because the user
approved the change or said "looks good" without asking you to merge. If in doubt, ask.
`--asked` is recorded with the merge; `pr status` shows the pull requests and their state.
"#;

pub const PROJECT_TOP: &str = r#"You are working in a Jardin code session of the project **{name}**{about}.
This folder is the project folder, `{path}`. The repositories are folders in it:

{repos}

## The project folder is not a git repository

Only the repository folders listed above are git repositories. The project folder around them
is not one, and must never become one:

- Don't run `git init` in the project folder, or in any folder of it outside the repositories.
- Don't add the project folder, or files from it, to a repository, and don't commit them.
- Don't make folders here named like a repository (each one is mounted here by its name).

The project folder is kept between sessions: what you keep here outside the repositories (data,
downloads, models, build caches, notes) is still here in the project's later sessions, and other
sessions of this project may be using it at the same time. It is not version controlled and
isn't part of any repository, so anything that belongs to the code goes in a repository and is
committed there. Big files (data, downloads) belong here, outside the repositories,
not in git.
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
/// Google's Colab MCP, for agy sessions with Colab access.
pub const COLAB_MCP: &str = r#"{"serverUrl": "https://colaboratory.googleapis.com/mcp", "authProviderType": "google_credentials", "timeoutSeconds": 600}"#;
