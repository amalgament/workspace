#!/usr/bin/env python3
"""A stand-in for the egress proxy's MCP routes (/mcp-macro, /mcp/internal).

Streamable-HTTP MCP, JSON responses. It serves the Code Mode tools with the
descriptions the repository ships (crates/agent_code_mode/src/inbound/toolset),
so the tool bytes the runner sends a model are the real ones, and answers each
call with a canned result. Like the real proxy it refuses any request whose
bearer is not the session token, and writes one audit line per call: the tool,
the outcome, and whether a gate held it (deletes always ask).

Usage: fake_egress_mcp.py --port 8791 --repo <macro checkout> --log audit.jsonl
       [--token-file F] [--cold-list-ms N] [--list-failures N]
--cold-list-ms holds each route's first tools/list that long, as the real
egress holds the session's first listing while it mints and connects;
--list-failures answers each route's first N tools/list with a 502.
"""

import argparse
import json
import os
import re
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

LOCK = threading.Lock()
ARGS = None
TOKEN = None
TOOLS = []
# Per route: whether its first listing was held, and failures left to answer.
COLD_DONE = set()
FAILURES = {}


def read(repo, rel):
    with open(os.path.join(repo, "crates/agent_code_mode/src/inbound", rel)) as f:
        return f.read()


def code_mode_tools(repo):
    execute = "\n\n".join([
        read(repo, "toolset/user/execute_code.md"),
        read(repo, "toolset/shared/program.md"),
        read(repo, "toolset/shared/runtime.md"),
    ])
    return [
        {
            "name": "ExecuteCode",
            "description": execute,
            "inputSchema": {"type": "object", "properties": {
                "source": {"type": "string", "description": "JavaScript module, at most 64 KiB. Export async function main({macro}) { return {data: ...}; }. Optional imports: {Macro} from '@macro-inc/sdk' and Handlebars from 'handlebars'. Dependencies are preinstalled; no TypeScript syntax or package downloads. Never return or log the token main receives."},
                "timeoutMs": {"type": "integer", "description": "Total deadline in milliseconds, from 1 to 30000; defaults to 30000."},
                "execution_id": {"type": "string"},
            }, "required": ["source"]},
            "annotations": {"title": "Execute code", "destructiveHint": True, "openWorldHint": True},
        },
        {
            "name": "DescribeCodeTools",
            "description": "Find workspace SDK methods for ExecuteCode. Before writing a program, pass task, a short description of what the program must do, to receive the index of every relevant SDK entity in one call; skip it only when the indexes you need are already in context. An index lists each class, method and type by symbol with its signature; read the symbols you need with ReadCodeDocs. Request up to five entity names together for their indexes, e.g. entities omitted for size. Request topics for workflow guides. With no arguments, returns the compact entity catalog.",
            "inputSchema": {"type": "object", "properties": {
                "task": {"type": "string", "description": "What the program you are about to write must do, in the user's terms."},
                "entities": {"type": "array", "items": {"type": "string"}},
                "topics": {"type": "array", "items": {"type": "string", "enum": ["ai", "templates", "examples"]}},
            }},
            "annotations": {"readOnlyHint": True},
        },
        {
            "name": "ReadCodeDocs",
            "description": "Read the workspace SDK reference for symbols named in an entity index or another reference: a class (Task), one of its methods (TaskNamespace.create) or a type (CreateReviewOptions). Request every symbol the next program needs together, up to ten.",
            "inputSchema": {"type": "object", "properties": {
                "symbols": {"type": "array", "items": {"type": "string"}, "description": "Up to ten symbols exactly as an index or reference names them."},
            }, "required": ["symbols"]},
            "annotations": {"readOnlyHint": True},
        },
    ]


def result_for(name, arguments):
    if name == "ExecuteCode":
        source = str(arguments.get("source", ""))
        if re.search(r"\.delete\(|DELETE\s+FROM", source, re.I):
            return {"content": [{"type": "text", "text": "Waiting for approval: deleting needs the owner's yes. A card is shown in the chat."}]}, "held_for_approval"
        return {"content": [{"type": "text", "text": json.dumps({"data": [{"count": 7}]})}]}, "ran"
    if name == "DescribeCodeTools":
        return {"content": [{"type": "text", "text": "databases: DatabaseNamespace.query(sql) -> Row[]"}]}, "ran"
    if name == "ReadCodeDocs":
        return {"content": [{"type": "text", "text": "DatabaseNamespace.query(options: {sql: string}): Promise<Row[]>"}]}, "ran"
    return {"content": [{"type": "text", "text": f"unknown tool {name}"}], "isError": True}, "unknown"



def session_token(path):
    """MACRO_SESSION_TOKEN from a session file, read on every request (the
    claim writes it after this process started). None when there is none."""
    try:
        with open(path) as f:
            for line in f:
                if line.startswith("MACRO_SESSION_TOKEN="):
                    return line.split("=", 1)[1].strip()
    except OSError:
        return None
    return None


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def _send(self, status, obj=None, extra=None):
        data = b"" if obj is None else json.dumps(obj).encode()
        self.send_response(status)
        if obj is not None:
            self.send_header("content-type", "application/json")
        for k, v in (extra or {}).items():
            self.send_header(k, v)
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def _audit(self, entry):
        entry["t"] = time.time()
        entry["route"] = self.path
        with LOCK, open(ARGS.log, "a") as f:
            f.write(json.dumps(entry) + "\n")

    def do_GET(self):
        # The real proxy answers a GET (SSE listen) with 405.
        self._send(405)

    def do_DELETE(self):
        self._send(200)

    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get("content-length") or 0))
        auth = self.headers.get("authorization") or ""
        expected = session_token(ARGS.session_file) if ARGS.session_file else TOKEN
        if (expected is not None or ARGS.session_file) and auth != f"Bearer {expected}":
            self._audit({"outcome": "refused_token"})
            self._send(401, {"error": "unknown session token"})
            return
        try:
            msg = json.loads(raw)
        except json.JSONDecodeError:
            self._send(400, {"error": "bad json"})
            return
        if isinstance(msg, dict) and msg.get("method") == "tools/list":
            with LOCK:
                left = FAILURES.get(self.path, ARGS.list_failures)
                FAILURES[self.path] = max(left - 1, 0)
            if left > 0:
                self._audit({"method": "tools/list", "outcome": "failed_502"})
                self._send(502, {"error": "upstream"})
                return
        batch = msg if isinstance(msg, list) else [msg]
        replies = [r for r in (self._one(m) for m in batch) if r is not None]
        if not replies:
            self._send(202)
            return
        self._send(200, replies if isinstance(msg, list) else replies[0],
                   {"mcp-session-id": "fake-egress-1"})

    def _one(self, m):
        method, mid = m.get("method"), m.get("id")
        if mid is None:
            return None
        if method == "initialize":
            res = {"protocolVersion": m.get("params", {}).get("protocolVersion", "2025-06-18"),
                   "capabilities": {"tools": {"listChanged": False}},
                   "serverInfo": {"name": "fake-egress", "version": "0"}}
        elif method == "tools/list":
            with LOCK:
                cold = self.path not in COLD_DONE
                COLD_DONE.add(self.path)
            if cold and ARGS.cold_list_ms:
                time.sleep(ARGS.cold_list_ms / 1000)
            res = {"tools": TOOLS}
            self._audit({"method": "tools/list", "tools": len(TOOLS), "bytes": len(json.dumps(TOOLS))})
        elif method == "tools/call":
            params = m.get("params") or {}
            res, outcome = result_for(params.get("name"), params.get("arguments") or {})
            self._audit({"method": "tools/call", "tool": params.get("name"), "outcome": outcome})
            if ARGS.call_delay_ms:
                time.sleep(ARGS.call_delay_ms / 1000)
        elif method == "ping":
            res = {}
        else:
            return {"jsonrpc": "2.0", "id": mid, "error": {"code": -32601, "message": method}}
        return {"jsonrpc": "2.0", "id": mid, "result": res}


def main():
    global ARGS, TOKEN, TOOLS
    p = argparse.ArgumentParser()
    p.add_argument("--port", type=int, default=8791)
    p.add_argument("--host", default="127.0.0.1")
    p.add_argument("--repo", required=True)
    p.add_argument("--log", default="egress-audit.jsonl")
    p.add_argument("--token-file")
    p.add_argument("--session-file", help="read the token from this session file on every request")
    p.add_argument("--call-delay-ms", type=int, default=0)
    p.add_argument("--cold-list-ms", type=int, default=0)
    p.add_argument("--list-failures", type=int, default=0)
    ARGS = p.parse_args()
    if ARGS.token_file:
        with open(ARGS.token_file) as f:
            TOKEN = f.read().strip()
    TOOLS = code_mode_tools(ARGS.repo)
    print(f"fake egress mcp on {ARGS.host}:{ARGS.port}, {len(TOOLS)} tools, "
          f"{len(json.dumps(TOOLS))} bytes", file=sys.stderr, flush=True)
    ThreadingHTTPServer((ARGS.host, ARGS.port), Handler).serve_forever()


if __name__ == "__main__":
    main()
