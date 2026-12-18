"""Serves the mock AI Studio page at http://localhost:PORT/prompts/new_chat (and /u/N/...).

Addressed as 127.0.0.1 instead, it's a mock Colab (for plugin/colab.js): a page naming the
account of its ?authuser=N (signed in to two: N=1 is me@example.com; an email isn't taken, as on
the real one, and is the first account) that sets a sign-in cookie, and Colab's /tun/m
endpoints, which answer only with that cookie (as the page's own requests carry it), only for
authuser=1, and start with ")]}'".
"""
import http.server
import json
import pathlib
import sys
import urllib.parse

PAGE = (pathlib.Path(__file__).parent / "index.html").read_bytes()
ACCOUNTS = ["first@example.com", "me@example.com"]


def colab_page(authuser):
    n = int(authuser) if authuser.isdigit() and int(authuser) < len(ACCOUNTS) else 0
    return f"""<!doctype html><html><head><title>Welcome to Colab</title></head><body>
<header><a href="#" aria-label="Google Account: Someone&#10;({ACCOUNTS[n]})">M</a></header>
<main>Colab (mock)</main></body></html>""".encode()


COLAB = {"balance": 42.5, "rate": 1.76,
         "assignments": [{"endpoint": "gpu-t4-s-mock", "variant": 1, "accelerator": "T4", "machineShape": 0}]}


class Handler(http.server.BaseHTTPRequestHandler):
    def colab(self):
        return (self.headers.get("Host") or "").startswith("127.0.0.1")

    def answer(self, code, body, ctype="application/json", extra=()):
        data = body if isinstance(body, bytes) else (")]}'\n" + json.dumps(body)).encode()
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Cache-Control", "no-store")
        for k, v in extra:
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(data)

    def tun(self, method):
        u = urllib.parse.urlparse(self.path)
        q = urllib.parse.parse_qs(u.query)
        if "mocksid=signed-in" not in (self.headers.get("Cookie") or ""):
            return self.answer(401, b"<html>Error 401 (Unauthorized)</html>", "text/html")
        if q.get("authuser") != ["1"]:
            return self.answer(400, {"error": "unknown authuser", "got": q.get("authuser")})
        path = u.path[len("/tun/m/"):]
        if path == "ccu-info" and method == "GET":
            return self.answer(200, {"currentBalance": COLAB["balance"], "consumptionRateHourly": COLAB["rate"],
                                     "assignmentsCount": len(COLAB["assignments"]), "eligibleGpus": ["T4"], "eligibleTpus": []})
        if path == "assignments" and method == "GET":
            return self.answer(200, {"assignments": COLAB["assignments"]})
        if path.startswith("unassign/"):
            ep = urllib.parse.unquote(path[len("unassign/"):])
            if method == "GET":
                return self.answer(200, {"token": "xsrf-" + ep})
            if self.headers.get("X-Goog-Colab-Token") != "xsrf-" + ep:
                return self.answer(403, {"error": "bad token"})
            COLAB["assignments"] = [a for a in COLAB["assignments"] if a["endpoint"] != ep]
            COLAB["rate"] = 0.0
            return self.answer(200, {})
        return self.answer(404, {"error": "no such endpoint"})

    def do_GET(self):
        if self.colab():
            if self.path.startswith("/tun/m/"):
                return self.tun("GET")
            q = urllib.parse.parse_qs(urllib.parse.urlparse(self.path).query)
            return self.answer(200, colab_page(q.get("authuser", ["0"])[0]), "text/html; charset=utf-8",
                               [("Set-Cookie", "mocksid=signed-in; Path=/; SameSite=Lax")])
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(PAGE)

    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length") or 0))
        if self.colab() and self.path.startswith("/tun/m/"):
            return self.tun("POST")
        self.send_response(404)
        self.end_headers()

    def log_message(self, *a):
        pass


port = int(sys.argv[1]) if len(sys.argv) > 1 else 9100
http.server.ThreadingHTTPServer(("127.0.0.1", port), Handler).serve_forever()
