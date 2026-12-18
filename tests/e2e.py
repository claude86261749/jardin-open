"""End-to-end test: real server + real extension in Firefox + the mock AI Studio page.

Run by tests/run-e2e.sh, which starts the mock page and Firefox. This script
starts (and restarts) the server itself, from the command in $SERVER_CMD.
Only the standard library is used.
"""

import io
import json
import os
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.error
import urllib.request

BASE = os.environ.get("E2E_BASE", "http://127.0.0.1:8787")
# The server needs a sign-in now: run-e2e.sh makes its secret and gives us the key.
KEY_SIGNIN = os.environ.get("E2E_KEY", "")
MOCK = "http://localhost:9100/prompts/new_chat"
SERVER_CMD = os.environ["SERVER_CMD"]
SERVER_LOG = os.environ.get("SERVER_LOG", "/dev/null")
TOOLS_DIR = os.environ["TOOLS_DIR"]
results = []
server = None


def start_server():
    global server
    server = subprocess.Popen(SERVER_CMD, shell=True, stdout=open(SERVER_LOG, "a"), stderr=subprocess.STDOUT,
                              start_new_session=True)
    wait(lambda: get("/api/bootstrap"), 30, "server start")


def stop_server():
    os.killpg(server.pid, 9)
    server.wait()
    time.sleep(0.5)


mock = None


def start_mock():
    """The mock AI Studio page's server: stopping it plays a lost internet connection."""
    global mock
    mock = subprocess.Popen(os.environ["MOCK_CMD"], shell=True, start_new_session=True,
                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    wait(lambda: _up(MOCK), 15, "the mock page")


def stop_mock():
    os.killpg(mock.pid, 9)
    mock.wait()


def _up(url):
    try:
        urllib.request.urlopen(url, timeout=2).read()
        return True
    except Exception:
        return False


def _firefox_pids():
    """Firefox (found by its profile) and every process under it."""
    children, roots = {}, []
    for d in os.listdir("/proc"):
        if not d.isdigit():
            continue
        try:
            with open(f"/proc/{d}/stat", "rb") as f:
                ppid = int(f.read().rsplit(b")", 1)[1].split()[1])
            with open(f"/proc/{d}/cmdline", "rb") as f:
                cmd = f.read()
        except (OSError, ValueError, IndexError):
            continue
        children.setdefault(ppid, []).append(int(d))
        if os.environ["FIREFOX_PROFILE"].encode() in cmd and b"web-ext" not in cmd:
            roots.append(int(d))
    out, todo = set(), list(roots)
    while todo:
        p = todo.pop()
        if p not in out:
            out.add(p)
            todo += children.get(p, [])
    return sorted(out)


def sleep_laptop(seconds):
    """A laptop's sleep: the server and Firefox stop, then go on where they were."""
    pids = _firefox_pids()
    assert pids, "Firefox wasn't found"
    os.killpg(server.pid, 19)  # SIGSTOP
    for p in pids:
        os.kill(p, 19)
    time.sleep(seconds)
    for p in pids:
        os.kill(p, 18)  # SIGCONT
    os.killpg(server.pid, 18)


def req(method, path, body=None, raw=None, headers=None):
    data = raw if raw is not None else (json.dumps(body).encode() if body is not None else None)
    r = urllib.request.Request(BASE + path, data=data, method=method, headers=headers or {})
    if KEY_SIGNIN:
        r.add_header("Authorization", f"Bearer {KEY_SIGNIN}")
    if body is not None:
        r.add_header("Content-Type", "application/json")
    try:
        with urllib.request.urlopen(r, timeout=200) as res:
            payload = res.read()
            return json.loads(payload) if res.headers.get_content_type() == "application/json" else (payload, dict(res.headers))
    except urllib.error.HTTPError as e:
        raise AssertionError(f"{method} {path} -> {e.code}: {e.read().decode()[:300]}") from None


def get(path):
    try:
        return req("GET", path)
    except Exception:
        return None


def wait(fn, timeout, what):
    end = time.time() + timeout
    while time.time() < end:
        v = fn()
        if v:
            return v
        time.sleep(0.4)
    raise AssertionError(f"timed out waiting for {what}")


ONLY = [x.strip() for x in os.environ.get("ONLY", "").split(",") if x.strip()]


def check(name, fn):
    # ONLY=word,word runs the scenarios whose names contain one of the words (plus connect and scan).
    if ONLY and name not in ("extension connects", "settings scan") and not any(w in name for w in ONLY):
        return
    t = time.time()
    try:
        fn()
        results.append((name, True, ""))
        print(f"PASS {name} ({time.time() - t:.1f}s)", flush=True)
    except Exception as e:
        results.append((name, False, str(e)))
        print(f"FAIL {name}: {e}", flush=True)


def runner(**cfg):
    return req("PUT", "/api/runner-settings", cfg)


def new_chat(settings=None, title=None):
    return req("POST", "/api/chats", {"settings": settings or {}, "title": title})["id"]


def message(chat_id, mid):
    return next(m for m in req("GET", f"/api/chats/{chat_id}")["messages"] if m["id"] == mid)


def send(chat_id, text, attachments=(), timeout=90, until=("done", "failed", "cancelled")):
    r = req("POST", f"/api/chats/{chat_id}/messages", {"text": text, "attachments": list(attachments)})
    mid = r["answer"]["id"]
    return wait(lambda: (lambda m: m if m["status"] in until else None)(message(chat_id, mid)), timeout, f"answer to {text!r}")


def status():
    return req("GET", "/api/bootstrap")["status"]


# ------------------------------------------------------------------ scenarios

state = {}


def t_connect():
    wait(lambda: status()["bridge"], 60, "extension to connect")


def t_scan():
    r = req("POST", "/api/scan", {"models": True})
    caps = r["capabilities"]
    ids = {m["id"] for m in caps["models"]}
    assert ids == {"gemini-4-hydrogen", "gemini-4-carbon", "gemini-3.8-flash"}, ids
    keys = {c["key"] for c in caps["by_model"]["gemini-4-hydrogen"]["controls"]}
    for k in ["select:Thinking Level", "select:Media resolution", "switch:Structured outputs", "switch:Code execution",
              "switch:Function calling", "number:maxOutputTokens", "chips:Stop sequences", "safety:Harassment"]:
        assert k in keys, (k, keys)
    thinking = next(c for c in caps["by_model"]["gemini-4-hydrogen"]["controls"] if c["key"] == "select:Thinking Level")
    assert thinking["options"] == ["Low", "Medium", "High", "Extra High"], thinking
    fc = next(c for c in caps["by_model"]["gemini-4-hydrogen"]["controls"] if c["key"] == "switch:Function calling")
    ce = next(c for c in caps["by_model"]["gemini-4-hydrogen"]["controls"] if c["key"] == "switch:Code execution")
    assert fc["editable"] and not ce["editable"], (fc, ce)
    assert r["defaults"]["model"] == "gemini-4-hydrogen", r["defaults"]


def t_basic():
    a = state["A"] = new_chat()
    m = send(a, "hello A1")
    assert m["status"] == "done", m
    assert "Echo" in m["text"] and "temporary=true" in m["text"] and "turns=0" in m["text"], m["text"]
    assert "harassment=0" in m["text"], "safety filters weren't turned off"
    assert "MOCK-REASONING" in m["meta"]["thoughts"] and "MOCK-REASONING" not in m["text"], (m["meta"].get("thoughts"), m["text"])
    assert "```\nconsole.log(42);\n```" in m["text"] and "- you said: hello A1" in m["text"], m["text"]
    # Lists, whatever wraps their items: AI Studio's renderer made whole lists vanish.
    assert "- second item" in m["text"] and "1. first step\n2. second step" in m["text"], m["text"]
    assert "Run `make all` with *care* today." in m["text"], m["text"]

    # In a chat (and tab) of its own, before A goes on, so the tab pool test below is unchanged.
    p = new_chat()
    # AI Studio's drawing stalls after the run "ends": the answer is taken only once the turn
    # shows it is finished (its Edit button), not cut off at the stall.
    m = send(p, "stall #pausedraw")
    assert m["status"] == "done" and m["text"].rstrip().endswith("```"), m["text"][-120:]
    # The turn never shows it is finished and the stall outlasts the wait for it: the answer is
    # taken cut off, then completed from the page once AI Studio has drawn the rest.
    m = send(p, "long stall #pausedraw36 #nofinish", timeout=120)
    assert not m["text"].rstrip().endswith("```"), "the stall should have cut this answer off"
    full = wait(lambda: (lambda x: x if x["text"].rstrip().endswith("```") else None)(message(p, m["id"])), 60,
                "the answer to be completed from the page")
    assert full["meta"].get("repaired") and full["text"].startswith(m["text"].rstrip()[:200]), full["meta"]

    m = send(a, "hello A2")
    assert m["status"] == "done" and not m["meta"]["replayed"] and "turns=0" in m["text"], m
    # /api/debug answers without the runner and shows the tab in step with what the server believes.
    d = req("GET", "/api/debug")
    tab = next(t for t in d["tabs"] if t["believed"]["chat"] == a)
    assert tab["in_sync"] and tab["live"]["modelTurns"] == tab["believed"]["model_turns"], tab
    assert d["bridge"]["connected"] and any("run_forever" in " ".join(t["stack"]) for t in d["tasks"]), d["tasks"][:3]


def t_pool():
    b = state["B"] = new_chat()
    assert send(b, "hello B1")["status"] == "done"
    tabs = status()["tabs"]
    assert len(tabs) == 2, tabs
    c = state["C"] = new_chat()
    assert send(c, "hello C1")["status"] == "done"
    assert len(status()["tabs"]) == 2
    m = send(state["A"], "hello A3")  # A was the least recently used, so it was evicted
    assert m["status"] == "done" and m["meta"]["replayed"] and "turns=5" in m["text"], m["text"]
    m = send(c, "hello C2")            # C is still hot
    assert m["status"] == "done" and not m["meta"]["replayed"] and "turns=0" in m["text"], m["text"]


def failing(token, kinds, tries):
    def t():
        chat = new_chat()
        m = send(chat, f"please {token}", timeout=150)
        assert m["status"] == "done", (m["status"], m["error"])
        assert m["tries"] == tries, (m["tries"], m["meta"].get("attempts"))
        got = [a["kind"] for a in m["meta"]["attempts"]]
        assert got == kinds, (got, m["meta"]["attempts"])
    return t


def t_timeout():
    runner(run_timeout=6, max_tries=2)
    try:
        chat = new_chat()
        m = send(chat, "never ends #hang", timeout=120)
        assert m["status"] == "failed" and m["error_kind"] == "timeout" and m["tries"] == 2, m
    finally:
        runner(run_timeout=900, max_tries=5)


def t_settings():
    runner(max_tabs=1)
    s = {"model": "gemini-4-carbon", "system": "Be brief.",
         "controls": {"select:Thinking Level": "Low", "switch:Code execution": True, "number:maxOutputTokens": 1000,
                      "chips:Stop sequences": ["END", "STOP"], "safety:Harassment": 3, "select:Media resolution": "Low"}}
    chat = new_chat(s)
    m = send(chat, "settings test")
    assert m["status"] == "done", m
    t = m["text"]
    for want in ["gemini-4-carbon, thinking Low", "system=[Be brief.]", "tools=Code execution", "max=1000",
                 "stops=END|STOP", "harassment=0"]:
        assert want in t, (want, t)
    assert not m["meta"]["warnings"], m["meta"]["warnings"]
    assert m["meta"]["model"] == "gemini-4-carbon" and m["meta"]["thinking"] == "Low", m["meta"]


def t_system_clear():
    chat = new_chat({"system": "", "controls": {"switch:Code execution": False}})
    m = send(chat, "clear the system")
    assert m["status"] == "done" and "system=[]" in m["text"], (m["text"], m["meta"].get("warnings"))


def t_schema():
    schema = json.dumps({"type": "object", "properties": {"ok": {"type": "boolean"}}})
    chat = new_chat({"controls": {"switch:Structured outputs": True, "switch:Code execution": False},
                     "texts": {"Structured outputs": schema}})
    m = send(chat, "give json #json")
    assert m["status"] == "done", m
    assert json.loads(m["meta"]["plain"])["ok"] is True, m["meta"]["plain"]
    assert m["text"].startswith("```json\n"), m["text"][:80]
    assert "MOCK-REASONING" in m["meta"]["thoughts"], m["meta"].get("thoughts")
    bad = new_chat({"controls": {"switch:Structured outputs": True}, "texts": {"Structured outputs": "{nope"}})
    m = send(bad, "bad schema")
    assert m["status"] == "failed" and m["error_kind"] == "config" and m["tries"] == 1, m


def t_files():
    assert len(status()["tabs"]) <= 1, status()["tabs"]  # lowering max_tabs closed the extra tab
    f = req("POST", "/api/files", raw=b"hello file", headers={"Content-Type": "text/plain", "X-Filename": "a.txt"})
    chat = state["I"] = new_chat({"controls": {"switch:Structured outputs": False}})
    m = send(chat, "with a file", [f["id"]])
    assert m["status"] == "done" and "files=a.txt" in m["text"], m["text"]
    m = send(chat, "no file now")
    assert "files=none" in m["text"] and not m["meta"]["replayed"], m["text"]
    other = new_chat()
    assert send(other, "push the chat out of the only tab")["status"] == "done"
    m = send(chat, "back again")
    assert m["meta"]["replayed"] and "files=a.txt" in m["text"], m["text"]


def t_edit_regenerate():
    chat = state["I"]
    msgs = req("GET", f"/api/chats/{chat}")["messages"]
    last = msgs[-1]
    r = req("POST", f"/api/messages/{last['id']}/regenerate")
    m = wait(lambda: (lambda x: x if x["status"] == "done" else None)(message(chat, r["id"])), 60, "regenerated answer")
    assert len(req("GET", f"/api/chats/{chat}")["messages"]) == len(msgs), "regenerate changed the message count"
    first_user = msgs[0]
    r = req("POST", f"/api/messages/{first_user['id']}/edit", {"text": "edited first", "attachments": []})
    m = wait(lambda: (lambda x: x if x["status"] == "done" else None)(message(chat, r["id"])), 60, "answer after edit")
    msgs = req("GET", f"/api/chats/{chat}")["messages"]
    assert len(msgs) == 2 and msgs[0]["text"] == "edited first" and "turns=0" in m["text"], (len(msgs), m["text"])


def t_outputs_fork_files():
    """Files answers write, the recent-files list, forgetting, and forking."""
    runner(output_files=True)
    try:
        chat = new_chat()
        m = send(chat, "write a file #file")
        assert m["status"] == "done", m
        assert "downloadable files" in m["text"], "the file instructions weren't in the system instructions"
        outs = m.get("outputs") or []
        assert [f["name"] for f in outs] == ["out.txt"], outs
        body, headers = req("GET", f"/api/files/{outs[0]['id']}")
        assert body == b"line one\nline two\n", body
        # Shown in the browser, a file the model wrote runs sandboxed, away from the app.
        assert headers.get("content-security-policy", "").startswith("sandbox"), headers
        up = req("POST", "/api/files", raw=b"mine", headers={"Content-Type": "text/plain", "X-Filename": "mine.txt"})
        recent = req("GET", "/api/files")
        names = [f["name"] for f in recent]
        assert names[:2] == ["mine.txt", "out.txt"], names
        assert all(f["origin"] in ("upload", "output") for f in recent), recent

        # Fork at the answer: a new chat with the conversation up to it, which goes on by replaying it.
        r = req("POST", f"/api/messages/{m['id']}/fork")
        fork = r["chat"]["id"]
        msgs = req("GET", f"/api/chats/{fork}")["messages"]
        assert [x["role"] for x in msgs] == ["user", "model"] and msgs[1]["outputs"][0]["name"] == "out.txt", msgs
        assert r["chat"]["title"].endswith("(fork)") and r["draft"] is None, r
        m2 = send(fork, "go on in the fork", [up["id"]])
        assert m2["status"] == "done" and m2["meta"]["replayed"] and "files=mine.txt" in m2["text"], m2["text"]
        assert len(req("GET", f"/api/chats/{chat}")["messages"]) == 2, "the original chat changed"
        # Fork at your first message: nothing to copy, so a new unsaved chat with it as the draft.
        first = req("GET", f"/api/chats/{chat}")["messages"][0]
        r = req("POST", f"/api/messages/{first['id']}/fork")
        assert r["chat"] is None and r["draft"]["text"] == "write a file #file", r
        # Fork at a later message of yours: the copy ends before it, which comes back as the draft.
        later = req("GET", f"/api/chats/{fork}")["messages"][2]
        r = req("POST", f"/api/messages/{later['id']}/fork")
        assert len(req("GET", f"/api/chats/{r['chat']['id']}")["messages"]) == 2, r
        assert r["draft"]["text"] == "go on in the fork" and r["draft"]["files"][0]["name"] == "mine.txt", r["draft"]

        # Forget: the bytes go, the list drops it, and messages show it as forgotten.
        req("DELETE", f"/api/files/{outs[0]['id']}")
        assert "out.txt" not in [f["name"] for f in req("GET", "/api/files")]
        assert message(chat, m["id"])["outputs"][0]["forgotten"] is True
        try:
            req("GET", f"/api/files/{outs[0]['id']}")
            raise AssertionError("a forgotten file could still be downloaded")
        except AssertionError as e:
            assert "410" in str(e), e
    finally:
        runner(output_files=False)


def t_skills():
    """A skill switched on when a chat starts goes into its instructions and can't change."""
    sk = req("POST", "/api/skills", raw=b"---\nname: \"echo-tutor\"\ndescription: \"For tests\"\n---\n\n# Echo tutor\n\nSay MOCK-SKILL-ON.\n",
             headers={"Content-Type": "text/markdown", "X-Filename": "SKILL.md"})
    assert sk["id"] == "echo-tutor", sk
    assert any(x["id"] == "echo-tutor" for x in req("GET", "/api/skills"))
    chat = new_chat({"skills": ["echo-tutor"]})
    m = send(chat, "teach me")
    assert m["status"] == "done" and "MOCK-SKILL-ON" in m["text"], m["text"][:400]
    try:
        req("PATCH", f"/api/chats/{chat}", {"settings": {"skills": []}})
        raise AssertionError("the skills could be changed after the chat started")
    except AssertionError as e:
        assert "400" in str(e), e
    # Deleting the skill leaves the chat's copy, and a fork keeps it.
    req("DELETE", "/api/skills/echo-tutor")
    m = send(chat, "go on")
    assert "MOCK-SKILL-ON" in m["text"], m["text"][:400]
    fork = req("POST", f"/api/messages/{m['id']}/fork")["chat"]
    assert [x["id"] for x in fork["settings"]["skills"]] == ["echo-tutor"], fork["settings"]
    plain = new_chat()
    assert "MOCK-SKILL-ON" not in send(plain, "no skill")["text"]


def t_stats():
    """Our usage statistics: from what the answers recorded."""
    st = req("GET", "/api/stats?days=7")
    assert len(st["by_day"]) == 7 and st["by_day"][-1]["date"] == st["to"], st["by_day"][-1]
    a = st["totals"]["aistudio"]
    assert a["answers"] > 5 and a["ms"] > 0 and a["chars_in"] > 0 and a["chars_out"] > 0, a
    today = st["by_day"][-1]["providers"]["aistudio"]
    assert today["answers"] == a["answers"], (today, a)
    m = next(x for x in st["models"] if x["provider"] == "aistudio")
    assert m["model"] and m["answers"] > 0, m
    assert req("GET", "/api/stats?days=1")["from"] == st["to"]


def t_cancel():
    chat = new_chat()
    r = req("POST", f"/api/chats/{chat}/messages", {"text": "cancel me #slow12"})
    mid = r["answer"]["id"]
    wait(lambda: message(chat, mid)["status"] == "running" and message(chat, mid).get("partial"), 30, "the run to stream")
    req("POST", f"/api/messages/{mid}/cancel")
    m = wait(lambda: (lambda x: x if x["status"] == "cancelled" else None)(message(chat, mid)), 30, "cancel")
    assert m["error_kind"] == "cancelled"
    # The cancelled message stays in the chat, so it is sent again with the next one.
    after = send(chat, "after cancel")
    assert after["status"] == "done" and "cancel me" in after["text"] and "after cancel" in after["text"], after


TOOLS = '''
def multiply(a: float, b: float) -> float:
    """Multiplies two numbers."""
    return a * b


def add_numbers(a: int, b: int = 0) -> int:
    """Adds two whole numbers.

    Args:
        a: The first number.
        b: The second number.
    """
    return a + b


def always_fails(reason: str) -> str:
    """Fails on purpose."""
    raise RuntimeError(reason)


def _helper():
    pass
'''


def t_functions():
    runner(max_tabs=1)
    os.makedirs(TOOLS_DIR, exist_ok=True)
    with open(os.path.join(TOOLS_DIR, "e2e_tools.py"), "w") as f:
        f.write(TOOLS)
    with open(os.path.join(TOOLS_DIR, "broken.py"), "w") as f:
        f.write("def oops(:\n")
    fns = req("GET", "/api/functions")
    names = {f["name"]: f for f in fns["functions"]}
    assert {"multiply", "add_numbers", "always_fails"} <= set(names) and "_helper" not in names, names
    assert names["add_numbers"]["parameters"]["required"] == ["a"], names["add_numbers"]
    assert names["add_numbers"]["parameters"]["properties"]["b"] == {"type": "integer", "description": "The second number."}
    assert any(e["file"] == "broken.py" for e in fns["errors"]), fns["errors"]

    # Two calls in one turn, answered by the server; the model then answers with their results.
    extra = json.dumps([{"name": "mystery", "description": "Not on the server",
                         "parameters": {"type": "object", "properties": {"q": {"type": "string"}}}}])
    chat = state["F"] = new_chat({"functions": ["multiply", "add_numbers", "always_fails"],
                                  "controls": {"switch:Function calling": True, "switch:Structured outputs": False,
                                               "switch:Code execution": False},
                                  "texts": {"Function calling": extra}})
    m = send(chat, 'sum up #fn:multiply{"a":6,"b":7} #fn:add_numbers{"a":2.0,"b":3}')
    assert m["status"] == "done", (m["status"], m["error"], m["meta"].get("attempts"))
    t = m["text"]
    assert "tools=Function calling" in t and "declared=multiply,add_numbers,always_fails,mystery" in t, t
    assert 'fnresults=[multiply={"result":42};add_numbers={"result":5}]' in t, t
    calls = m["meta"]["calls"]
    assert [(c["name"], c["response"]) for c in calls] == [("multiply", {"result": 42}), ("add_numbers", {"result": 5})], calls
    assert t.startswith("**Echo**"), f"the call's turn leaked into the answer text: {t[:80]!r}"

    # Two rounds; a function that raises and one the server doesn't have answer with errors.
    # This time AI Studio shows the responses in a model turn.
    m = send(chat, 'again #fn:always_fails{"reason":"on-purpose"} #fn2:mystery{"q":"x"} #fnmodelturn')
    assert m["status"] == "done", (m["status"], m["error"])
    assert not m["meta"]["replayed"], "the chat should have continued in its tab"
    calls = m["meta"]["calls"]
    assert [c["name"] for c in calls] == ["always_fails", "mystery"], calls
    assert "on-purpose" in calls[0]["response"]["error"] and "no function named" in calls[1]["response"]["error"], calls
    assert 'fnresults=[always_fails={"error":"RuntimeError: on-purpose"};mystery=' in m["text"], m["text"]

    # Replayed in a new Temporary chat, the transcript carries the earlier calls.
    other = new_chat({"controls": {"switch:Function calling": False}})
    assert send(other, "take the tab")["status"] == "done"
    m = send(chat, "and now?")
    assert m["status"] == "done" and m["meta"]["replayed"], m
    assert "fncalls_in_transcript=4" in m["text"] and not m["meta"]["calls"], m["text"]

    # After its calls the model ends without an answer (seen on the real page): it is asked to
    # go on in the same chat, where the results still are, instead of running everything again.
    m = send(chat, 'empty #fn:multiply{"a":3,"b":3} #fn:add_numbers{"a":1,"b":2} #fnempty')
    assert m["status"] == "done" and m["tries"] == 1 and m["meta"]["nudged"], (m["status"], m["error"], m["meta"].get("nudged"))
    assert [c["response"] for c in m["meta"]["calls"]] == [{"result": 9}, {"result": 3}], m["meta"]["calls"]
    assert "Please go on" in m["text"] and m["text"].startswith("**Echo**"), m["text"]

    # It doesn't answer then either: no answer (retried, not "unreadable"), and the page is saved.
    runner(max_tries=1)
    try:
        m = send(chat, 'empty again #fn:multiply{"a":3,"b":3} #fn:add_numbers{"a":1,"b":2} #fnemptyall')
        assert m["status"] == "failed" and m["error_kind"] == "unavailable", (m["error_kind"], m["error"])
        assert "after its function calls" in m["error"], m["error"]
        saved = m["error"].split("saved to ")[1].rstrip(")")
        dump = json.load(open(saved))
        assert dump["why"] == "no-answer" and dump["modelTurnsFromRun"][0]["calls"][0]["name"] == "multiply", dump.keys()
    finally:
        runner(max_tries=5)

    # The model keeps calling: stop after the configured number of rounds.
    runner(max_function_rounds=1)
    try:
        m = send(chat, 'loop #fn:multiply{"a":1,"b":1} #fn2:multiply{"a":2,"b":2}')
        assert m["status"] == "failed" and m["error_kind"] == "functions" and m["tries"] == 1, m
    finally:
        runner(max_function_rounds=10)

    # With the switch off, selected functions aren't declared.
    plain = new_chat({"functions": ["multiply"], "controls": {"switch:Function calling": False}})
    m = send(plain, "no functions #fn:multiply")
    assert m["status"] == "done" and "tools=none" in m["text"] and "fnresults=[]" in m["text"], m["text"]


def tool_test(name, **args):
    return req("POST", "/api/tools/test", {"name": name, "args": args})


def t_tools():
    tools = req("GET", "/api/tools")
    sets = {t["id"]: t for t in tools["toolsets"]}
    assert {"browser", "shell"} <= set(sets) and "basics" not in sets, list(sets)
    assert sets["browser"]["status"]["ok"] and sets["shell"]["status"]["ok"], (sets["browser"]["status"], sets["shell"]["status"])
    assert sets["shell"]["settings"]["memory_mb"] == 8192 and sets["shell"]["settings"]["cpu_cores"] == 1

    # Tool files are written, loaded and run at once.
    r = req("PUT", "/api/tools/files/e2e_new.py", {})
    assert r["functions"] == ["word_count"] and r["error"] is None, r
    assert tool_test("word_count", text="a b c")["response"] == {"words": 3, "characters": 5}
    r = req("PUT", "/api/tools/files/e2e_new.py", {"source": "def word_count(text: str) -> int:\n    return 7\n"})
    assert tool_test("word_count", text="x")["response"] == {"result": 7}, "an edited file wasn't used"
    req("DELETE", "/api/tools/files/e2e_new.py")
    assert "word_count" not in {f["name"] for f in req("GET", "/api/functions")["functions"]}

    # Turned off: not offered, not run.
    req("PUT", "/api/tools/config", {"disabled": ["shell_reset"]})
    assert "shell_reset" not in {f["name"] for f in req("GET", "/api/functions")["functions"]}
    assert "turned off" in tool_test("shell_reset")["response"]["error"]
    req("PUT", "/api/tools/config", {"disabled": []})
    try:
        req("PUT", "/api/tools/config", {"settings": {"shell": {"memory_mb": "lots"}}})
        raise AssertionError("a bad setting was accepted")
    except AssertionError as e:
        assert "400" in str(e), e

    # The shell sandbox: runs code, keeps files, sees nothing of this computer, has no network, has limits.
    r = tool_test("shell_run", command="echo hi > f.txt; cat f.txt; python3 -c 'print(6*7)'; id -u; ls /home /root 2>&1 | head -2")["response"]
    assert r["exit_code"] == 0 and "hi\n42\n1000\n" in r["stdout"] and "No such file" in r["stdout"], r
    assert tool_test("shell_read_file", path="f.txt")["response"]["content"] == "hi\n"
    # Only the sandbox's own store paths are mounted, and with them everything its programs need:
    # numpy imports, curl runs, and C builds against the libraries' headers and runs.
    r = tool_test("shell_run", command="""ls /nix/store | grep -ciE 'firefox|playwright|fastapi|bubblewrap'
python3 -c 'import numpy, PIL, requests; print("numpy", numpy.arange(4).sum())'
curl --version | head -1 | cut -d' ' -f1
cat > z.c <<'X'
#include <stdio.h>
#include <zlib.h>
#include <openssl/sha.h>
#include <curl/curl.h>
int main(void) { unsigned char d[32]; SHA256((const unsigned char*)"x", 1, d); printf("zlib %s sha %02x curl %d\\n", zlibVersion(), d[0], curl_global_init(0)); return 0; }
X
gcc z.c -o z -lz -lcrypto -lcurl && ./z""")["response"]
    assert r["stdout"].splitlines()[0] == "0", ("store paths outside the sandbox's closure are visible", r)
    assert "numpy 6" in r["stdout"] and "\ncurl\n" in r["stdout"] and "sha 2d curl 0" in r["stdout"], r
    r = tool_test("shell_run", command=f"curl -sS -m 5 {BASE}/api/tools")["response"]
    assert r["exit_code"] != 0, ("the sandbox reached the server", r)
    req("PUT", "/api/tools/config", {"settings": {"shell": {"memory_mb": 200, "cpu_seconds": 3}}})
    try:
        r = tool_test("shell_run", command="python3 -c 'x = [bytearray(2**20) for _ in range(1000)]'")["response"]
        assert "memory" in r.get("killed", "") or "MemoryError" in r["stderr"], r
        r = tool_test("shell_run", command="python3 -c 'while True: pass'")["response"]
        assert "CPU" in r.get("killed", ""), r
    finally:
        req("PUT", "/api/tools/config", {"settings": {"shell": {"memory_mb": 8192, "cpu_seconds": 60}}})

    # The browser: blocks this computer by default, otherwise reads pages and takes screenshots.
    r = tool_test("browser_navigate", url=MOCK)["response"]
    assert "ERR_BLOCKED_BY_CLIENT" in r.get("error", ""), r
    req("PUT", "/api/tools/config", {"settings": {"browser": {"block_private": False}}})
    try:
        r = tool_test("browser_navigate", url=MOCK)
        assert r["response"]["title"] == "Mock AI Studio" and "button" in r["response"]["elements"], r["response"]
        assert r["files"] and r["files"][0]["type"] == "image/jpeg", r["files"]
        shot = req("GET", f"/api/files/{r['files'][0]['id']}")[0]
        assert shot[:2] == b"\xff\xd8", "the screenshot isn't a JPEG"
        r = tool_test("browser_evaluate", javascript="document.querySelectorAll('[role=switch]').length")["response"]
        assert r["result"] == 5, r
        r = tool_test("browser_evaluate", javascript="[navigator.webdriver, navigator.userAgent]")["response"]
        assert r["result"][0] is False and "Headless" not in r["result"][1], r
    finally:
        req("PUT", "/api/tools/config", {"settings": {"browser": {"block_private": True}}})
        tool_test("browser_close")

    # Through a chat: the model calls the sandbox and gets its output.
    chat = new_chat({"functions": ["shell_run"], "controls": {"switch:Function calling": True,
                     "switch:Structured outputs": False, "switch:Code execution": False}})
    m = send(chat, 'run it #fn:shell_run{"command":"echo\\u0020sandbox-$((6*7))"}', timeout=120)
    assert m["status"] == "done", (m["status"], m["error"])
    assert m["meta"]["calls"][0]["response"]["stdout"] == "sandbox-42\n", m["meta"]["calls"]
    assert "sandbox-42" in m["text"], m["text"]


KEY = "ab" * 32


def make_batch():
    files = {
        "batch.json": json.dumps({
            "format": "aistudio-batch/1", "id": "b1", "title": "Test batch",
            "settings": {"model": "gemini-3.8-flash", "thinking": "Medium", "tools": ["Code execution"], "maxOutputTokens": 2048},
            "system": "chat/system.md", "schema": None,
            "conversations": [
                {"id": "0001-photo", "message": "chat/message.md", "attachments": ["prompts/0001-photo/target.png"], "dir": "prompts/0001-photo"},
                {"id": "0002-text", "message": "chat/message.md", "attachments": [], "dir": "prompts/0002-text"},
            ]}),
        "TASK.md": "Shared task text.\n",
        "chat/system.md": "Batch system.\n",
        "chat/message.md": "{{TASK.md}}\n\n---\n\n{{prompt.md}}\n",
        "prompts/0001-photo/prompt.md": "Describe the photo. MARK-0001\n",
        "prompts/0001-photo/target.png": b"\x89PNG\r\n\x1a\nfake",
        "prompts/0002-text/prompt.md": "Just text {{missing.md}} MARK-0002\n",
    }
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz") as tf:
        for path, data in files.items():
            data = data.encode() if isinstance(data, str) else data
            info = tarfile.TarInfo(f"testbatch/{path}")
            info.size = len(data)
            tf.addfile(info, io.BytesIO(data))
    with tempfile.NamedTemporaryFile(suffix=".tar.gz") as plain:
        plain.write(buf.getvalue())
        plain.flush()
        return subprocess.run(["openssl", "enc", "-aes-256-ctr", "-pbkdf2", "-pass", f"pass:{KEY}", "-in", plain.name],
                              check=True, capture_output=True).stdout


def t_batch():
    runner(max_tabs=2)
    archive = make_batch()
    b = req("POST", "/api/batches", raw=archive, headers={"X-Batch-Key": KEY, "Content-Type": "application/octet-stream"})
    assert b["counts"]["total"] == 2, b
    assert any("missing.md" in w for w in b["warnings"]), b["warnings"]
    # An imported batch waits for Start.
    time.sleep(3)
    detail = req("GET", f"/api/batches/{b['id']}")
    assert detail["counts"].get("held") == 2 and not detail["counts"].get("done"), detail["counts"]
    # Settings changed before Start reach every chat in the batch.
    settings = detail["settings"]
    settings["controls"]["select:Thinking Level"] = "Low"
    req("PATCH", f"/api/batches/{b['id']}", {"settings": settings})
    for c in detail["chats"]:
        got = req("GET", f"/api/chats/{c['id']}")["settings"]["controls"]["select:Thinking Level"]
        assert got == "Low", got
    assert req("POST", f"/api/batches/{b['id']}/start")["started"] == 2
    wait(lambda: req("GET", f"/api/batches/{b['id']}")["counts"].get("done") == 2, 120, "batch to finish")
    detail = req("GET", f"/api/batches/{b['id']}")
    chat = next(c for c in detail["chats"] if c["batch_conv"] == "0001-photo")
    msgs = req("GET", f"/api/chats/{chat['id']}")["messages"]
    assert msgs[0]["text"] == "Shared task text.\n\n---\n\nDescribe the photo. MARK-0001", repr(msgs[0]["text"])
    ans = msgs[1]["text"]
    for want in ["gemini-3.8-flash, thinking Low", "system=[Batch system.]", "tools=Code execution", "max=2048",
                 "files=target.png", "MARK-0001"]:
        assert want in ans, (want, ans)
    # A batch chat can be continued like any other.
    assert send(chat["id"], "follow-up in a batch chat")["status"] == "done"

    try:
        req("POST", f"/api/batches/{b['id']}/export", {"key": "wrong" * 10})
        raise AssertionError("export accepted a wrong key")
    except AssertionError as e:
        assert "400" in str(e), e
    sealed, headers = req("POST", f"/api/batches/{b['id']}/export", {"key": KEY})
    headers = {k.lower(): v for k, v in headers.items()}
    assert headers["x-results"] == "2", headers
    out = subprocess.run(["openssl", "enc", "-d", "-aes-256-ctr", "-pbkdf2", "-pass", f"pass:{KEY}"],
                         input=sealed, check=True, capture_output=True).stdout
    with tarfile.open(fileobj=io.BytesIO(out), mode="r:gz") as tf:
        names = tf.getnames()
        assert "testbatch/TASK.md" in names and "testbatch/prompts/0001-photo/target.png" in names, names
        r1 = json.load(tf.extractfile("testbatch/results/0001-photo.json"))
        r2 = json.load(tf.extractfile("testbatch/results/0002-text.json"))
    assert r1["status"] == "done" and "MARK-0001" in r1["text"] and r1["model"] == "gemini-3.8-flash", r1
    assert r1["thinking"] == "Low" and r1["tries"] == 1 and r1["at"], r1
    assert "MOCK-REASONING" in (r1["thoughts"] or ""), r1
    assert r2["status"] == "done" and "{{missing.md}}" in r2["text"], r2


def t_priority():
    """Your own chats run before queued batch chats."""
    runner(paused=True)
    archive = make_batch()
    b = req("POST", "/api/batches", raw=archive, headers={"X-Batch-Key": KEY})
    req("POST", f"/api/batches/{b['id']}/start")
    chat = new_chat()
    r = req("POST", f"/api/chats/{chat}/messages", {"text": "me first"})
    runner(paused=False)
    m = wait(lambda: (lambda x: x if x["status"] == "done" else None)(message(chat, r["answer"]["id"])), 60, "my answer")
    detail = req("GET", f"/api/batches/{b['id']}")
    firsts = []
    for c in detail["chats"]:
        msgs = req("GET", f"/api/chats/{c['id']}")["messages"]
        firsts.append(msgs[1]["meta"].get("at") or 1e18)
    assert m["meta"]["at"] < min(firsts), "a batch chat ran before the interactive one"
    wait(lambda: req("GET", f"/api/batches/{b['id']}")["counts"].get("done") == 2, 120, "second batch")
    req("DELETE", f"/api/batches/{b['id']}")


def t_restart():
    chat = new_chat()
    r = req("POST", f"/api/chats/{chat}/messages", {"text": "survive a restart #slow6"})
    mid = r["answer"]["id"]
    wait(lambda: message(chat, mid)["status"] == "running", 30, "run to start")
    time.sleep(1.5)
    tabs_before = len(status()["tabs"])
    stop_server()
    start_server()
    wait(lambda: status()["bridge"], 30, "extension to reconnect")
    m = wait(lambda: (lambda x: x if x["status"] in ("done", "failed") else None)(message(chat, mid)), 90, "answer after restart")
    assert m["status"] == "done" and m["tries"] >= 2, m
    assert len(status()["tabs"]) == tabs_before, (status()["tabs"], tabs_before)


def t_account():
    """The account in Runner settings moves the tabs to it."""
    runner(aistudio_url=MOCK.replace("/prompts/", "/u/2/prompts/"))
    try:
        m = send(new_chat(), "on account 2")
        assert m["status"] == "done", m
        tabs = status()["tabs"]
        assert any("/u/2/prompts/" in (t["url"] or "") for t in tabs), tabs
    finally:
        runner(aistudio_url=MOCK)


def t_accounts():
    """Several Google accounts for chats: the one chosen moves the tabs to it and is noted on the
    answer; a usage limit is that account's, so switching to another runs the waiting message."""
    runner(chat_accounts=[{"n": 0, "label": "Personal"}, {"n": 3, "label": "Work"}], chat_account=3)
    try:
        m = send(new_chat(), "as Work")
        assert m["status"] == "done", m
        assert m["meta"]["account"] == {"n": 3, "label": "Work"}, m["meta"].get("account")
        assert any("/u/3/prompts/" in (t["url"] or "") for t in status()["tabs"]), status()["tabs"]
        chat = new_chat()
        r = req("POST", f"/api/chats/{chat}/messages", {"text": "please #quota1accounts"})
        mid = r["answer"]["id"]
        w = wait(lambda: (lambda x: x if x["status"] == "retrying" else None)(message(chat, mid)), 60, "Work's limit")
        assert w["error_kind"] == "limit", w
        st = status()
        assert "aistudio" in st["limits"], st["limits"]
        assert [a["label"] for a in st["accounts"] if a["limits"]] == ["Work"], st["accounts"]
        runner(chat_account=0)  # Personal has no limit: the message runs now, there
        assert not status()["limits"], status()["limits"]
        done = wait(lambda: (lambda x: x if x["status"] in ("done", "failed") else None)(message(chat, mid)), 90, "the answer as Personal")
        assert done["status"] == "done" and done["meta"]["account"]["label"] == "Personal", (done["status"], done["meta"].get("account"))
        assert any("/u/0/prompts/" in (t["url"] or "") for t in status()["tabs"]), status()["tabs"]
        try:
            runner(chat_account=7)
            taken = True
        except AssertionError as e:
            taken = False
            assert "-> 400" in str(e), e
        assert not taken, "an account that isn't in the list was taken"
    finally:
        runner(chat_account=3)
        req("POST", "/api/limits/aistudio/clear")
        runner(chat_accounts=[], chat_account=-1)


def t_colab():
    """Colab's compute units, read by plugin/colab.js in a Colab tab of its own (the mock Colab on
    127.0.0.1): as the account in Settings (found as u/1 by the account each page shows), with the
    page's sign-in, never a chat tab."""
    try:
        runner(colab_account="me@example.com")
        c = req("POST", "/api/colab/refresh")
        assert c["error"] is None, c["error"]
        assert c["balance"] == 42.5 and c["rate"] == 1.76, c
        assert c["account_seen"] == "me@example.com" and c["authuser"] == 1, (c["account_seen"], c["authuser"])
        assert [r["endpoint"] for r in c["running"]] == ["gpu-t4-s-mock"] and c["running"][0]["accelerator"] == "T4", c["running"]
        tabs = status()["tabs"]
        assert not any("127.0.0.1" in (t["url"] or "") for t in tabs), f"the Colab tab became a chat tab: {tabs}"
        m = send(new_chat(), "chat beside a Colab tab")  # the pool goes on as before
        assert m["status"] == "done", m
        c = req("POST", "/api/colab/runtimes/gpu-t4-s-mock/stop")
        assert c["error"] is None and not c["running"], c
        assert c["ended"] and c["ended"][0]["endpoint"] == "gpu-t4-s-mock", c["ended"]
        runner(colab_account="someone.else@example.com")
        c = req("POST", "/api/colab/refresh")
        assert c["error"] and c["error"]["kind"] == "signin" and "first@example.com (u/0)" in c["error"]["message"], c["error"]
    finally:
        runner(colab_account="")


def t_quota():
    """A usage limit with a reset time: the message waits for it without using up tries, and
    clearing the limit runs it at once."""
    chat = new_chat()
    r = req("POST", f"/api/chats/{chat}/messages", {"text": "please #quota1"})
    mid = r["answer"]["id"]
    m = wait(lambda: (lambda x: x if x["status"] == "retrying" else None)(message(chat, mid)), 60, "the limit")
    assert m["error_kind"] == "limit", m
    assert m["tries"] == 0, m["tries"]
    assert 4.5 * 3600 < m["next_try_at"] - time.time() < 5.5 * 3600, m["next_try_at"] - time.time()
    st = status()
    assert "aistudio" in st["limits"], st["limits"]
    # Another chat on the same site waits too, without trying.
    other = new_chat()
    r2 = req("POST", f"/api/chats/{other}/messages", {"text": "waits for the reset"})
    m2 = wait(lambda: (lambda x: x if x["status"] == "retrying" else None)(message(other, r2["answer"]["id"])), 30, "the second to wait")
    assert m2["error_kind"] == "limit" and m2["tries"] == 0, m2
    req("POST", "/api/limits/aistudio/clear")
    for c, i in ((chat, mid), (other, r2["answer"]["id"])):
        done = wait(lambda: (lambda x: x if x["status"] in ("done", "failed") else None)(message(c, i)), 90, "the answer after clearing")
        assert done["status"] == "done", (done["status"], done["error"])
    assert not status()["limits"], status()["limits"]


def t_sleep():
    """The laptop sleeps mid-answer and the wifi is gone for a while after it wakes up."""
    runner(max_tabs=1)
    chat = new_chat()
    assert send(chat, "before the sleep")["status"] == "done"
    r = req("POST", f"/api/chats/{chat}/messages", {"text": "a long answer #slow20"})
    mid = r["answer"]["id"]
    wait(lambda: message(chat, mid)["status"] == "running" and message(chat, mid).get("partial"), 30, "the answer to stream")
    stop_mock()            # the wifi goes with the sleep
    sleep_laptop(25)
    t0 = time.time()
    req("GET", "/api/bootstrap")
    assert time.time() - t0 < 3, f"the server took {time.time() - t0:.1f}s to answer after waking up"
    time.sleep(12)         # awake, the wifi still reconnecting
    start_mock()
    m = wait(lambda: (lambda x: x if x["status"] in ("done", "failed") else None)(message(chat, mid)), 240,
             "the answer after the sleep")
    print("   after the sleep:", m["status"], m["tries"], [(a["kind"], a["error"][:70]) for a in m["meta"].get("attempts", [])])
    assert m["status"] == "done", (m["status"], m["error"])
    # The server's picture of the tab matches the tab, and the chat goes on in it.
    d = req("GET", "/api/debug")
    assert all(t["in_sync"] for t in d["tabs"] if t["believed"]["chat"] == chat and not t["believed"]["dirty"]), d["tabs"]
    m = send(chat, "after the sleep")
    assert m["status"] == "done", (m["status"], m["error"])


def t_hot_after_restart():
    """Tabs are adopted again after a restart, and a chat they hold stays hot."""
    chat = state["C"]
    stop_server()
    start_server()
    wait(lambda: status()["bridge"], 30, "extension to reconnect")
    wait(lambda: len(status()["tabs"]) >= 1, 20, "tabs to be adopted")
    m = send(chat, "still hot?")
    assert m["status"] == "done", m


def main():
    start_mock()
    start_server()
    try:
        runner(aistudio_url=MOCK, output_files=False, max_tabs=2, max_tries=5, backoff_base=1, backoff_max=4, rate_limit_base=2,
               stable_ms=800, reload_after_failures=2, run_timeout=900, paused=False)
        check("extension connects", t_connect)
        check("settings scan", t_scan)
        check("chat and continuation", t_basic)
        check("tab pool, eviction and replay", t_pool)
        check("model unavailable is retried", failing("#unavailable2a", ["unavailable", "unavailable"], 3))
        check("rate limit is retried", failing("#ratelimit1b", ["rate_limit"], 2))
        check("dropped stream is retried", failing("#drop1c", ["unavailable"], 2))
        check("page reload mid-run is retried", failing("#reload1d", ["network"], 2))
        check("hung run times out", t_timeout)
        check("run settings are applied", t_settings)
        check("system instructions can be cleared", t_system_clear)
        check("structured outputs schema", t_schema)
        check("attachments and re-attach on replay", t_files)
        check("regenerate and edit", t_edit_regenerate)
        check("output files, recent files, forget and fork", t_outputs_fork_files)
        check("skills: on at the start, then fixed", t_skills)
        check("cancel a running message", t_cancel)
        check("usage statistics", t_stats)
        check("function calls answered by the server", t_functions)
        check("tools: files, settings, shell sandbox and browser", t_tools)
        check("batch import, run and export", t_batch)
        check("own chats run before batch chats", t_priority)
        check("usage limit waits for its reset", t_quota)
        check("account in Runner settings is used", t_account)
        check("several Google accounts: switch, limits per account", t_accounts)
        check("colab: compute units and runtimes through the extension", t_colab)
        check("laptop sleep with the wifi gone", t_sleep)
        check("server restart mid-run", t_restart)
        check("hot tab survives server restart", t_hot_after_restart)
    finally:
        stop_server()
        stop_mock()
    failed = [r for r in results if not r[1]]
    print(f"\n{len(results) - len(failed)}/{len(results)} passed")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
