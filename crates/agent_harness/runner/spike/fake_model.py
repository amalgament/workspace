#!/usr/bin/env python3
"""A fake of the egress metered model route, POST /model/v1/messages.

Speaks Anthropic Messages (streaming and not) with canned answers, tool calls
and usage, so the opencode runner can be built and measured without a single
paid model call. Every request is logged as one JSON line: the bytes of the
body, the system text, the tool schemas and the messages, the tool names, the
model, and whether it carried the session token (never the token itself).

Behaviour, from the last user message:
- it carries a tool_result: answer in text from that result;
- it contains "[tool]", or asks about loans, the workspace or a database, and
  a tool whose name ends in ExecuteCode is offered: call it once;
- it contains "[slow]": stream 60 small deltas, 200 ms apart (stop and steer
  tests);
- otherwise: a short direct answer, no tool.
A request with no tools and a short system prompt that asks for a title (the
harness's title call) gets a three-word title.

Usage: fake_model.py --port 8790 --log requests.jsonl [--token-file F]
With --token-file, a request whose x-api-key or bearer differs from the file's
content is refused 401, as the real route refuses an unknown session token.
"""

import argparse
import json
import re
import sys
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

LOCK = threading.Lock()
ARGS = None
EXPECTED_TOKEN = None

ANSWERS = [
    (re.compile(r"capital of france", re.I), "Paris."),
    (re.compile(r"\b2\s*\+\s*2\b"), "4."),
    (re.compile(r"\bhello\b|\bhi\b", re.I), "Hello. How can I help?"),
]
WORKSPACE_RE = re.compile(r"\[tool\]|\bloans?\b|\bworkspace\b|\bdatabase\b", re.I)


def text_of(content):
    if isinstance(content, str):
        return content
    out = []
    for block in content or []:
        if isinstance(block, dict) and block.get("type") == "text":
            out.append(block.get("text", ""))
    return "\n".join(out)


def has_tool_result(content):
    return isinstance(content, list) and any(
        isinstance(b, dict) and b.get("type") == "tool_result" for b in content
    )


def tool_result_text(content):
    for block in content:
        if isinstance(block, dict) and block.get("type") == "tool_result":
            inner = block.get("content")
            return text_of(inner) if not isinstance(inner, str) else inner
    return ""


def plan(body):
    """What to answer: ("text", str, delay) or ("tool", name, input)."""
    messages = body.get("messages") or []
    tools = body.get("tools") or []
    last = messages[-1] if messages else {"content": ""}
    content = last.get("content")
    system = body.get("system")
    system_text = system if isinstance(system, str) else json.dumps(system or "")
    if not tools and "title" in system_text.lower() and len(system_text) < 8000:
        return ("text", "Quick question answered", 0.0)
    if has_tool_result(content):
        result = tool_result_text(content)
        match = re.search(r'"count"\s*:\s*(\d+)', result)
        if match:
            return ("text", f"There are {match.group(1)} loans closing this month.", 0.0)
        return ("text", "Done. " + result[:120], 0.0)
    prompt = text_of(content)
    question = next((t["name"] for t in tools if t.get("name") == "question"), None)
    if question and "[ask]" in prompt:
        return ("tool", question, {"questions": [{
            "question": "Which loan tracker should I use?", "header": "Tracker",
            "options": [{"label": "Pipeline", "description": "The 2026 pipeline"},
                        {"label": "Closed", "description": "Closed loans"}]}]})
    if "[slow]" in prompt:
        return ("text", " ".join(f"word{i}" for i in range(60)), 0.2)
    execute = next((t["name"] for t in tools if str(t.get("name", "")).endswith("ExecuteCode")), None)
    if execute and WORKSPACE_RE.search(prompt):
        code = (
            "export async function main({ macro }) {\n"
            "  const rows = await macro.databases.query({ sql: \"select count(*) from loans where close_month = 'this'\" });\n"
            "  return { data: rows };\n}\n"
        )
        return ("tool", execute, {"source": code})
    for pattern, answer in ANSWERS:
        if pattern.search(prompt):
            return ("text", answer, 0.0)
    return ("text", "Here is a short, direct answer to your question.", 0.0)


def sizes(body, raw_len):
    system = body.get("system")
    tools = body.get("tools") or []
    return {
        "body_bytes": raw_len,
        "system_bytes": len(system.encode()) if isinstance(system, str) else len(json.dumps(system or "").encode()),
        "tools_bytes": len(json.dumps(tools).encode()),
        "messages_bytes": len(json.dumps(body.get("messages") or []).encode()),
        "tool_names": [t.get("name") for t in tools],
        "message_count": len(body.get("messages") or []),
    }


def sse(event, data):
    return f"event: {event}\ndata: {json.dumps(data)}\n\n".encode()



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

    def log_message(self, *a):  # quiet
        pass

    def _token(self):
        key = self.headers.get("x-api-key")
        if key:
            return key
        auth = self.headers.get("authorization") or ""
        return auth[7:] if auth.lower().startswith("bearer ") else None

    def do_GET(self):
        self.send_response(200 if self.path == "/ping" else 404)
        self.send_header("content-length", "2")
        self.end_headers()
        self.wfile.write(b"ok")

    def do_POST(self):
        length = int(self.headers.get("content-length") or 0)
        raw = self.rfile.read(length)
        received = time.time()
        token = self._token()
        expected = session_token(ARGS.session_file) if ARGS.session_file else EXPECTED_TOKEN
        token_ok = (expected is None and not ARGS.session_file) or (expected is not None and token == expected)
        try:
            body = json.loads(raw or b"{}")
        except json.JSONDecodeError:
            body = {}
        entry = {
            "t": received,
            "path": self.path,
            "model": body.get("model"),
            "stream": bool(body.get("stream")),
            "max_tokens": body.get("max_tokens"),
            "token_present": token is not None,
            "token_ok": token_ok,
            "header_names": sorted(k.lower() for k in self.headers.keys()),
            "turn_header": self.headers.get("x-amalgament-turn"),
        }
        entry.update(sizes(body, len(raw)))
        if ARGS.dump_dir:
            name = f"{ARGS.dump_dir}/req-{int(received * 1000)}-{uuid.uuid4().hex[:6]}.json"
            with open(name, "wb") as f:
                f.write(raw)
            entry["dump"] = name
        if not self.path.split("?")[0].rstrip("/").endswith("/messages"):
            entry["outcome"] = "404"
            self._log(entry)
            self._json(404, {"type": "error", "error": {"type": "not_found_error", "message": self.path}})
            return
        if not token_ok:
            entry["outcome"] = "401"
            self._log(entry)
            self._json(401, {"type": "error", "error": {"type": "authentication_error", "message": "unknown session token"}})
            return
        kind, a, b = plan(body)
        entry["answer"] = kind if kind == "text" else f"tool:{a}"
        self._log(entry)
        input_tokens = max(1, len(raw) // 4)
        model = body.get("model") or "fake"
        if not body.get("stream"):
            if kind == "text":
                content = [{"type": "text", "text": a}]
                stop = "end_turn"
            else:
                content = [{"type": "tool_use", "id": "toolu_" + uuid.uuid4().hex[:20], "name": a, "input": b}]
                stop = "tool_use"
            self._json(200, {
                "id": "msg_" + uuid.uuid4().hex[:20], "type": "message", "role": "assistant",
                "model": model, "content": content, "stop_reason": stop, "stop_sequence": None,
                "usage": {"input_tokens": input_tokens, "output_tokens": 12,
                          "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0},
            })
            return
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("cache-control", "no-cache")
        self.send_header("connection", "close")
        self.end_headers()
        try:
            self._stream(model, input_tokens, kind, a, b)
        except (BrokenPipeError, ConnectionResetError):
            with LOCK, open(ARGS.log, "a") as f:
                f.write(json.dumps({"t": time.time(), "event": "client_left_mid_stream"}) + "\n")
        self.close_connection = True

    def _stream(self, model, input_tokens, kind, a, b):
        w = self.wfile
        msg_id = "msg_" + uuid.uuid4().hex[:20]
        time.sleep(ARGS.first_byte_ms / 1000.0)
        w.write(sse("message_start", {"type": "message_start", "message": {
            "id": msg_id, "type": "message", "role": "assistant", "model": model, "content": [],
            "stop_reason": None, "stop_sequence": None,
            "usage": {"input_tokens": input_tokens, "output_tokens": 1,
                      "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0}}}))
        w.flush()
        if kind == "text":
            w.write(sse("content_block_start", {"type": "content_block_start", "index": 0,
                                                "content_block": {"type": "text", "text": ""}}))
            words = a.split(" ")
            delay = b
            for i, word in enumerate(words):
                piece = word if i == 0 else " " + word
                w.write(sse("content_block_delta", {"type": "content_block_delta", "index": 0,
                                                    "delta": {"type": "text_delta", "text": piece}}))
                w.flush()
                if delay:
                    time.sleep(delay)
            w.write(sse("content_block_stop", {"type": "content_block_stop", "index": 0}))
            stop, out_tokens = "end_turn", max(1, len(a) // 4)
        else:
            w.write(sse("content_block_start", {"type": "content_block_start", "index": 0,
                                                "content_block": {"type": "tool_use", "id": "toolu_" + uuid.uuid4().hex[:20],
                                                                  "name": a, "input": {}}}))
            encoded = json.dumps(b)
            for i in range(0, len(encoded), 40):
                w.write(sse("content_block_delta", {"type": "content_block_delta", "index": 0,
                                                    "delta": {"type": "input_json_delta", "partial_json": encoded[i:i + 40]}}))
            w.write(sse("content_block_stop", {"type": "content_block_stop", "index": 0}))
            stop, out_tokens = "tool_use", max(1, len(encoded) // 4)
        w.write(sse("message_delta", {"type": "message_delta", "delta": {"stop_reason": stop, "stop_sequence": None},
                                      "usage": {"output_tokens": out_tokens}}))
        w.write(sse("message_stop", {"type": "message_stop"}))
        w.flush()

    def _json(self, status, obj):
        data = json.dumps(obj).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def _log(self, entry):
        with LOCK, open(ARGS.log, "a") as f:
            f.write(json.dumps(entry) + "\n")


def main():
    global ARGS, EXPECTED_TOKEN
    p = argparse.ArgumentParser()
    p.add_argument("--port", type=int, default=8790)
    p.add_argument("--host", default="127.0.0.1")
    p.add_argument("--log", default="model-requests.jsonl")
    p.add_argument("--token-file")
    p.add_argument("--session-file", help="read the token from this session file on every request")
    p.add_argument("--dump-dir")
    p.add_argument("--first-byte-ms", type=int, default=0,
                   help="added before the first byte, to stand in for provider latency")
    ARGS = p.parse_args()
    if ARGS.token_file:
        with open(ARGS.token_file) as f:
            EXPECTED_TOKEN = f.read().strip()
    server = ThreadingHTTPServer((ARGS.host, ARGS.port), Handler)
    print(f"fake model on {ARGS.host}:{ARGS.port}", file=sys.stderr, flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
