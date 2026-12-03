#!/usr/bin/env python3
"""Drive one opencode ACP agent the way the harness does, and time it.

Transport: `--stdio CMD` spawns the agent and speaks ndjson on its stdio (what
the sidecar does inside a container); `--ws URL` dials a sidecar's WebSocket
(what `outbound/sidecar.rs` does). Either way the frames are bare ACP
JSON-RPC, one per line or frame.

Per session: initialize, session/new with the egress MCP servers (HTTP, each
carrying `Authorization: Bearer <session token>`, exactly as
`SandboxEgress::acp_servers` renders them), an optional model switch, then the
prompts of a script. Per prompt it records the time to the first streamed
agent_message_chunk (the ACP-path TTFT, read the same way as agent_inmem's
"the turn streamed its first part"), the time to the prompt's response, the
stop reason, tool calls and the text.

Scripts (JSON): {"prompts": [{"text": "...", "cancel_after_ms": 800,
"steer": "...", "kill_after_ms": 500}], "model": "anthropic/claude-sonnet-5-5"}
- cancel_after_ms: send session/cancel that long after the prompt (Stop);
- steer: after the cancel, send this as the next prompt (Steer = cancel plus
  prompt, as the assessment maps it);
- sleep_before_ms: wait that long before sending the prompt (a person
  coming back later);
- kill_after_ms: kill the agent process mid-turn, start a fresh one, replay
  the conversation so far from OUR record (this script's own log of finished
  turns, standing in for the session log) as one context block, and send the
  same prompt again. Proves "the next message continues".

Output: one JSON object per prompt on stdout, and a summary at the end.
"""

import argparse
import asyncio
import json
import os
import shlex
import sys
import time

TOKEN_ENV = "SPIKE_SESSION_TOKEN"


class Conn:
    def __init__(self):
        self.next_id = 1
        self.pending = {}
        self.updates = asyncio.Queue()
        self.requests_from_agent = []
        self.closed = asyncio.Event()

    async def send(self, obj):
        raise NotImplementedError

    async def request(self, method, params, timeout=120):
        mid = self.next_id
        self.next_id += 1
        fut = asyncio.get_running_loop().create_future()
        self.pending[mid] = fut
        await self.send({"jsonrpc": "2.0", "id": mid, "method": method, "params": params})
        return await asyncio.wait_for(fut, timeout)

    async def notify(self, method, params):
        await self.send({"jsonrpc": "2.0", "method": method, "params": params})

    async def handle(self, line):
        try:
            msg = json.loads(line)
        except json.JSONDecodeError:
            return
        if "id" in msg and ("result" in msg or "error" in msg) and "method" not in msg:
            fut = self.pending.pop(msg["id"], None)
            if fut and not fut.done():
                fut.set_result(msg)
            return
        if msg.get("method") == "session/update":
            await self.updates.put((time.monotonic(), msg["params"]))
            return
        if "id" in msg and "method" in msg:
            # A request from the agent to us, the client.
            self.requests_from_agent.append(msg["method"])
            dump = os.environ.get("SPIKE_AGENT_REQUESTS")
            if dump:
                with open(dump, "a") as f:
                    f.write(json.dumps(msg) + "\n")
            await self.updates.put((time.monotonic(), {"_request": msg}))
            if msg["method"] == "session/request_permission":
                options = msg["params"].get("options") or []
                allow = next((o for o in options if "allow" in o.get("kind", "")), options[0] if options else None)
                result = {"outcome": {"outcome": "selected", "optionId": allow["optionId"]}} if allow else {"outcome": {"outcome": "cancelled"}}
                await self.send({"jsonrpc": "2.0", "id": msg["id"], "result": result})
            elif msg["method"] == "elicitation/create":
                # Answer a form with its first option, as a person picking it.
                schema = (msg["params"].get("requestedSchema") or {}).get("properties") or {}
                content = {}
                for key, prop in schema.items():
                    options = prop.get("enum") or [o.get("const") for o in prop.get("oneOf") or [] if "const" in o]
                    content[key] = options[0] if options else "the first one"
                await self.send({"jsonrpc": "2.0", "id": msg["id"],
                                 "result": {"action": "accept", "content": content}})
            else:
                await self.send({"jsonrpc": "2.0", "id": msg["id"],
                                 "error": {"code": -32601, "message": "not offered by this client"}})


class StdioConn(Conn):
    def __init__(self, cmd, env, cwd):
        super().__init__()
        self.cmd, self.env, self.cwd = cmd, env, cwd
        self.proc = None
        self.bytes_out = 0

    async def start(self):
        self.proc = await asyncio.create_subprocess_exec(
            *self.cmd, stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
            stderr=open(os.environ.get("SPIKE_AGENT_STDERR", os.devnull), "ab"),
            env=self.env, cwd=self.cwd, limit=64 * 1024 * 1024)
        asyncio.create_task(self._read())

    async def _read(self):
        while True:
            line = await self.proc.stdout.readline()
            if not line:
                break
            await self.handle(line)
        self.closed.set()

    async def send(self, obj):
        data = (json.dumps(obj) + "\n").encode()
        self.bytes_out += len(data)
        self.proc.stdin.write(data)
        await self.proc.stdin.drain()

    def pid(self):
        return self.proc.pid

    async def kill(self):
        self.proc.kill()
        await self.proc.wait()


class WsConn(Conn):
    def __init__(self, url):
        super().__init__()
        self.url = url
        self.ws = None

    async def start(self):
        import websockets
        self.ws = await websockets.connect(self.url, max_size=None)
        asyncio.create_task(self._read())

    async def _read(self):
        try:
            async for frame in self.ws:
                await self.handle(frame)
        except Exception:
            pass
        self.closed.set()

    async def send(self, obj):
        await self.ws.send(json.dumps(obj))

    def pid(self):
        return None

    async def kill(self):
        await self.ws.close()


def mcp_servers(base, token):
    if os.environ.get("SPIKE_ACP_MCP", "1") == "0":
        # The runner's config declares the servers itself (codemode off).
        return []
    header = [{"name": "Authorization", "value": f"Bearer {token}"}]
    return [
        {"type": "http", "name": "macro", "url": f"{base}/mcp-macro", "headers": header},
    ]


async def open_session(conn, cwd, egress, token, model):
    t0 = time.monotonic()
    init = await conn.request("initialize", {
        "protocolVersion": 1,
        # As agent_session advertises it (`initialize_request`): form and URL
        # elicitation, so an agent's question reaches the person.
        "clientCapabilities": {"fs": {"readTextFile": False, "writeTextFile": False}, "terminal": False,
                               "elicitation": {"form": {}, "url": {}}},
        "clientInfo": {"name": "spike-driver", "version": "0"},
    })
    t_init = time.monotonic()
    new = await conn.request("session/new", {"cwd": cwd, "mcpServers": mcp_servers(egress, token)})
    t_new = time.monotonic()
    if "error" in new:
        raise RuntimeError(f"session/new failed: {new['error']}")
    sid = new["result"]["sessionId"]
    switched = None
    if model:
        switched = await switch_model(conn, sid, new["result"], model)
    return sid, {
        "initialize_ms": round((t_init - t0) * 1000),
        "session_new_ms": round((t_new - t_init) * 1000),
        "agent_info": init.get("result", {}).get("agentInfo"),
        "model_switch": switched,
        "new_result_keys": sorted(new["result"].keys()),
        "config_options": [o.get("id") for o in new["result"].get("configOptions") or []],
    }


async def switch_model(conn, sid, new_result, model):
    for opt in new_result.get("configOptions") or []:
        if opt.get("id") in ("model", "models") or opt.get("category") == "model":
            r = await conn.request("session/set_config_option", {"sessionId": sid, "configId": opt["id"], "value": model})
            return {"via": "set_config_option", "ok": "error" not in r, "error": r.get("error")}
    r = await conn.request("session/set_model", {"sessionId": sid, "modelId": model})
    return {"via": "set_model", "ok": "error" not in r, "error": r.get("error")}


async def run_prompt(conn, sid, text, cancel_after_ms=None, kill_after_ms=None):
    while not conn.updates.empty():
        conn.updates.get_nowait()
    t0 = time.monotonic()
    fut = asyncio.ensure_future(conn.request("session/prompt", {
        "sessionId": sid, "prompt": [{"type": "text", "text": text}]}, timeout=180))
    first_chunk = None
    chunks, tools, kinds = [], [], {}
    cancel_sent = None
    killed = False
    while True:
        if kill_after_ms is not None and not killed and (time.monotonic() - t0) * 1000 >= kill_after_ms:
            await conn.kill()
            killed = True
            fut.cancel()
            break
        if cancel_after_ms is not None and cancel_sent is None and (time.monotonic() - t0) * 1000 >= cancel_after_ms:
            await conn.notify("session/cancel", {"sessionId": sid})
            cancel_sent = time.monotonic()
        try:
            at, upd = await asyncio.wait_for(conn.updates.get(), 0.05)
        except asyncio.TimeoutError:
            if fut.done():
                break
            continue
        u = upd.get("update") or {}
        kind = u.get("sessionUpdate") or ("agent_request" if "_request" in upd else "?")
        kinds[kind] = kinds.get(kind, 0) + 1
        if kind == "agent_message_chunk":
            if first_chunk is None:
                first_chunk = at
            content = u.get("content") or {}
            chunks.append(content.get("text", ""))
        elif kind == "tool_call":
            tools.append({"title": u.get("title"), "kind": u.get("kind"), "status": u.get("status")})
    resp = None
    if not killed:
        resp = fut.result() if fut.done() else await fut
    t_end = time.monotonic()
    # drain stragglers that arrived with the response
    while not conn.updates.empty():
        _, upd = conn.updates.get_nowait()
        u = upd.get("update") or {}
        kind = u.get("sessionUpdate", "?")
        kinds[kind] = kinds.get(kind, 0) + 1
        if kind == "agent_message_chunk":
            chunks.append((u.get("content") or {}).get("text", ""))
        elif kind == "tool_call":
            tools.append({"title": u.get("title"), "kind": u.get("kind"), "status": u.get("status")})
    return {
        "ttft_ms": round((first_chunk - t0) * 1000) if first_chunk else None,
        "total_ms": round((t_end - t0) * 1000),
        "stop_reason": (resp or {}).get("result", {}).get("stopReason") if resp else ("killed" if killed else None),
        "error": (resp or {}).get("error"),
        "cancel_to_end_ms": round((t_end - cancel_sent) * 1000) if cancel_sent else None,
        "tool_calls": len(tools),
        "tools": tools,
        "update_kinds": kinds,
        "text": "".join(chunks)[:400],
    }


def replay_block(history):
    """Our record of the finished turns, as one context block for a fresh agent."""
    lines = ["<conversation_so_far>"]
    for turn in history:
        lines.append(f"person: {turn['user']}")
        lines.append(f"assistant: {turn['assistant']}")
    lines.append("</conversation_so_far>")
    return "\n".join(lines)


async def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--stdio", help="agent command, e.g. 'opencode acp'")
    ap.add_argument("--ws", help="sidecar websocket URL")
    ap.add_argument("--cwd", default=os.getcwd())
    ap.add_argument("--egress", required=True, help="egress base URL the MCP servers point at")
    ap.add_argument("--script", required=True)
    ap.add_argument("--label", default="")
    a = ap.parse_args()
    token = os.environ.get(TOKEN_ENV, "")
    script = json.load(open(a.script))
    model = script.get("model")

    def make():
        if a.stdio:
            return StdioConn(shlex.split(a.stdio), dict(os.environ), a.cwd)
        return WsConn(a.ws)

    t_spawn = time.monotonic()
    conn = make()
    await conn.start()
    sid, opened = await open_session(conn, a.cwd, a.egress, token, model)
    opened["spawn_to_session_ms"] = round((time.monotonic() - t_spawn) * 1000)
    opened["pid"] = conn.pid()
    print(json.dumps({"label": a.label, "event": "opened", **opened}), flush=True)

    history, results = [], []
    for i, p in enumerate(script["prompts"]):
        if p.get("sleep_before_ms"):
            await asyncio.sleep(p["sleep_before_ms"] / 1000)
        r = await run_prompt(conn, sid, p["text"], p.get("cancel_after_ms"), p.get("kill_after_ms"))
        r.update({"label": a.label, "i": i, "prompt": p["text"][:80]})
        if p.get("rss") and conn.pid():
            r["rss_kb"] = rss_tree_kb(conn.pid())
        print(json.dumps(r), flush=True)
        results.append(r)
        if r["stop_reason"] == "killed":
            # A fresh process, the conversation replayed from our record.
            t_re = time.monotonic()
            conn = make()
            await conn.start()
            sid, reopened = await open_session(conn, a.cwd, a.egress, token, model)
            reopened["restart_to_session_ms"] = round((time.monotonic() - t_re) * 1000)
            print(json.dumps({"label": a.label, "event": "restarted_after_kill", **reopened}), flush=True)
            text = replay_block(history) + "\n\n" + p["text"] if history else p["text"]
            r2 = await run_prompt(conn, sid, text)
            r2.update({"label": a.label, "i": i, "prompt": "(retry after kill) " + p["text"][:60]})
            print(json.dumps(r2), flush=True)
            results.append(r2)
            r = r2
        elif p.get("steer"):
            r2 = await run_prompt(conn, sid, p["steer"])
            r2.update({"label": a.label, "i": i, "prompt": "(steer) " + p["steer"][:60]})
            print(json.dumps(r2), flush=True)
            results.append(r2)
            r = r2
        history.append({"user": p["text"], "assistant": r["text"]})
    await conn.kill()


def rss_tree_kb(pid):
    """RSS of a process and its children, from ps."""
    import subprocess
    out = subprocess.run(["ps", "-A", "-o", "pid=,ppid=,rss="], capture_output=True, text=True).stdout
    rows = [tuple(int(x) for x in line.split()) for line in out.splitlines() if line.strip()]
    kids = {pid}
    changed = True
    while changed:
        changed = False
        for p, pp, _ in rows:
            if pp in kids and p not in kids:
                kids.add(p)
                changed = True
    return sum(r for p, _, r in rows if p in kids)


if __name__ == "__main__":
    asyncio.run(main())
