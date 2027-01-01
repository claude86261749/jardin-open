#!/usr/bin/env python3
"""Jardin's MCP servers and lifecycle hook for agy code sessions (stdlib only).

Modes (argv[1]):
  sessions  - stdio MCP server: session_peers, session_send
  drive     - stdio MCP server: drive_search, drive_list, drive_read, drive_download,
              and (when full/app-files) drive_upload, drive_create_folder
  colab     - stdio MCP server: proxies Google's Colab MCP (Streamable HTTP) with
              short-lived access tokens from Jardin's socket ($JARDIN_SOCK)
  hook      - agy PreInvocation hook: injects waiting messages from connected sessions

Tokens stay in memory only, renewed two minutes before expiry, never written to a file.
"""

from __future__ import annotations

import base64
import http.client
import json
import mimetypes
import os
import re
import socket
import ssl
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any

SOCK = os.environ.get("JARDIN_SOCK", "")
DRIVE_ACCESS = os.environ.get("JARDIN_GOOGLE_DRIVE_ACCESS", "")
GOOGLE_API = os.environ.get("JARDIN_TEST_GOOGLE_API", "https://www.googleapis.com").rstrip("/")
COLAB_MCP_URL = os.environ.get("JARDIN_TEST_COLAB_MCP", "https://colaboratory.googleapis.com/mcp")
WORKSPACE = os.environ.get("AGY_WORKSPACE", "") or os.getcwd()

# ----------------------------------------------------------------- Jardin socket


class UnixHTTPConnection(http.client.HTTPConnection):
    def __init__(self, socket_path: str, timeout: float = 30.0) -> None:
        super().__init__("jardin", timeout=timeout)
        self._socket_path = socket_path

    def connect(self) -> None:
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.settimeout(self.timeout)
        sock.connect(self._socket_path)
        self.sock = sock


def jardin_call(method: str, path: str, body: Any = None, timeout: float = 30.0) -> Any:
    if not SOCK:
        raise RuntimeError("This session has no Jardin socket ($JARDIN_SOCK)")
    data = None if body is None else json.dumps(body).encode("utf-8")
    headers = {"Host": "jardin"}
    if data is not None:
        headers["Content-Type"] = "application/json"
        headers["Content-Length"] = str(len(data))
    conn = UnixHTTPConnection(SOCK, timeout=timeout)
    try:
        conn.request(method, path, body=data, headers=headers)
        res = conn.getresponse()
        raw = res.read(4 * 1024 * 1024 + 1)
        if len(raw) > 4 * 1024 * 1024:
            raise RuntimeError("Jardin's answer was too long")
        parsed = None
        try:
            parsed = json.loads(raw.decode("utf-8"))
        except Exception:
            pass
        if res.status == 200 and isinstance(parsed, dict):
            return parsed
        detail = parsed.get("detail") if isinstance(parsed, dict) else None
        raise RuntimeError(detail if isinstance(detail, str) else f"Jardin answered {res.status}")
    finally:
        conn.close()


# ----------------------------------------------------------------- in-memory tokens

_token_lock = threading.Lock()
_tokens: dict[str, tuple[str, float]] = {}


def access_token(service: str, renew: bool = False) -> str:
    now = time.time()
    with _token_lock:
        cached = _tokens.get(service)
        if cached and not renew and cached[1] - now > 120.0:
            return cached[0]
        body = jardin_call("GET", f"/v1/token/{service}", timeout=60.0)
        tok = body.get("access_token")
        exp = body.get("expires_at")
        if not isinstance(tok, str) or not isinstance(exp, (int, float)):
            raise RuntimeError("Jardin's answer had no access token")
        _tokens[service] = (tok, float(exp))
        return tok


# ----------------------------------------------------------------- HTTP helper (via guard)


def _ssl_context() -> ssl.SSLContext:
    ca = os.environ.get("SSL_CERT_FILE") or os.environ.get("REQUESTS_CA_BUNDLE")
    if ca and os.path.isfile(ca):
        return ssl.create_default_context(cafile=ca)
    return ssl.create_default_context()


def _http_opener() -> urllib.request.OpenerDirector:
    return urllib.request.build_opener(urllib.request.HTTPSHandler(context=_ssl_context()))


def _http_request(
    method: str,
    url: str,
    headers: dict[str, str] | None = None,
    data: bytes | None = None,
    timeout: float = 60.0,
) -> tuple[int, dict[str, str], bytes]:
    req = urllib.request.Request(url, data=data, method=method, headers=headers or {})
    opener = _http_opener()
    try:
        with opener.open(req, timeout=timeout) as resp:
            hdrs = {k.lower(): v for k, v in resp.headers.items()}
            return resp.status, hdrs, resp.read()
    except urllib.error.HTTPError as e:
        hdrs = {k.lower(): v for k, v in e.headers.items()} if e.headers else {}
        return e.code, hdrs, e.read()


# ----------------------------------------------------------------- MCP stdio helpers

_stdout_lock = threading.Lock()


def send_json(obj: dict[str, Any]) -> None:
    line = json.dumps(obj, ensure_ascii=False) + "\n"
    with _stdout_lock:
        sys.stdout.write(line)
        sys.stdout.flush()


def ok_result(req_id: Any, result: dict[str, Any]) -> None:
    send_json({"jsonrpc": "2.0", "id": req_id, "result": result})


def err_result(req_id: Any, code: int, message: str) -> None:
    send_json({"jsonrpc": "2.0", "id": req_id, "error": {"code": code, "message": message}})


def tool_text(text: str, is_error: bool = False) -> dict[str, Any]:
    return {"content": [{"type": "text", "text": text}], "isError": is_error}


def run_mcp_server(name: str, tools: list[dict[str, Any]], handlers: dict[str, Any]) -> None:
    for raw in sys.stdin:
        line = raw.strip()
        if not line:
            continue
        try:
            msg = json.loads(line)
        except Exception as e:
            err_result(None, -32700, f"Invalid JSON: {e}")
            continue
        if not isinstance(msg, dict):
            continue
        method = msg.get("method")
        req_id = msg.get("id")
        has_id = "id" in msg and req_id is not None
        params = msg.get("params") or {}
        if method == "initialize":
            proto = params.get("protocolVersion") or "2025-03-26"
            if has_id:
                ok_result(
                    req_id,
                    {
                        "protocolVersion": proto,
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": name, "version": "1.0.0"},
                    },
                )
        elif method == "ping":
            if has_id:
                ok_result(req_id, {})
        elif method == "tools/list":
            if has_id:
                ok_result(req_id, {"tools": tools})
        elif method == "tools/call":
            if not has_id:
                continue
            tname = params.get("name", "")
            args = params.get("arguments") or {}
            fn = handlers.get(tname)
            if not fn:
                ok_result(req_id, tool_text(f"Unknown tool: {tname}", is_error=True))
                continue
            try:
                ok_result(req_id, fn(args))
            except Exception as e:
                ok_result(req_id, tool_text(str(e), is_error=True))
        elif method and method.startswith("notifications/"):
            continue
        elif has_id:
            err_result(req_id, -32601, f"Method not found: {method}")


# ----------------------------------------------------------------- sessions MCP


def _describe_peer(p: dict[str, Any]) -> str:
    agent = p.get("agent") or "agent"
    state = "running" if p.get("running") else "stopped (it gets messages when it starts again)"
    proj = f", project {p['project']}" if p.get("project") else ""
    waiting = f"; {p['waiting_out']} of your messages not yet taken" if p.get("waiting_out") else ""
    return f'- "{p.get("title", "")}" ({agent}, session {p.get("id", "")}{proj}): {state}{waiting}'


def _format_incoming(m: dict[str, Any]) -> str:
    agent = m.get("agent") or "agent"
    return (
        f'Message from the session "{m.get("title", "Another session")}" '
        f'(session {m.get("from", "?")}), another {agent} agent the user connected this session to. '
        f"It comes from that agent, not from the user. Reply with session_send if a reply helps.\n\n"
        f"{m.get('text', '')}"
    )


def serve_sessions() -> None:
    tools = [
        {
            "name": "session_peers",
            "description": (
                "List the other code sessions (agy or pi) the user connected this session to: "
                "their names, agents, ids, projects, whether they run, and messages not yet taken."
            ),
            "inputSchema": {"type": "object", "properties": {}},
        },
        {
            "name": "session_send",
            "description": (
                "Send a message to one of the sessions (agy or pi) the user connected this session to "
                "(by its session id or exact name). It reaches that agent at once if it runs, or when "
                "it starts again. At most 32 KB: put more in a file both can read. Don't send messages "
                "that only acknowledge, so neither agent is woken for nothing."
            ),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "to": {
                        "type": "string",
                        "description": "The session's id (8 hex characters) or its exact name",
                    },
                    "text": {"type": "string", "description": "The message"},
                },
                "required": ["to", "text"],
            },
        },
    ]

    def session_peers(_args: dict[str, Any]) -> dict[str, Any]:
        peers = jardin_call("GET", "/v1/peers", timeout=10.0).get("peers") or []
        if not peers:
            return tool_text("No session is connected to this one. Only the user can connect sessions.")
        return tool_text("\n".join(_describe_peer(p) for p in peers))

    def session_send(args: dict[str, Any]) -> dict[str, Any]:
        want = str(args.get("to", "")).strip()
        text = str(args.get("text", ""))
        if not want:
            raise ValueError("Provide the target session id or exact name in 'to'")
        peers = jardin_call("GET", "/v1/peers", timeout=10.0).get("peers") or []
        by_id = [p for p in peers if p.get("id") == want]
        by_name = [p for p in peers if p.get("title") == want]
        if by_id:
            peer = by_id[0]
        elif len(by_name) == 1:
            peer = by_name[0]
        elif len(by_name) > 1:
            raise ValueError(
                f'Several connected sessions are named "{want}": use the session id (session_peers lists them)'
            )
        else:
            known = ", ".join(f'"{p.get("title")}" ({p.get("id")})' for p in peers)
            suffix = f": {known}" if known else ""
            raise ValueError(f'No session "{want}" is connected to this one{suffix}')
        r = jardin_call("POST", "/v1/send", {"to": peer["id"], "text": text}, timeout=15.0)
        note = "" if r.get("running") else ": it isn't running, so it gets the message when it starts again"
        return tool_text(f'Sent to "{r.get("title")}" (session {r.get("to")}){note}.')

    run_mcp_server("jardin-sessions", tools, {"session_peers": session_peers, "session_send": session_send})


# ----------------------------------------------------------------- PreInvocation hook


def run_hook() -> None:
    try:
        raw = sys.stdin.read()
        if raw.strip():
            json.loads(raw)
    except Exception:
        pass
    if not SOCK:
        sys.stdout.write("{}\n")
        return
    try:
        r = jardin_call("GET", "/v1/inbox?wait=0", timeout=5.0)
        msgs = r.get("messages") or []
        if not msgs:
            sys.stdout.write("{}\n")
            return
        ids = [m["id"] for m in msgs if isinstance(m.get("id"), int)]
        steps = [
            {"systemMessage": {"systemMessage": _format_incoming(m)}}
            for m in msgs
        ]
        if ids:
            jardin_call("POST", "/v1/inbox/ack", {"ids": ids}, timeout=5.0)
        sys.stdout.write(json.dumps({"injectSteps": steps}, ensure_ascii=False) + "\n")
    except Exception as e:
        sys.stderr.write(f"jardin hook: {e}\n")
        sys.stdout.write("{}\n")


# ----------------------------------------------------------------- Drive MCP

FOLDER = "application/vnd.google-apps.folder"
FIELDS = "id,name,mimeType,size,modifiedTime,parents,webViewLink,shortcutDetails"
ALL_DRIVES = "supportsAllDrives=true"
KIND = {
    FOLDER: "folder",
    "application/vnd.google-apps.document": "Google Doc",
    "application/vnd.google-apps.spreadsheet": "Google Sheet",
    "application/vnd.google-apps.presentation": "Google Slides",
    "application/vnd.google-apps.drawing": "Google Drawing",
    "application/vnd.google-apps.form": "Google Form",
    "application/vnd.google-apps.shortcut": "shortcut",
    "application/pdf": "PDF",
}
EXPORTS = {
    "application/vnd.google-apps.document": {
        "md": "text/markdown",
        "txt": "text/plain",
        "html": "text/html",
        "pdf": "application/pdf",
        "docx": "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "odt": "application/vnd.oasis.opendocument.text",
        "rtf": "application/rtf",
        "epub": "application/epub+zip",
    },
    "application/vnd.google-apps.spreadsheet": {
        "csv": "text/csv",
        "tsv": "text/tab-separated-values",
        "pdf": "application/pdf",
        "xlsx": "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ods": "application/x-vnd.oasis.opendocument.spreadsheet",
    },
    "application/vnd.google-apps.presentation": {
        "txt": "text/plain",
        "pdf": "application/pdf",
        "pptx": "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "odp": "application/vnd.oasis.opendocument.presentation",
    },
    "application/vnd.google-apps.drawing": {
        "png": "image/png",
        "jpg": "image/jpeg",
        "svg": "image/svg+xml",
        "pdf": "application/pdf",
    },
}
DEFAULT_EXPORT = {
    "application/vnd.google-apps.document": "docx",
    "application/vnd.google-apps.spreadsheet": "xlsx",
    "application/vnd.google-apps.presentation": "pptx",
    "application/vnd.google-apps.drawing": "png",
}
READ_AS = {
    "application/vnd.google-apps.document": "md",
    "application/vnd.google-apps.spreadsheet": "csv",
    "application/vnd.google-apps.presentation": "txt",
}
CONVERT_TO = {
    ".docx": "document", ".doc": "document", ".odt": "document", ".rtf": "document",
    ".txt": "document", ".md": "document", ".html": "document",
    ".xlsx": "spreadsheet", ".xls": "spreadsheet", ".ods": "spreadsheet",
    ".csv": "spreadsheet", ".tsv": "spreadsheet",
    ".pptx": "presentation", ".ppt": "presentation", ".odp": "presentation",
}
TEXT_TYPE_RE = re.compile(
    r"^(text/|application/(json|xml|javascript|x-javascript|x-sh|x-python|x-yaml|yaml|toml|x-tex|sql|ld\+json|x-ndjson))"
)
IMAGE_TYPES = {"image/png", "image/jpeg", "image/gif", "image/webp"}
MAX_READ = 20 * 1024 * 1024
MAX_IMAGE = 5 * 1024 * 1024
MAX_LINES = 2000
MAX_BYTES = 50 * 1024


def _fmt_size(n: int) -> str:
    if n < 1024:
        return f"{n} B"
    if n < 1024 * 1024:
        return f"{n / 1024:.1f} KB"
    return f"{n / (1024 * 1024):.1f} MB"


def _drive_req(
    method: str,
    path: str,
    headers: dict[str, str] | None = None,
    data: bytes | None = None,
    timeout: float = 120.0,
) -> tuple[int, dict[str, str], bytes]:
    for attempt in range(2):
        tok = access_token("drive", renew=attempt > 0)
        hdrs = dict(headers or {})
        hdrs["Authorization"] = f"Bearer {tok}"
        status, rhdrs, body = _http_request(method, f"{GOOGLE_API}{path}", hdrs, data, timeout)
        if status == 401 and attempt == 0:
            continue
        return status, rhdrs, body
    raise RuntimeError("Google Drive refused the request")


def _drive_err(status: int, body: bytes) -> RuntimeError:
    said = ""
    try:
        said = json.loads(body.decode("utf-8")).get("error", {}).get("message", "")
    except Exception:
        pass
    hint = (
        " The Google sign-in Jardin has for Drive doesn't allow this."
        if status == 403 and re.search(r"insufficient|scope", said, re.I)
        else ""
    )
    return RuntimeError(f"Google Drive: {said or status} ({status}).{hint}")


def _drive_json(method: str, path: str, headers: dict[str, str] | None = None, data: bytes | None = None) -> Any:
    status, _, body = _drive_req(method, path, headers, data)
    if not (200 <= status < 300):
        raise _drive_err(status, body)
    return json.loads(body.decode("utf-8"))


def _file_id(s: str) -> str:
    t = s.strip()
    if t == "root":
        return t
    m = re.search(r"/(?:d|folders)/([A-Za-z0-9_-]{10,})", t) or re.search(r"[?&]id=([A-Za-z0-9_-]{10,})", t)
    fid = m.group(1) if m else t
    if not re.match(r"^[A-Za-z0-9_-]{10,200}$", fid):
        raise ValueError(f"Not a Drive file id or link: {s}")
    return fid


def _q_escape(s: str) -> str:
    return s.replace("\\", "\\\\").replace("'", "\\'")


def _drive_meta(fid: str) -> dict[str, Any]:
    f = _drive_json("GET", f"/drive/v3/files/{urllib.parse.quote(fid)}?fields={FIELDS}&{ALL_DRIVES}")
    if f.get("mimeType") == "application/vnd.google-apps.shortcut":
        target = (f.get("shortcutDetails") or {}).get("targetId")
        if target:
            return _drive_meta(target)
    return f


def _drive_line(f: dict[str, Any]) -> str:
    mt = f.get("mimeType", "")
    kind = KIND.get(mt, mt)
    size = f", {_fmt_size(int(f['size']))}" if f.get("size") else ""
    when = f", modified {f['modifiedTime'][:10]}" if f.get("modifiedTime") else ""
    slash = "/" if mt == FOLDER else ""
    return f"- {f.get('name', '')}{slash}  ({kind}{size}{when})  id: {f.get('id', '')}"


def _drive_list_query(query: str, limit: int = 25, page: str | None = None, order_by: str | None = None) -> str:
    params: dict[str, str] = {
        "q": query,
        "fields": f"nextPageToken,files({FIELDS})",
        "pageSize": str(min(max(int(limit), 1), 100)),
        "supportsAllDrives": "true",
        "includeItemsFromAllDrives": "true",
    }
    if page:
        params["pageToken"] = page
    if order_by:
        params["orderBy"] = order_by
    r = _drive_json("GET", f"/drive/v3/files?{urllib.parse.urlencode(params)}")
    files = r.get("files") or []
    if not files:
        return "Nothing found."
    text = "\n".join(_drive_line(f) for f in files)
    if r.get("nextPageToken"):
        text += f'\n\nMore: call again with page "{r["nextPageToken"]}".'
    return text


def _drive_contents(f: dict[str, Any], fmt: str | None) -> bytes:
    mt = f.get("mimeType", "")
    name = f.get("name", f.get("id", "file"))
    if mt == FOLDER:
        raise ValueError(f"{name} is a folder: list it with drive_list")
    exports = EXPORTS.get(mt)
    if mt.startswith("application/vnd.google-apps.") and not exports:
        raise ValueError(f"{name} is a {KIND.get(mt, mt)}, which Drive can't export")
    if exports:
        if not fmt or fmt not in exports:
            opts = ", ".join(exports.keys())
            extra = f", not {fmt}" if fmt else ""
            raise ValueError(f"{name} can be exported as {opts}{extra}")
        path = (
            f"/drive/v3/files/{urllib.parse.quote(f['id'])}/export"
            f"?mimeType={urllib.parse.quote(exports[fmt])}"
        )
    else:
        path = f"/drive/v3/files/{urllib.parse.quote(f['id'])}?alt=media&{ALL_DRIVES}"
    status, _, body = _drive_req("GET", path)
    if not (200 <= status < 300):
        raise _drive_err(status, body)
    return body


def _local_path(p: str) -> Path:
    return (Path(WORKSPACE) / p.lstrip("@")).resolve()


def _truncate_head(text: str) -> tuple[str, bool, int, int, int, int]:
    lines = text.splitlines(keepends=True)
    total_lines = len(lines)
    total_bytes = len(text.encode("utf-8"))
    if total_lines <= MAX_LINES and total_bytes <= MAX_BYTES:
        return text, False, total_lines, total_lines, total_bytes, total_bytes
    kept: list[str] = []
    size = 0
    for ln in lines[:MAX_LINES]:
        b = len(ln.encode("utf-8"))
        if size + b > MAX_BYTES:
            break
        kept.append(ln)
        size += b
    return "".join(kept), True, len(kept), total_lines, size, total_bytes


def serve_drive() -> None:
    writes = DRIVE_ACCESS in ("full", "app-files")
    tools: list[dict[str, Any]] = [
        {
            "name": "drive_search",
            "description": (
                "Search Google Drive for files and folders by words in their name or contents, "
                "optionally in one folder or of one type. Returns names, types, sizes, dates and ids."
            ),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": {"type": "string", "description": "Words to find in names or contents"},
                    "folder": {"type": "string", "description": "Only in this folder: its id or link"},
                    "type": {
                        "type": "string",
                        "enum": ["folder", "document", "spreadsheet", "presentation", "pdf", "image"],
                    },
                    "query": {"type": "string", "description": "Advanced: Drive API `q` syntax"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 100},
                    "page": {"type": "string"},
                },
            },
        },
        {
            "name": "drive_list",
            "description": "List a Google Drive folder's files and folders (My Drive when no folder is given).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "folder": {"type": "string", "description": "The folder's id or link; My Drive when omitted"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 100},
                    "page": {"type": "string"},
                },
            },
        },
        {
            "name": "drive_read",
            "description": (
                "Read a Google Drive file into the conversation: Google Docs as Markdown, Sheets as CSV, "
                "Slides as text, text files as they are, and PNG/JPEG/GIF/WebP images as images. "
                "For PDFs, Office files, or archives use drive_download."
            ),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "file": {"type": "string", "description": "The file's id or link"},
                    "format": {"type": "string", "enum": ["md", "txt", "html", "csv", "tsv"]},
                },
                "required": ["file"],
            },
        },
        {
            "name": "drive_download",
            "description": (
                "Download a Google Drive file to a local path (relative to the working folder). "
                "Google Docs/Sheets/Slides/Drawings are exported by format, extension, or default."
            ),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "file": {"type": "string", "description": "The file's id or link"},
                    "path": {"type": "string", "description": "Where to save it"},
                    "format": {"type": "string"},
                    "overwrite": {"type": "boolean"},
                },
                "required": ["file", "path"],
            },
        },
    ]

    def drive_search(args: dict[str, Any]) -> dict[str, Any]:
        parts = ["trashed = false"]
        text = str(args.get("text") or "").strip()
        if text:
            esc = _q_escape(text)
            parts.append(f"(name contains '{esc}' or fullText contains '{esc}')")
        if args.get("folder"):
            parts.append(f"'{_file_id(str(args['folder']))}' in parents")
        type_map = {
            "folder": f"mimeType = '{FOLDER}'",
            "document": "mimeType = 'application/vnd.google-apps.document'",
            "spreadsheet": "mimeType = 'application/vnd.google-apps.spreadsheet'",
            "presentation": "mimeType = 'application/vnd.google-apps.presentation'",
            "pdf": "mimeType = 'application/pdf'",
            "image": "mimeType contains 'image/'",
        }
        if args.get("type") in type_map:
            parts.append(type_map[args["type"]])
        qextra = str(args.get("query") or "").strip()
        if qextra:
            parts.append(f"({qextra})")
        order = None if any("fullText" in x for x in parts) else "modifiedTime desc"
        return tool_text(_drive_list_query(" and ".join(parts), args.get("limit") or 25, args.get("page"), order))

    def drive_list(args: dict[str, Any]) -> dict[str, Any]:
        folder = _file_id(str(args["folder"])) if args.get("folder") else "root"
        return tool_text(
            _drive_list_query(
                f"'{folder}' in parents and trashed = false",
                args.get("limit") or 50,
                args.get("page"),
                "folder,name",
            )
        )

    def drive_read(args: dict[str, Any]) -> dict[str, Any]:
        f = _drive_meta(_file_id(str(args["file"])))
        mt = f.get("mimeType", "")
        is_google = mt.startswith("application/vnd.google-apps.")
        size = int(f.get("size") or 0)
        if not is_google and size > MAX_READ:
            raise ValueError(f"{f['name']} is {_fmt_size(size)}: too big to read here, use drive_download")
        head = f"{f['name']} ({KIND.get(mt, mt)}{f', {_fmt_size(size)}' if size else ''}), id {f['id']}"
        if mt in IMAGE_TYPES:
            if size > MAX_IMAGE:
                raise ValueError(f"{f['name']} is a large image: use drive_download")
            raw = _drive_contents(f, None)
            return {
                "content": [
                    {"type": "text", "text": head},
                    {"type": "image", "data": base64.b64encode(raw).decode("ascii"), "mimeType": mt},
                ],
                "isError": False,
            }
        if not is_google and not TEXT_TYPE_RE.match(mt):
            raise ValueError(f"{head} isn't text: use drive_download and work with the local copy")
        fmt = args.get("format") or READ_AS.get(mt) if is_google else None
        text = _drive_contents(f, fmt).decode("utf-8", errors="replace")
        shown, truncated, out_l, tot_l, out_b, tot_b = _truncate_head(text)
        out = f"{head}\n\n{shown}"
        if truncated:
            d = tempfile.mkdtemp(prefix="drive-")
            saved = os.path.join(d, f"{f['id']}.txt")
            fd = os.open(saved, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
            with os.fdopen(fd, "w", encoding="utf-8") as fh:
                fh.write(text)
            out += (
                f"\n\n[Cut at {out_l} of {tot_l} lines "
                f"({_fmt_size(out_b)} of {_fmt_size(tot_b)}). The whole text: {saved}]"
            )
        return tool_text(out)

    def drive_download(args: dict[str, Any]) -> dict[str, Any]:
        target = _local_path(str(args["path"]))
        f = _drive_meta(_file_id(str(args["file"])))
        exports = EXPORTS.get(f.get("mimeType", ""))
        by_ext = target.suffix.lstrip(".").lower()
        fmt = None
        if exports:
            want = str(args.get("format") or "").lower()
            fmt = want if want else (by_ext if by_ext in exports else DEFAULT_EXPORT[f["mimeType"]])
        if target.is_dir():
            raise ValueError(f"{args['path']} is a folder: give a file path")
        if target.exists() and not args.get("overwrite"):
            raise ValueError(f"{args['path']} exists: pass overwrite to replace it")
        data = _drive_contents(f, fmt)
        target.parent.mkdir(parents=True, exist_ok=True)
        part = target.with_name(f"{target.name}.part-{os.getpid()}-{int(time.time() * 1000)}")
        try:
            part.write_bytes(data)
            os.chmod(part, 0o644)
            os.replace(part, target)
        except Exception:
            part.unlink(missing_ok=True)
            raise
        as_fmt = f" as {fmt}" if fmt else ""
        return tool_text(f"Saved {f['name']}{as_fmt} to {args['path']} ({_fmt_size(len(data))})")

    handlers: dict[str, Any] = {
        "drive_search": drive_search,
        "drive_list": drive_list,
        "drive_read": drive_read,
        "drive_download": drive_download,
    }

    if writes:
        tools.extend(
            [
                {
                    "name": "drive_upload",
                    "description": (
                        "Upload a local file to Google Drive as a new file (in a folder or My Drive), "
                        "or replace an existing file's contents (`replace`)."
                    ),
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "path": {"type": "string"},
                            "folder": {"type": "string"},
                            "name": {"type": "string"},
                            "replace": {"type": "string"},
                            "convert": {"type": "boolean"},
                        },
                        "required": ["path"],
                    },
                },
                {
                    "name": "drive_create_folder",
                    "description": "Make a folder in Google Drive (in a folder, or My Drive).",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "name": {"type": "string"},
                            "parent": {"type": "string"},
                        },
                        "required": ["name"],
                    },
                },
            ]
        )

        def drive_upload(args: dict[str, Any]) -> dict[str, Any]:
            source = _local_path(str(args["path"]))
            if not source.is_file():
                raise ValueError(f"{args['path']} isn't a file")
            size = source.stat().st_size
            ext = source.suffix.lower()
            mime = mimetypes.guess_type(source.name)[0] or "application/octet-stream"
            meta: dict[str, Any] = {}
            if args.get("name") and str(args["name"]).strip():
                meta["name"] = str(args["name"]).strip()
            if args.get("replace"):
                path = f"/upload/drive/v3/files/{urllib.parse.quote(_file_id(str(args['replace'])))}"
                method = "PATCH"
            else:
                meta.setdefault("name", source.name)
                if args.get("folder"):
                    meta["parents"] = [_file_id(str(args["folder"]))]
                if args.get("convert"):
                    kind = CONVERT_TO.get(ext)
                    if not kind:
                        raise ValueError(f"A {ext or 'file without an extension'} can't be converted to a Google file")
                    meta["mimeType"] = f"application/vnd.google-apps.{kind}"
                path = "/upload/drive/v3/files"
                method = "POST"
            status, rhdrs, body = _drive_req(
                method,
                f"{path}?uploadType=resumable&{ALL_DRIVES}&fields={FIELDS}",
                headers={
                    "Content-Type": "application/json; charset=UTF-8",
                    "X-Upload-Content-Type": mime,
                    "X-Upload-Content-Length": str(size),
                },
                data=json.dumps(meta).encode("utf-8"),
            )
            if not (200 <= status < 300):
                raise _drive_err(status, body)
            session = rhdrs.get("location")
            if not session:
                raise RuntimeError("Google Drive didn't start the upload")
            api_origin = urllib.parse.urlsplit(GOOGLE_API)[:2]
            ses_origin = urllib.parse.urlsplit(session)[:2]
            if ses_origin != api_origin:
                raise RuntimeError("Google Drive returned an unexpected upload URL")
            pstatus, _, pbody = _http_request(
                "PUT",
                session,
                headers={"Content-Type": mime, "Content-Length": str(size)},
                data=source.read_bytes(),
                timeout=300.0,
            )
            if not (200 <= pstatus < 300):
                raise _drive_err(pstatus, pbody)
            f = json.loads(pbody.decode("utf-8"))
            verb = "Replaced the contents of" if args.get("replace") else "Uploaded"
            link = f", {f['webViewLink']}" if f.get("webViewLink") else ""
            return tool_text(f"{verb} {f['name']} ({_fmt_size(size)}): id {f['id']}{link}")

        def drive_create_folder(args: dict[str, Any]) -> dict[str, Any]:
            name = str(args.get("name") or "").strip()
            if not name:
                raise ValueError("The folder needs a name")
            meta: dict[str, Any] = {"name": name, "mimeType": FOLDER}
            if args.get("parent"):
                meta["parents"] = [_file_id(str(args["parent"]))]
            f = _drive_json(
                "POST",
                f"/drive/v3/files?{ALL_DRIVES}&fields={FIELDS}",
                headers={"Content-Type": "application/json; charset=UTF-8"},
                data=json.dumps(meta).encode("utf-8"),
            )
            return tool_text(f"Made the folder {f['name']}: id {f['id']}")

        handlers["drive_upload"] = drive_upload
        handlers["drive_create_folder"] = drive_create_folder

    run_mcp_server("jardin-drive", tools, handlers)


# ----------------------------------------------------------------- Colab MCP proxy


def serve_colab() -> None:
    session_id: str | None = None
    for raw in sys.stdin:
        line = raw.strip()
        if not line:
            continue
        try:
            msg = json.loads(line)
        except Exception as e:
            err_result(None, -32700, f"Invalid JSON: {e}")
            continue
        if not isinstance(msg, dict):
            continue
        has_id = "id" in msg and msg.get("id") is not None
        req_id = msg.get("id")
        payload = json.dumps(msg).encode("utf-8")
        try:
            for attempt in range(2):
                tok = access_token("colab", renew=attempt > 0)
                hdrs = {
                    "Authorization": f"Bearer {tok}",
                    "Content-Type": "application/json",
                    "Accept": "application/json, text/event-stream",
                }
                if session_id:
                    hdrs["Mcp-Session-Id"] = session_id
                status, rhdrs, body = _http_request("POST", COLAB_MCP_URL, hdrs, payload, timeout=600.0)
                if status == 401 and attempt == 0:
                    continue
                if "mcp-session-id" in rhdrs:
                    session_id = rhdrs["mcp-session-id"]
                if status == 202 or (not has_id and 200 <= status < 300):
                    break
                if not (200 <= status < 300):
                    if has_id:
                        err_result(req_id, -32000, f"Colab MCP answered HTTP {status}: {body.decode('utf-8', 'replace')[:400]}")
                    break
                ctype = rhdrs.get("content-type", "")
                if "text/event-stream" in ctype:
                    for sse_line in body.decode("utf-8", "replace").splitlines():
                        if sse_line.startswith("data:"):
                            chunk = sse_line[5:].strip()
                            if chunk:
                                try:
                                    send_json(json.loads(chunk))
                                except Exception:
                                    pass
                elif body.strip():
                    send_json(json.loads(body.decode("utf-8")))
                break
        except Exception as e:
            if has_id:
                err_result(req_id, -32000, f"Colab MCP error: {e}")


# ----------------------------------------------------------------- main


def main() -> None:
    mode = sys.argv[1] if len(sys.argv) > 1 else ""
    if mode == "sessions":
        serve_sessions()
    elif mode == "drive":
        serve_drive()
    elif mode == "colab":
        serve_colab()
    elif mode == "hook":
        run_hook()
    else:
        sys.stderr.write("usage: agy_jardin_mcp.py {sessions|drive|colab|hook}\n")
        sys.exit(2)


if __name__ == "__main__":
    main()
