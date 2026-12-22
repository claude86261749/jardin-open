#!/usr/bin/env python3
"""Create a self-contained Jardin data folder with mock chats and code sessions.

Useful for UI renders/screenshots without real AI Studio, agy or pi accounts:

    python3 tests/mock_state.py /tmp/jardin-mock
    JARDIN_DATA=/tmp/jardin-mock JARDIN_UI="$PWD/ui" target/debug/jardin
    # open the URL in signin-url

It writes state.db (multiple chats and code sessions), project folders and files, and stopped
pi session conversations (including a code reply linking a downloadable zip). Existing data in
the directory is kept unless --force is passed.
"""

import argparse
import base64
import hashlib
import json
import os
import shutil
import sqlite3
import struct
import subprocess
import sys
import time
import uuid
import zlib

# Deterministic ids make screenshots reproducible.
def hexid(label, n=16):
    return hashlib.sha1(label.encode()).hexdigest()[:n]


def conv_uuid(label):
    return str(uuid.uuid5(uuid.NAMESPACE_URL, "jardin-mock-" + label))


def iso(ts):
    return time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime(ts)) + ".000Z"


def png_bytes(width=240, height=140):
    """A small valid gradient PNG for project/file previews."""
    def crc32(buf):
        c = 0xFFFFFFFF
        for b in buf:
            c ^= b
            for _ in range(8):
                c = (c >> 1) ^ (0xEDB88320 & -(c & 1))
        return (c ^ 0xFFFFFFFF) & 0xFFFFFFFF

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", crc32(kind + data))

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    raw = bytearray()
    for y in range(height):
        raw.append(0)
        for x in range(width):
            raw += bytes((int(40 + 150 * x / width), int(70 + 100 * y / height), 145))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr)
            + chunk(b"IDAT", zlib.compress(bytes(raw), 6)) + chunk(b"IEND", b""))


def write_jsonl(path, lines):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        for line in lines:
            f.write(json.dumps(line, ensure_ascii=False) + "\n")


def pi_message_entry(eid, parent, ts, message):
    return {
        "type": "message",
        "id": eid,
        "parentId": parent,
        "timestamp": iso(ts),
        "message": message,
    }


def assistant_message(text, ts, model="deepseek-ai/DeepSeek-V4.1-Flash-1214",
                      provider="together"):
    return {
        "role": "assistant",
        "content": [{"type": "text", "text": text}],
        "api": "openai-completions",
        "provider": provider,
        "model": model,
        "usage": {
            "input": 1200, "output": 340, "cacheRead": 0, "cacheWrite": 0,
            "totalTokens": 1540, "cost": {"total": 0.0204},
        },
        "stopReason": "stop",
        "timestamp": int(ts * 1000),
    }


def user_message(text, ts):
    return {
        "role": "user",
        "content": [{"type": "text", "text": text}],
        "timestamp": int(ts * 1000),
    }


def make_pi_conversation(data, sid, uuidstr, turns, cwd):
    """Write a stopped pi conversation under the session's state folder."""
    ts = time.time() - 3600
    header = {
        "type": "session", "version": 3, "id": uuidstr,
        "timestamp": iso(ts), "cwd": cwd,
    }
    lines = [header]
    parent = None
    seq = 0
    for role, text in turns:
        seq += 1
        eid = f"e{seq}"
        msg = user_message(text, ts) if role == "user" else assistant_message(text, ts)
        lines.append(pi_message_entry(eid, parent, ts, msg))
        parent = eid
        ts += 45
    path = os.path.join(data, "code", "sessions", sid, "state", "pi-sessions",
                        f"2026-12-01T10-00-00-000Z_{uuidstr}.jsonl")
    write_jsonl(path, lines)
    os.makedirs(os.path.join(data, "code", "sessions", sid, "state", "pi-live"), exist_ok=True)
    os.makedirs(os.path.join(data, "code", "sessions", sid, "workspace"), exist_ok=True)


def create_tables(db):
    db.executescript("""
create table if not exists chats(
  id text primary key, title text not null, created real, updated real,
  settings text not null default '{}', batch_id text, batch_conv text,
  priority integer not null default 0);
create table if not exists messages(
  id text primary key, chat_id text not null, seq integer not null,
  role text not null, text text not null default '', attachments text not null default '[]',
  status text not null, error text, error_kind text, tries integer not null default 0,
  next_try_at real, meta text not null default '{}', created real, updated real);
create index if not exists messages_chat on messages(chat_id, seq);
create index if not exists messages_status on messages(status);
create table if not exists files(
  id text primary key, name text, type text, size integer, created real,
  origin text not null default 'upload', used real, forgotten real);
create table if not exists batches(
  id text primary key, name text, title text, created real,
  manifest text, warnings text not null default '[]', settings text not null default '{}');
create table if not exists code_sessions(
  id text primary key, title text not null, title_auto integer not null default 1,
  created real, updated real, repos text not null default '[]', colab integer not null default 0,
  conversation text, state text not null default 'stopped', detail text, exit_code integer,
  last_active real, project text, account text, agent text,
  ledger_since real, unmatched_inputs integer not null default 0,
  drive integer not null default 0, exa integer not null default 1,
  sessions integer not null default 1, github integer not null default 1,
  skills text not null default '[]');
create table if not exists code_projects(
  name text primary key, description text not null default '', repos text not null default '[]',
  created real, updated real, root text not null default '');
""")
    db.commit()


def add_chat(db, cid, title, updated, settings, messages):
    now = time.time()
    created = updated - 7200
    db.execute(
        "insert into chats(id,title,created,updated,settings,priority) values(?,?,?,?,?,0)",
        (cid, title, created, updated, json.dumps(settings)),
    )
    for i, (role, text, meta) in enumerate(messages):
        mid = hexid(f"chat:{cid}:{i}")
        status = "sent" if role == "user" else "done"
        ts = created + 30 + i * 20
        db.execute(
            "insert into messages(id,chat_id,seq,role,text,attachments,status,tries,meta,created,updated)"
            " values(?,?,?,?,?,?,?,1,?,?,?)",
            (mid, cid, i, role, text, "[]", status, json.dumps(meta), ts, ts),
        )
    db.commit()


def add_project(db, name, description, repos, updated):
    now = time.time()
    db.execute(
        "insert into code_projects(name,description,repos,created,updated,root)"
        " values(?,?,?,?,?,'')",
        (name, description, json.dumps(repos), updated - 86400, updated),
    )
    db.commit()


def add_session(db, data, sid, title, project, updated, turns, cwd):
    uuidstr = conv_uuid(sid)
    now = time.time()
    db.execute(
        "insert into code_sessions(id,title,title_auto,created,updated,repos,colab,conversation,"
        "state,detail,project,account,agent,ledger_since,unmatched_inputs,drive,exa,sessions,github,skills)"
        " values(?,?,0,?,?,'[]',0,?,'stopped',NULL,?,NULL,'pi',?,0,0,1,1,1,'[]')",
        (sid, title, updated - 3600, updated, uuidstr, project, updated - 3600),
    )
    db.commit()
    make_pi_conversation(data, sid, uuidstr, turns, cwd)


def git_clone(folder, source_name, slug):
    """Make a local project clone with a GitHub origin when git is available."""
    git = shutil.which("git")
    if not git:
        return False
    os.makedirs(folder, exist_ok=True)
    try:
        subprocess.run([git, "-C", folder, "init", "-q", "-b", "main"], check=True)
        with open(os.path.join(folder, "README.md"), "w", encoding="utf-8") as f:
            f.write(f"# {source_name}\n\nMock repository for UI rendering.\n")
        subprocess.run([git, "-C", folder, "add", "README.md"], check=True)
        subprocess.run(
            [git, "-c", "user.name=Mock", "-c", "user.email=mock@example.test",
             "-C", folder, "commit", "-q", "-m", "Initial mock commit"],
            check=True,
        )
        subprocess.run(
            [git, "-C", folder, "remote", "add", "origin", f"https://github.com/{slug}.git"],
            check=True,
        )
        return True
    except (subprocess.CalledProcessError, OSError):
        return False


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("data", nargs="?", default="mock-data", help="data folder to create (default: ./mock-data)")
    ap.add_argument("--force", action="store_true", help="replace an existing non-empty folder")
    args = ap.parse_args()

    data = os.path.abspath(args.data)
    if os.path.exists(data):
        if os.listdir(data):
            if not args.force:
                sys.exit(f"{data} is not empty; pass --force to replace it")
            shutil.rmtree(data)
    os.makedirs(data, exist_ok=True)

    db = sqlite3.connect(os.path.join(data, "state.db"))
    create_tables(db)

    now = time.time()

    # ------------------------------------------------------------ regular chats (AI Studio + Gemini app)
    ai = {"provider": "aistudio", "model": "gemini-2.5-pro", "system": "", "controls": {}, "texts": {}, "functions": []}
    ge = {"provider": "gemini", "model": "4 Neon", "system": "", "controls": {}, "texts": {}, "functions": []}
    add_chat(db, "c0ffee01", "Plan a quiet weekend in Kyoto", now - 600, ai, [
        ("user", "Plan a quiet weekend in Kyoto for two people. We like gardens, small cafes and walking.", {}),
        ("model",
         "A gentle two-day plan:\n\n"
         "**Saturday**\n\n"
         "- Morning: walk the Philosopher's Path, then **Honon-in** (arrive early).\n"
         "- Lunch: a small cafe near Nanzen-ji.\n"
         "- Afternoon: **Eikan-do** and a slow walk along the canal.\n\n"
         "**Sunday**\n\n"
         "- Morning: **Ryoan-ji** rock garden.\n"
         "- Lunch: market stalls near Kinkaku-ji.\n"
         "- Afternoon: tea at **Koto-in** before heading home.\n\n"
         "| Day | Must-see | Food |\n| --- | --- | --- |\n"
         "| Sat | Honon-in | Cafe near Nanzen-ji |\n| Sun | Ryoan-ji | Tea at Koto-in |",
         {"provider": "aistudio", "model": "gemini-2.5-pro", "ms": 2240,
          "tokens": {"input": 318, "output": 164}}),
        ("user", "Which of those is easiest by bus?", {}),
        ("model",
         "Honon-in and Nanzen-ji sit on the same north-south bus corridor, so **Saturday is easiest by bus**: "
         "take bus 5 or 203 to the Philosopher's Path area, then continue on foot.",
         {"provider": "aistudio", "model": "gemini-2.5-pro", "ms": 910,
          "tokens": {"input": 402, "output": 77}}),
    ])

    add_chat(db, "c0ffee02", "Explain the fetch error", now - 5400, ai, [
        ("user", "Why does this fail on Safari only?\n\n```js\nconst res = await fetch(url, { cache: 'no-store' });\n```", {}),
        ("model",
         "The code itself is fine. The usual Safari-only cause is a mixed-content or CORS difference. "
         "Check two things first:\n\n"
         "1. The page is HTTPS and `url` is HTTP — Safari blocks that request.\n"
         "2. The endpoint sends a wildcard `Access-Control-Allow-Origin` together with credentials; "
         "Safari rejects that combination.\n\n"
         "```js\nconst res = await fetch(url, {\n  credentials: 'include',\n  mode: 'cors',\n});\n```\n\n"
         "If neither applies, log `res.type` and `res.status` to see whether the request was blocked by CORS.",
         {"provider": "aistudio", "model": "gemini-2.5-pro", "ms": 1870,
          "tokens": {"input": 246, "output": 198}}),
    ])

    add_chat(db, "c0ffee03", "Draft a release note for v2.4", now - 86400, ai, [
        ("user", "Draft a short release note for v2.4. The big changes are offline maps and a faster search index.", {}),
        ("model",
         "## v2.4 — Offline maps and a faster search\n\n"
         "- **Offline maps** are here: download a region before you travel and keep routing when there is no signal.\n"
         "- **Search is faster**: the rebuilt index returns local results in about a quarter of the old time.\n"
         "- Smaller fixes and battery improvements under the hood.\n\n"
         "Thanks for using the app — we'd love your feedback on the new offline mode.",
         {"provider": "aistudio", "model": "gemini-2.5-pro", "ms": 1500,
          "tokens": {"input": 188, "output": 121}}),
    ])

    add_chat(db, "c0ffee04", "Compare two 3D-print profiles", now - 172800, ge, [
        ("user", "Compare 'Draft' and 'Detail' for PLA miniatures in one short paragraph.", {}),
        ("model",
         "'Draft' is much quicker and uses less filament, which suits tabletop pieces, but the layer lines "
         "are visible and small faces lose detail. 'Detail' takes roughly three times as long and uses about "
         "30% more material; the finish is smoother and small features stay crisp. For display pieces, choose "
         "**Detail**; for a quick mock-up, **Draft** is fine.",
         {"provider": "gemini", "model": "4 Neon", "ms": 1320}),
    ])

    # ------------------------------------------------------------ code projects and stopped pi sessions
    kiln = os.path.join(data, "projects", "kiln")
    lantern = os.path.join(data, "projects", "lantern")
    for folder, files in [
        (kiln, {
            "README.md": "# Kiln\n\nA small static site generator for the pottery studio.\n",
            "notes.md": "# Release notes\n\n- The CSS minifier is now pinned.\n- Builds are packaged per release.\n",
            "blue-kiln-fixed.zip": b"PK\x03\x04mock zip payload\n",
            "dist/site.css": "body{font-family:sans-serif;color:#222}\n",
        }),
        (lantern, {
            "README.md": "# Lantern\n\nField-guide documentation site.\n",
            "notes.md": "# Checks\n\n- API examples run in CI.\n",
        }),
    ]:
        os.makedirs(folder, exist_ok=True)
        for rel, content in files.items():
            p = os.path.join(folder, rel)
            os.makedirs(os.path.dirname(p), exist_ok=True)
            mode = "wb" if isinstance(content, (bytes, bytearray)) else "w"
            with open(p, mode) as f:
                f.write(content)
    os.makedirs(os.path.join(kiln, "shots"), exist_ok=True)
    with open(os.path.join(kiln, "shots", "home.png"), "wb") as f:
        f.write(png_bytes())
    with open(os.path.join(lantern, "cover.png"), "wb") as f:
        f.write(png_bytes(200, 120))

    added_kiln = git_clone(os.path.join(kiln, "kiln-site"), "Kiln site", "example/kiln-site")
    git_clone(os.path.join(lantern, "lantern-docs"), "Lantern docs", "example/lantern-docs")
    add_project(db, "kiln", "Static site generator for the pottery studio",
                [{"name": "kiln-site", "base": "main"}] if added_kiln else [], now - 300)
    add_project(db, "lantern", "Field-guide documentation site",
                [{"name": "lantern-docs", "base": "main"}], now - 9000)

    add_session(db, data, "51a7e001", "Fix the broken CSS build", "kiln", now - 120,
                [("user", "The CSS build failed on main. Please fix it and package a zip I can download."),
                 ("assistant",
                  "The minifier was choking on the nested `@media` block in `dist/site.css`. "
                  "I flattened the nesting and reran the build.\n\n"
                  "Download the fixed build here: [blue-kiln-fixed.zip](blue-kiln-fixed.zip)\n\n"
                  "```diff\n- @media (max-width: 700px) { .nav { gap: 8px; } }\n"
                  "+ @media (max-width: 700px) { .nav { display: flex; gap: 8px; } }\n```\n\n"
                  "The report is also in [notes.md](notes.md).")],
                os.path.join(data, "projects", "kiln"))

    add_session(db, data, "51a7e002", "Make the landing page phone-friendly", "kiln", now - 5400,
                [("user", "The landing page looks cramped on a phone. Can you tighten the header spacing?"),
                 ("assistant",
                  "Done. I reduced the header padding below 600px and let the navigation wrap onto a second line.\n\n"
                  "Preview: ![Home page on desktop](shots/home.png)")],
                os.path.join(data, "projects", "kiln"))

    add_session(db, data, "51a7e003", "Review the 404 page copy", "kiln", now - 20000,
                [("user", "Is the 404 page too apologetic? Suggest a shorter version."),
                 ("assistant",
                  "Try: **“That page moved. Try the home page or search for what you need.”** "
                  "It stays friendly without over-apologising.")],
                os.path.join(data, "projects", "kiln"))

    add_session(db, data, "51a7e004", "Check the API examples", "lantern", now - 12000,
                [("user", "Verify the curl examples in the API guide still match the current endpoints."),
                 ("assistant",
                  "I checked both examples:\n\n"
                  "- `GET /v1/guides` — matches.\n"
                  "- `POST /v1/search` — matches, but the sample body is missing the required `limit` field.\n\n"
                  "Updated [notes.md](notes.md) with the missing field.")],
                os.path.join(data, "projects", "lantern"))

    print(data)
    print(f"chats: 4, projects: 2, code sessions: 4")
    print(f"start with: JARDIN_DATA={data} JARDIN_UI={os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), 'ui')} target/debug/jardin")


if __name__ == "__main__":
    main()
