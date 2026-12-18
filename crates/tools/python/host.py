"""Runs your own tool files for the jardin server.

The server is written in Rust; your tool files stay plain Python. The server starts this
program (with `python3`, or $JARDIN_PYTHON) and talks to it in JSON lines over stdin and
stdout:

  {"op": "describe", "files": ["weather.py"]}
      -> one line per file: {"file", "description", "error", "functions": [...]}
  {"op": "call", "id": 1, "file": "weather.py", "name": "get_weather",
   "args": {...}, "chat_id": "...", "settings": {...}}
      -> {"id": 1, "response": {...} | "error": "...", "files": [{"name", "mime", "b64"}]}

Every top-level function of a file becomes a function the model can call, except names
starting with "_"; a module-level __all__ limits it to those names. The declaration comes from
the signature and the docstring (Google style "Args:"). Types: str, int, float, bool,
list[...], Literal[...] and Enum; parameters with a default are optional; async def works.

A parameter named _ctx gets the chat's id, the toolset's settings and attach(name, mime, data),
which shows a file to the user next to the call.

This program runs with your own permissions, outside any sandbox, as the tool files always
did: they are your code. The server runs one call at a time in each copy of it, starts a new
copy when a tool file changes, and kills a copy whose call runs past its time limit.
"""

from __future__ import annotations

import asyncio
import base64
import enum
import importlib.util
import inspect
import json
import math
import os
import re
import sys
import traceback
import types
import typing
from typing import Any

NAME_RE = re.compile(r"^[A-Za-z_][A-Za-z0-9_.-]{0,63}$")


# ------------------------------------------------------------ declarations from Python signatures


def _schema(annotation: Any) -> tuple[dict[str, Any], bool]:
    """JSON schema for a parameter annotation, and whether None is allowed."""
    if annotation is inspect.Parameter.empty or annotation is Any:
        return {"type": "string"}, False
    origin = typing.get_origin(annotation)
    args = typing.get_args(annotation)
    if origin in (typing.Union, types.UnionType):
        rest = [a for a in args if a is not type(None)]
        schema, _ = _schema(rest[0]) if len(rest) == 1 else ({"type": "string"}, False)
        return schema, len(rest) < len(args)
    if origin is typing.Literal:
        values = list(args)
        kind = {bool: "boolean", int: "integer", float: "number"}.get(type(values[0]), "string") if values else "string"
        if kind == "string":
            return {"type": "string", "enum": [str(v) for v in values]}, False
        return {"type": kind}, False
    if isinstance(annotation, type) and issubclass(annotation, enum.Enum):
        return {"type": "string", "enum": [str(m.value) for m in annotation]}, False
    if annotation in (list, tuple, set) or origin in (list, tuple, set):
        item = _schema(args[0])[0] if args else {"type": "string"}
        return {"type": "array", "items": item}, False
    simple = {str: "string", int: "integer", float: "number", bool: "boolean"}
    return {"type": simple.get(annotation, "string")}, False


def _doc_parts(doc: str) -> tuple[str, dict[str, str]]:
    """The description and the per-parameter text of a Google-style docstring."""
    doc = inspect.cleandoc(doc or "")
    params: dict[str, str] = {}
    m = re.search(r"^(Args|Arguments|Parameters):\s*$", doc, re.M)
    if not m:
        return doc.strip(), params
    description = doc[:m.start()].strip()
    current, indent = None, None
    for line in doc[m.end():].splitlines():
        if not line.strip():
            continue
        depth = len(line) - len(line.lstrip())
        if depth == 0:
            break  # the next section ("Returns:", ...)
        hit = re.match(r"^\s+\*{0,2}(\w+)\s*(?:\([^)]*\))?\s*:\s*(.*)$", line)
        if hit and (indent is None or depth <= indent):
            current, indent = hit.group(1), depth
            params[current] = hit.group(2).strip()
        elif current:
            params[current] += " " + line.strip()
    return description, params


def describe(fn: Any, name: str) -> dict[str, Any]:
    description, param_docs = _doc_parts(fn.__doc__ or "")
    try:
        hints = typing.get_type_hints(fn)
    except Exception:
        hints = {}
    properties: dict[str, Any] = {}
    required: list[str] = []
    for p in inspect.signature(fn).parameters.values():
        if p.kind in (p.VAR_POSITIONAL, p.VAR_KEYWORD) or p.name.startswith("_"):
            continue
        schema, optional = _schema(hints.get(p.name, p.annotation))
        if param_docs.get(p.name):
            schema["description"] = param_docs[p.name]
        properties[p.name] = schema
        if p.default is p.empty and not optional:
            required.append(p.name)
    parameters: dict[str, Any] = {"type": "object", "properties": properties}
    if required:
        parameters["required"] = required
    # A function may set its own time limit: f.timeout = 300 (or a function of the settings).
    own = getattr(fn, "timeout", None)
    try:
        own = own({}) if callable(own) else own
        timeout = float(own) if own else None
    except Exception:
        timeout = None
    return {"name": name, "description": description or name.replace("_", " "), "parameters": parameters,
            "takes_ctx": "_ctx" in inspect.signature(fn).parameters, "timeout": timeout}


# ------------------------------------------------------------ loading tool files


class Loaded:
    def __init__(self, module: Any, functions: dict[str, Any], description: str):
        self.module, self.functions, self.description = module, functions, description


def load(folder: str, file: str) -> Loaded:
    """Imports one tool file as its own module; raises what the import raised."""
    path = os.path.join(folder, file)
    name = "jardin_tools." + re.sub(r"[^A-Za-z0-9_]", "_", os.path.splitext(file)[0])
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec and spec.loader
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module  # dataclasses and typing look modules up here
    spec.loader.exec_module(module)
    description = inspect.cleandoc(module.__doc__ or "").split("\n\n")[0]
    wanted = getattr(module, "__all__", None)
    functions = {}
    for attr, value in vars(module).items():
        if not inspect.isfunction(value) or value.__module__ != name:
            continue
        if wanted is not None and attr not in wanted or wanted is None and attr.startswith("_"):
            continue
        if NAME_RE.match(attr):
            functions[attr] = value
    return Loaded(module, functions, description)


def load_error(e: BaseException, path: str) -> str:
    tb = traceback.extract_tb(e.__traceback__)
    where = next((f"line {f.lineno}" for f in reversed(tb) if f.filename == path), "")
    if isinstance(e, SyntaxError) and e.lineno:
        where = f"line {e.lineno}"
    return f"{type(e).__name__}: {e}" + (f" ({where})" if where and where not in str(e) else "")


# ------------------------------------------------------------ calls


class ToolContext:
    """What a function with a _ctx parameter gets."""

    def __init__(self, chat_id: str, settings: dict[str, Any]):
        self.chat_id = chat_id
        self.settings = settings
        self.files: list[dict[str, Any]] = []

    def attach(self, name: str, mime: str, data: bytes) -> dict[str, Any]:
        """Shows a file to the user with this call (images are displayed)."""
        if isinstance(data, str):
            data = data.encode()
        data = bytes(data)
        self.files.append({"name": str(name), "mime": str(mime), "b64": base64.b64encode(data).decode()})
        return {"name": str(name), "type": str(mime), "size": len(data)}


def _finite(v: Any) -> Any:
    """JSON has no NaN or infinity; they are sent as text."""
    if isinstance(v, float) and not math.isfinite(v):
        return str(v)
    if isinstance(v, dict):
        return {k: _finite(x) for k, x in v.items()}
    if isinstance(v, list):
        return [_finite(x) for x in v]
    return v


def as_json(response: Any) -> Any:
    """Whatever the function returned, as it survives the trip through JSON."""
    return _finite(json.loads(json.dumps(response, default=str)))


class Host:
    def __init__(self, folder: str, out: Any):
        self.folder, self.out = folder, out
        self.loaded: dict[str, Loaded] = {}
        self.loop = asyncio.new_event_loop()

    def send(self, msg: dict[str, Any]) -> None:
        self.out.write(json.dumps(msg, ensure_ascii=False, allow_nan=False) + "\n")
        self.out.flush()

    def describe(self, files: list[str]) -> None:
        for file in files:
            path = os.path.join(self.folder, file)
            try:
                loaded = load(self.folder, file)
                fns = [describe(fn, attr) for attr, fn in loaded.functions.items()]
                self.send({"file": file, "description": loaded.description, "error": None, "functions": fns})
            except BaseException as e:  # a tool file may even call sys.exit() when imported
                self.send({"file": file, "description": "", "error": load_error(e, path), "functions": []})

    def call(self, msg: dict[str, Any]) -> None:
        name, file = msg.get("name", ""), msg.get("file", "")
        ctx: ToolContext | None = None

        def done(**result: Any) -> None:
            self.send({"id": msg.get("id"), **result, "files": ctx.files if ctx else []})

        try:
            if file not in self.loaded:
                self.loaded[file] = load(self.folder, file)
            fn = self.loaded[file].functions[name]
        except BaseException as e:
            return done(error=f"{type(e).__name__}: {e}")
        kwargs = dict(msg.get("args") or {})
        if "_ctx" in inspect.signature(fn).parameters:
            ctx = ToolContext(msg.get("chat_id") or "default", msg.get("settings") or {})
            kwargs["_ctx"] = ctx
        try:
            bound = inspect.signature(fn).bind(**kwargs)
        except TypeError as e:
            return done(error=f"Wrong arguments for {name}: {e}")
        try:
            if inspect.iscoroutinefunction(fn):
                value = self.loop.run_until_complete(fn(*bound.args, **bound.kwargs))
            else:
                value = fn(*bound.args, **bound.kwargs)
            response = value if isinstance(value, dict) else {"result": value}
            response = as_json(response)
        except BaseException as e:
            return done(error=f"{type(e).__name__}: {e}")
        done(response=response)


def main() -> None:
    folder = sys.argv[1]
    # The protocol keeps its own copies of stdin and stdout. What the tools print goes to
    # stderr (the server's log) and what they read from stdin is empty, so neither can break it.
    proto_in = os.fdopen(os.dup(0), "r", encoding="utf-8")
    proto_out = os.fdopen(os.dup(1), "w", encoding="utf-8")
    null = os.open(os.devnull, os.O_RDONLY)
    os.dup2(null, 0)
    os.close(null)
    os.dup2(2, 1)
    host = Host(folder, proto_out)
    for line in proto_in:
        if not line.strip():
            continue
        msg = json.loads(line)
        if msg.get("op") == "describe":
            host.describe(list(msg.get("files") or []))
        elif msg.get("op") == "call":
            host.call(msg)


if __name__ == "__main__":
    main()
