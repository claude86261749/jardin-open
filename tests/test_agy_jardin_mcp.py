#!/usr/bin/env python3
"""Integration tests for agents/agy_jardin_mcp.py (all 4 modes + real HTTPS proxy + 401 refresh)."""

from __future__ import annotations

import base64
import json
import os
import select
import shutil
import socket
import socketserver
import ssl
import stat
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = str(ROOT / "agents" / "agy_jardin_mcp.py")


class UnixHTTPServer(socketserver.UnixStreamServer):
    def get_request(self):
        s, _ = super().get_request()
        return s, ("unix", 0)


class ConnectProxy(socketserver.ThreadingTCPServer):
    allow_reuse_address = True


def start_connect_proxy() -> tuple[ConnectProxy, int, list[str]]:
    seen_targets: list[str] = []

    class Handler(socketserver.BaseRequestHandler):
        def handle(self) -> None:
            buf = b""
            while b"\r\n\r\n" not in buf:
                chunk = self.request.recv(4096)
                if not chunk:
                    return
                buf += chunk
            first = buf.split(b"\r\n", 1)[0].decode("ascii", "replace")
            parts = first.split()
            if len(parts) < 2 or parts[0] != "CONNECT":
                self.request.sendall(b"HTTP/1.1 400 Bad Request\r\n\r\n")
                return
            host, port_s = parts[1].rsplit(":", 1)
            seen_targets.append(f"{host}:{port_s}")
            upstream = socket.create_connection((host, int(port_s)), timeout=10)
            self.request.sendall(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            sockets = [self.request, upstream]
            try:
                while True:
                    r, _, _ = select.select(sockets, [], [], 10)
                    if not r:
                        break
                    for s in r:
                        data = s.recv(65536)
                        if not data:
                            return
                        (upstream if s is self.request else self.request).sendall(data)
            finally:
                upstream.close()

    srv = ConnectProxy(("127.0.0.1", 0), Handler)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv, srv.server_address[1], seen_targets


def make_self_signed_cert(dirpath: str) -> tuple[str, str]:
    cert = os.path.join(dirpath, "cert.pem")
    key = os.path.join(dirpath, "key.pem")
    subprocess.run(
        [
            "openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes",
            "-keyout", key, "-out", cert, "-days", "1",
            "-subj", "/CN=127.0.0.1",
            "-addext", "subjectAltName=IP:127.0.0.1,DNS:localhost",
        ],
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    return cert, key


def rpc(mode: str, msgs: list[dict], env: dict[str, str]) -> list[dict]:
    inp = "\n".join(json.dumps(m) for m in msgs) + "\n"
    p = subprocess.run(
        [sys.executable, SCRIPT, mode],
        input=inp,
        text=True,
        capture_output=True,
        env=env,
        timeout=20,
    )
    assert p.returncode == 0, (mode, p.returncode, p.stderr)
    return [json.loads(line) for line in p.stdout.splitlines() if line.strip()]


def main() -> None:
    tmp = tempfile.mkdtemp(prefix="jardin-agy-mcp-test-")
    try:
        sock_path = os.path.join(tmp, "jardin.sock")
        ws_dir = os.path.join(tmp, "ws")
        os.makedirs(ws_dir, exist_ok=True)

        state = {
            "drive_tok_n": 0,
            "colab_tok_n": 0,
            "drive_force_401_once": True,
            "colab_force_401_once": True,
            "colab_json_once": False,
            "colab_fail_500_once": False,
            "peers": [
                {"id": "aaaa1111", "title": "Alpha", "agent": "pi", "running": True, "waiting_in": 0, "waiting_out": 0},
                {"id": "bbbb2222", "title": "Dup", "agent": "agy", "running": True, "waiting_in": 0, "waiting_out": 0},
                {"id": "cccc3333", "title": "Dup", "agent": "pi", "running": False, "waiting_in": 0, "waiting_out": 1},
            ],
            "inbox": [
                {"id": 10, "from": "aaaa1111", "title": "Alpha", "agent": "pi", "text": "check the build", "at": 1.0},
                {"id": 11, "from": "bbbb2222", "title": "Dup", "agent": "agy", "text": "second msg", "at": 2.0},
            ],
            "acked": [],
            "sent": [],
            "drive_auth": [],
            "drive_put_auth": [],
            "drive_search_q": [],
            "drive_created_folders": [],
            "drive_bad_location_once": False,
            "colab_auth": [],
            "colab_sess": [],
            "colab_methods": [],
        }

        class JardinHandler(BaseHTTPRequestHandler):
            def log_message(self, *a): pass
            def _reply(self, code: int, obj: dict):
                b = json.dumps(obj).encode()
                self.send_response(code)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(b)))
                self.end_headers()
                self.wfile.write(b)
            def do_GET(self):
                if self.path == "/v1/peers":
                    self._reply(200, {"peers": state["peers"]})
                elif self.path.startswith("/v1/inbox"):
                    self._reply(200, {"peers": state["peers"], "version": "1", "messages": state["inbox"], "wake": True})
                elif self.path == "/v1/token/drive":
                    state["drive_tok_n"] += 1
                    n = state["drive_tok_n"]
                    self._reply(200, {"access_token": f"ya29.drive-{n}", "expires_at": time.time() + 3600})
                elif self.path == "/v1/token/colab":
                    state["colab_tok_n"] += 1
                    n = state["colab_tok_n"]
                    self._reply(200, {"access_token": f"ya29.colab-{n}", "expires_at": time.time() + 3600})
                else:
                    self._reply(404, {"detail": "not found"})
            def do_POST(self):
                n = int(self.headers.get("Content-Length", "0"))
                body = json.loads(self.rfile.read(n).decode())
                if self.path == "/v1/send":
                    if not body.get("text", "").strip():
                        self._reply(400, {"detail": "The message is empty"})
                    else:
                        state["sent"].append(body)
                        peer = next((p for p in state["peers"] if p["id"] == body["to"]), {"title": "Alpha", "running": True})
                        self._reply(200, {"id": len(state["sent"]), "to": body["to"], "title": peer["title"], "running": peer["running"]})
                elif self.path == "/v1/inbox/ack":
                    state["acked"].extend(body["ids"])
                    state["inbox"] = [m for m in state["inbox"] if m["id"] not in body["ids"]]
                    self._reply(200, {"ok": True})
                else:
                    self._reply(404, {"detail": "not found"})

        usrv = UnixHTTPServer(sock_path, JardinHandler)
        threading.Thread(target=usrv.serve_forever, daemon=True).start()

        png_bytes = b"\x89PNG\r\n\x1a\nfake"
        big_text = "\n".join(f"line {i}" for i in range(2500))

        def make_google_handler(origin_fn):
            class GoogleHandler(BaseHTTPRequestHandler):
                def log_message(self, *a): pass
                def _send(self, code: int, body: bytes, ctype: str = "application/json", extra: dict | None = None):
                    self.send_response(code)
                    self.send_header("Content-Type", ctype)
                    self.send_header("Content-Length", str(len(body)))
                    for k, v in (extra or {}).items():
                        self.send_header(k, v)
                    self.end_headers()
                    self.wfile.write(body)
                def do_GET(self):
                    auth = self.headers.get("Authorization")
                    state["drive_auth"].append(auth)
                    if state["drive_force_401_once"]:
                        state["drive_force_401_once"] = False
                        self._send(401, json.dumps({"error": {"message": "expired"}}).encode())
                        return
                    if self.path.startswith("/drive/v3/files?"):
                        state["drive_search_q"].append(self.path)
                        self._send(200, json.dumps({"files": [
                            {"id": "doc1234567890", "name": "Spec", "mimeType": "application/vnd.google-apps.document"},
                            {"id": "txt1234567890", "name": "Big.txt", "mimeType": "text/plain", "size": str(len(big_text))},
                        ]}).encode())
                    elif "/drive/v3/files/doc1234567890/export" in self.path:
                        self._send(200, b"# Hello Doc", "text/markdown")
                    elif self.path.startswith("/drive/v3/files/doc1234567890?"):
                        self._send(200, json.dumps({"id": "doc1234567890", "name": "Spec", "mimeType": "application/vnd.google-apps.document"}).encode())
                    elif self.path.startswith("/drive/v3/files/txt1234567890?alt=media"):
                        self._send(200, big_text.encode(), "text/plain")
                    elif self.path.startswith("/drive/v3/files/txt1234567890?"):
                        self._send(200, json.dumps({"id": "txt1234567890", "name": "Big.txt", "mimeType": "text/plain", "size": str(len(big_text))}).encode())
                    elif self.path.startswith("/drive/v3/files/img1234567890?alt=media"):
                        self._send(200, png_bytes, "image/png")
                    elif self.path.startswith("/drive/v3/files/img1234567890?"):
                        self._send(200, json.dumps({"id": "img1234567890", "name": "Pic.png", "mimeType": "image/png", "size": str(len(png_bytes))}).encode())
                    elif self.path.startswith("/drive/v3/files/pdf1234567890?"):
                        self._send(200, json.dumps({"id": "pdf1234567890", "name": "Doc.pdf", "mimeType": "application/pdf", "size": "100"}).encode())
                    else:
                        self._send(404, b"{}")
                def do_POST(self):
                    n = int(self.headers.get("Content-Length", "0"))
                    raw = self.rfile.read(n)
                    if self.path == "/mcp":
                        auth = self.headers.get("Authorization")
                        state["colab_auth"].append(auth)
                        state["colab_sess"].append(self.headers.get("Mcp-Session-Id"))
                        req = json.loads(raw.decode())
                        state["colab_methods"].append(req.get("method"))
                        if state["colab_force_401_once"]:
                            state["colab_force_401_once"] = False
                            self._send(401, b'{"error":"expired"}')
                            return
                        if state["colab_fail_500_once"]:
                            state["colab_fail_500_once"] = False
                            self._send(500, b"boom")
                            return
                        if "id" not in req or req["id"] is None:
                            self._send(202, b"")
                            return
                        resp = {"jsonrpc": "2.0", "id": req["id"], "result": {"tools": [{"name": "run_code"}]}}
                        if state["colab_json_once"]:
                            state["colab_json_once"] = False
                            self._send(200, json.dumps(resp).encode(), "application/json", {"Mcp-Session-Id": "colab-s1"})
                        else:
                            self._send(200, f"data: {json.dumps(resp)}\n\n".encode(), "text/event-stream", {"Mcp-Session-Id": "colab-s1"})
                    elif self.path.startswith("/upload/drive/v3/files"):
                        state["drive_auth"].append(self.headers.get("Authorization"))
                        if state["drive_bad_location_once"]:
                            state["drive_bad_location_once"] = False
                            self._send(200, b"", "application/json", {"Location": "https://evil.example/steal"})
                        else:
                            self._send(200, b"", "application/json", {"Location": f"{origin_fn()}/upload-session/abc"})
                    elif self.path.startswith("/drive/v3/files?"):
                        state["drive_auth"].append(self.headers.get("Authorization"))
                        meta = json.loads(raw.decode())
                        state["drive_created_folders"].append(meta)
                        self._send(200, json.dumps({"id": "fld1234567890", "name": meta["name"], "mimeType": meta["mimeType"]}).encode())
                    else:
                        self._send(404, b"{}")
                def do_PATCH(self):
                    self.do_POST()
                def do_PUT(self):
                    n = int(self.headers.get("Content-Length", "0"))
                    _ = self.rfile.read(n)
                    state["drive_put_auth"].append(self.headers.get("Authorization"))
                    self._send(200, json.dumps({"id": "up1234567890", "name": "hello.txt", "webViewLink": "https://drive.google.com/file/d/up1234567890"}).encode())
            return GoogleHandler

        # Plain HTTP Google stand-in
        gsrv = HTTPServer(("127.0.0.1", 0), None)
        gport = gsrv.server_address[1]
        gsrv.RequestHandlerClass = make_google_handler(lambda: f"http://127.0.0.1:{gport}")
        threading.Thread(target=gsrv.serve_forever, daemon=True).start()

        base_env = dict(
            os.environ,
            JARDIN_SOCK=sock_path,
            JARDIN_GOOGLE_DRIVE_ACCESS="full",
            JARDIN_TEST_GOOGLE_API=f"http://127.0.0.1:{gport}",
            JARDIN_TEST_COLAB_MCP=f"http://127.0.0.1:{gport}/mcp",
            AGY_WORKSPACE=ws_dir,
        )

        # 1. sessions edge cases
        out = rpc("sessions", [
            {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}},
            {"jsonrpc": "2.0", "method": "notifications/initialized"},
            {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "session_peers", "arguments": {}}},
            {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "session_send", "arguments": {"to": "Dup", "text": "x"}}},
            {"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "session_send", "arguments": {"to": "cccc3333", "text": "by id"}}},
            {"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "session_send", "arguments": {"to": "Nope", "text": "x"}}},
            {"jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {"name": "session_send", "arguments": {"to": "Alpha", "text": "   "}}},
            {"jsonrpc": "2.0", "id": 7, "method": "bogus/method"},
        ], base_env)
        assert [m["id"] for m in out] == [1, 2, 3, 4, 5, 6, 7], out
        assert "Several connected sessions" in out[2]["result"]["content"][0]["text"] and out[2]["result"]["isError"]
        assert "isn't running" in out[3]["result"]["content"][0]["text"] and not out[3]["result"]["isError"]
        assert "No session" in out[4]["result"]["content"][0]["text"] and out[4]["result"]["isError"]
        assert "empty" in out[5]["result"]["content"][0]["text"] and out[5]["result"]["isError"]
        assert out[6]["error"]["code"] == -32601
        assert state["sent"] == [{"to": "cccc3333", "text": "by id"}]

        # Empty peers message
        saved_peers = state["peers"]
        state["peers"] = []
        out = rpc("sessions", [{"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "session_peers", "arguments": {}}}], base_env)
        assert "No session is connected" in out[0]["result"]["content"][0]["text"]
        state["peers"] = saved_peers

        # 2. hook: injects both messages, acks, idempotent, fails open when socket missing
        p = subprocess.run([sys.executable, SCRIPT, "hook"], input="{}", text=True, capture_output=True, env=base_env, timeout=10)
        assert p.returncode == 0
        hk = json.loads(p.stdout)
        assert len(hk["injectSteps"]) == 2
        assert "another pi agent" in hk["injectSteps"][0]["systemMessage"]["systemMessage"]
        assert "another agy agent" in hk["injectSteps"][1]["systemMessage"]["systemMessage"]
        assert state["acked"] == [10, 11]
        p2 = subprocess.run([sys.executable, SCRIPT, "hook"], input="{}", text=True, capture_output=True, env=base_env, timeout=10)
        assert json.loads(p2.stdout) == {}
        bad_env = dict(base_env, JARDIN_SOCK=os.path.join(tmp, "missing.sock"))
        p3 = subprocess.run([sys.executable, SCRIPT, "hook"], input="not json", text=True, capture_output=True, env=bad_env, timeout=10)
        assert p3.returncode == 0 and json.loads(p3.stdout) == {}

        # 3. drive: 401 refresh, search, read (doc, truncation 0600, image, binary), download (overwrite), upload (no auth on PUT, bad Location), folder
        up_file = os.path.join(ws_dir, "hello.txt")
        Path(up_file).write_text("upload body")
        out = rpc("drive", [
            {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "drive_search", "arguments": {"text": "it's", "type": "document"}}},
            {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "drive_read", "arguments": {"file": "doc1234567890"}}},
            {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "drive_read", "arguments": {"file": "txt1234567890"}}},
            {"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "drive_read", "arguments": {"file": "img1234567890"}}},
            {"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "drive_read", "arguments": {"file": "pdf1234567890"}}},
            {"jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {"name": "drive_download", "arguments": {"file": "doc1234567890", "path": "out.md"}}},
            {"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": "drive_download", "arguments": {"file": "doc1234567890", "path": "out.md"}}},
            {"jsonrpc": "2.0", "id": 8, "method": "tools/call", "params": {"name": "drive_download", "arguments": {"file": "doc1234567890", "path": "out.md", "overwrite": True}}},
            {"jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": {"name": "drive_upload", "arguments": {"path": "hello.txt"}}},
            {"jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": {"name": "drive_upload", "arguments": {"path": "hello.txt", "replace": "up1234567890"}}},
            {"jsonrpc": "2.0", "id": 11, "method": "tools/call", "params": {"name": "drive_create_folder", "arguments": {"name": "MyDir"}}},
        ], base_env)
        assert state["drive_tok_n"] == 2, f"expected 1 refresh on 401: {state['drive_tok_n']}"
        assert not out[0]["result"]["isError"] and "Spec" in out[0]["result"]["content"][0]["text"]
        assert "it%5C%27s" in state["drive_search_q"][0]
        assert "# Hello Doc" in out[1]["result"]["content"][0]["text"]
        trunc_text = out[2]["result"]["content"][0]["text"]
        assert "Cut at 2000 of 2500 lines" in trunc_text, trunc_text
        saved_path = trunc_text.split("The whole text: ")[1].rstrip("]")
        assert stat.S_IMODE(os.stat(saved_path).st_mode) == 0o600
        assert out[3]["result"]["content"][1]["type"] == "image"
        assert base64.b64decode(out[3]["result"]["content"][1]["data"]) == png_bytes
        assert out[4]["result"]["isError"] and "drive_download" in out[4]["result"]["content"][0]["text"]
        assert not out[5]["result"]["isError"] and Path(ws_dir, "out.md").read_text() == "# Hello Doc"
        assert out[6]["result"]["isError"] and "overwrite" in out[6]["result"]["content"][0]["text"]
        assert not out[7]["result"]["isError"]
        assert not out[8]["result"]["isError"] and "up1234567890" in out[8]["result"]["content"][0]["text"]
        assert not out[9]["result"]["isError"] and "Replaced" in out[9]["result"]["content"][0]["text"]
        assert state["drive_put_auth"] == [None, None], f"token leaked on PUT: {state['drive_put_auth']}"
        assert not out[10]["result"]["isError"] and state["drive_created_folders"][0]["name"] == "MyDir"

        # Cross-origin Location header on resumable upload must be refused
        state["drive_bad_location_once"] = True
        out = rpc("drive", [
            {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "drive_upload", "arguments": {"path": "hello.txt"}}},
        ], base_env)
        assert out[0]["result"]["isError"] and "unexpected upload URL" in out[0]["result"]["content"][0]["text"]

        # Read-only omits write tools
        ro = rpc("drive", [{"jsonrpc": "2.0", "id": 1, "method": "tools/list"}], dict(base_env, JARDIN_GOOGLE_DRIVE_ACCESS="read-only"))
        assert {t["name"] for t in ro[0]["result"]["tools"]} == {"drive_search", "drive_list", "drive_read", "drive_download"}

        # 4. colab: 401 refresh, SSE, plain JSON, notification, HTTP 500 error, Mcp-Session-Id forwarding
        state["colab_json_once"] = False
        out = rpc("colab", [
            {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}},
            {"jsonrpc": "2.0", "method": "notifications/initialized"},
            {"jsonrpc": "2.0", "id": 2, "method": "tools/list"},
        ], base_env)
        assert [m["id"] for m in out] == [1, 2], out
        assert state["colab_tok_n"] == 2, f"expected 1 refresh on 401: {state['colab_tok_n']}"
        assert state["colab_sess"][0] is None and "colab-s1" in state["colab_sess"]
        assert "notifications/initialized" in state["colab_methods"]

        state["colab_json_once"] = True
        state["colab_fail_500_once"] = True
        out = rpc("colab", [
            {"jsonrpc": "2.0", "id": 10, "method": "tools/list"},
            {"jsonrpc": "2.0", "id": 11, "method": "tools/list"},
        ], base_env)
        assert out[0]["error"]["code"] == -32000 and "HTTP 500" in out[0]["error"]["message"]
        assert out[1]["result"]["tools"][0]["name"] == "run_code"

        # 5. Real HTTPS CONNECT proxy + custom CA (matching jardin-guard inside jardin-agy-sandbox)
        if shutil.which("openssl"):
            cert, key = make_self_signed_cert(tmp)
            tsrv = HTTPServer(("127.0.0.1", 0), None)
            tport = tsrv.server_address[1]
            tsrv.RequestHandlerClass = make_google_handler(lambda: f"https://127.0.0.1:{tport}")
            ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            ctx.load_cert_chain(certfile=cert, keyfile=key)
            tsrv.socket = ctx.wrap_socket(tsrv.socket, server_side=True)
            threading.Thread(target=tsrv.serve_forever, daemon=True).start()

            proxy, pport, targets = start_connect_proxy()
            proxy_env = dict(
                base_env,
                HTTPS_PROXY=f"http://127.0.0.1:{pport}",
                https_proxy=f"http://127.0.0.1:{pport}",
                NO_PROXY="",
                no_proxy="",
                SSL_CERT_FILE=cert,
                JARDIN_TEST_GOOGLE_API=f"https://127.0.0.1:{tport}",
                JARDIN_TEST_COLAB_MCP=f"https://127.0.0.1:{tport}/mcp",
            )
            out_d = rpc("drive", [{"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "drive_list", "arguments": {}}}], proxy_env)
            assert not out_d[0]["result"]["isError"] and "Spec" in out_d[0]["result"]["content"][0]["text"], out_d
            out_c = rpc("colab", [{"jsonrpc": "2.0", "id": 1, "method": "tools/list"}], proxy_env)
            assert out_c[0]["result"]["tools"][0]["name"] == "run_code", out_c
            assert f"127.0.0.1:{tport}" in targets, targets
            proxy.shutdown()
            tsrv.shutdown()

        usrv.shutdown()
        gsrv.shutdown()
        print("ALL test_agy_jardin_mcp.py CHECKS PASSED")
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    main()
