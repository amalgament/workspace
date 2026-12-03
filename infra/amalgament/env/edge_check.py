#!/usr/bin/env python3
"""Ask a real Caddy what the edge does with each path.

    python3 infra/amalgament/env/edge_check.py --caddy /path/to/caddy

Validates infra/amalgament/Caddyfile, then runs it on loopback with every
upstream replaced by one stub that answers 200 and reports the path and the
internal headers it received. So a 404 can only come from the edge, and a 200
shows what a service would have seen. Only the upstream addresses, the site
addresses (plain HTTP on loopback) and the web root are changed; every
matcher, rewrite and header rule is the file's own.

Then the same for the sandbox egress site (egress.Caddyfile), which is off
unless a file is mounted at /etc/caddy/sites/: with no file the adapted
config has no egress site at all; with it, the real https form adapts to a
listener of its own (8443) that serves only the egress name, and a run on
loopback shows that only the egress paths reach the egress listener (its own
stub), that no internal, teammate key or forwarding header gets through, and
that workspace paths and other names answer 404 or nothing there.

No network, no secrets. Exits 1 on any unexpected answer. Python 3.11+,
standard library only; the Caddy binary is the caller's (the deployed image
is caddy:2.10).
"""

from __future__ import annotations

import argparse
import http.server
import json
import os
import pathlib
import re
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request

CADDYFILE = pathlib.Path(__file__).resolve().parent.parent / "Caddyfile"
EGRESS_CADDYFILE = CADDYFILE.parent / "egress.Caddyfile"
SITES_IMPORT = "import /etc/caddy/sites/*.Caddyfile"
EGRESS_ADDRESS = "https://{$AMALGAMENT_EGRESS_SITE}:8443"
EGRESS_NAME = "egress.example.test"
# Headers the egress listener must never receive from the edge.
EGRESS_STRIPPED = ["x-macro-user-api-key", "forwarded", "x-forwarded-for", "x-forwarded-host",
                   "x-forwarded-proto", "x-forwarded-port", "x-forwarded-server", "x-forwarded-prefix",
                   "x-forwarded-ssl", "x-forwarded-uri", "x-forwarded-client-ip", "x-forwarded-scheme",
                   "x-forwarded-by", "x-real-ip", "via", "x-client-ip", "x-cluster-client-ip",
                   "true-client-ip", "cf-connecting-ip", "cf-connecting-ipv6", "fastly-client-ip",
                   "x-original-forwarded-for", "x-proxyuser-ip"]
# The egress listener routes the site serves (a path must start with one).
EGRESS_PREFIXES = ("/mcp/", "/mcp-custom/", "/git/")
EGRESS_EXACT = ("/mcp-macro", "/mcp-preview", "/model/v1/messages")
INTERNAL_HEADERS = [
    "x-internal-auth-key", "x-document-storage-service-auth-key",
    "x-internal-macro-user-id", "x-internal-macro-organization-id",
    "x-internal-fusionauth-user-id", "x-document-storage-service-user-id",
]
BLOCKED = "404 from the edge"


def both(route: str) -> list[str]:
    """The two public forms of an authentication service route."""
    return ["/auth" + route, "/auth/auth" + route]


# path -> BLOCKED, or the path the service must receive.
def expectations() -> list[tuple[str, str]]:
    rows: list[tuple[str, str]] = []
    blocked_auth = [
        "/login/password", "/login/passwordless", "/login/apple",
        "/ai-billing/credits/checkout", "/ai-billing/credits/purchase",
        "/ai-billing/auto-reload", "/ai-billing/overage",
        "/referral/send", "/referral/code",
        "/team/computers", "/team/computers/offers", "/team/computers/0b1c/power",
        "/system-status", "/system-status/history",
        "/webhooks/user/stripe",
        "/gtm-invite/links", "/gtm-invite/links/0b1c",
        "/internal/amalgament/credits/check",
    ]
    for route in blocked_auth:
        rows += [(path, BLOCKED) for path in both(route)]
    rows += [(path, BLOCKED) for path in [
        "/dss/account-managers", "/dss/account-managers/0b1c", "/dss/account-managers/0b1c/token",
        "/dss/v1/account-managers", "/dss/dss/account-managers/0b1c", "/account-managers",
        "/cognition/ai-cost/usage", "/cognition/ai-cost/pricing",
        "/agent-harness/ai-cost/usage", "/agent-harness/cognition/ai-cost/pricing",
        "/agent-harness/chat/completions", "/ai-editing/x", "/dss/internal/documents/0b1c/other",
        "/.well-known/openai-apps-challenge", "/i/x",
    ]]
    served_auth = [
        "/gtm-invite/public/tok", "/gtm-invite/redeem", "/gtm-invite/offer",
        "/ai-billing/summary", "/ai-billing/plans", "/webhooks/user", "/webhooks/user/delete",
        "/team/0b1c/members", "/login/sso", "/amalgament/launch", "/jwt/macro_api_token",
    ]
    for route in served_auth:
        rows += [("/auth" + route, route), ("/auth/auth" + route, "/auth" + route)]
    rows += [
        ("/amalgament/launch", "/amalgament/launch"),
        ("/dss/documents/0b1c", "/documents/0b1c"),
        ("/dss/internal/documents/0b1c/snapshot", "/internal/documents/0b1c/snapshot"),
        ("/lexical/comment-only-change", "/comment-only-change"),
        ("/cognition/chat", "/cognition/chat"),
        ("/agent-harness/sessions", "/sessions"),
        ("/app/settings/account-managers", "the web build"),
    ]
    return rows


# path -> the internal headers the service may still receive.
HEADERS_KEPT = {
    "/dss/internal/documents/0b1c/sync-content-updated": ["x-document-storage-service-auth-key"],
    "/dss/internal/documents/0b1c/snapshot": ["x-document-storage-service-auth-key"],
    "/dss/internal/documents/0b1c/interaction": ["x-document-storage-service-auth-key"],
    "/lexical/comment-only-change": ["x-internal-auth-key"],
    "/auth/jwt/macro_api_token": [],
    "/auth/auth/jwt/macro_api_token": [],
    "/auth/user/agent_setup": [],
    "/auth/webhooks/user": [],
    "/dss/documents/0b1c": [],
    "/lexical/other": [],
    "/agent-harness/sessions": [],
    "/cognition/chat": [],
    "/scheduled-action/x": [],
    "/mcp": [],
    "/email/x": [],
    "/calendar/x": [],
    "/contacts/x": [],
    "/notification/x": [],
    "/connection-gateway/x": [],
    "/sync/x": [],
    "/static-file/x": [],
    "/image-proxy/x": [],
    "/unfurl/x": [],
    "/amalgament/launch": [],
}


class Stub(http.server.BaseHTTPRequestHandler):
    def answer(self) -> None:
        length = int(self.headers.get("content-length") or 0)
        if length:
            self.rfile.read(length)
        body = json.dumps({
            "upstream": getattr(self.server, "name", "service"),
            "path": self.path,
            "host": self.headers.get("host"),
            "internal_headers": sorted(h for h in INTERNAL_HEADERS if self.headers.get(h) is not None),
            "egress_stripped": sorted(h for h in EGRESS_STRIPPED if self.headers.get(h) is not None),
        }).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    do_GET = do_POST = do_PATCH = do_DELETE = do_PUT = answer

    def log_message(self, *args) -> None:
        pass


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def ask(port: int, path: str, headers: dict[str, str] | None = None,
        method: str = "POST") -> tuple[int, dict | None]:
    request = urllib.request.Request(f"http://127.0.0.1:{port}{path}", method=method,
                                     data=b"{}" if method == "POST" else None, headers=headers or {})
    try:
        with urllib.request.urlopen(request, timeout=10) as response:
            raw = response.read()
            try:
                return response.status, json.loads(raw)
            except ValueError:
                return response.status, None
    except urllib.error.HTTPError as error:
        return error.code, None


def egress_expectations() -> list[tuple[str, str, str]]:
    """(method, path, BLOCKED or the path the egress listener must receive)."""
    served = [
        ("POST", "/mcp/github"), ("GET", "/mcp/github"), ("DELETE", "/mcp/github"), ("POST", "/mcp/internal"),
        ("POST", "/mcp-custom/k1"), ("POST", "/mcp-macro"), ("POST", "/mcp-preview"),
        ("GET", "/git/info/refs?service=git-upload-pack"), ("POST", "/git/git-upload-pack"),
        ("POST", "/git/git-receive-pack"),
        # The metered model route (feat/sandbox-metering). The listener
        # answers it as an unknown path while SANDBOX_MODEL_PROXY_ENABLED is
        # off; the site routes it either way.
        ("POST", "/model/v1/messages"),
    ]
    rows = [(method, path, path) for method, path in served]
    blocked = [
        "/", "/health", "/agent-harness-egress/health", "/agent-harness-egress/mcp-macro",
        "/agent-harness-egress/git/info/refs", "/anthropic/v1/messages", "/anthropic/v1/messages/count_tokens",
        "/brain/anthropic/v1/messages", "/brain/x", "/agent-harness-egress/anthropic/v1/messages",
        "/agent-harness-egress/brain/anthropic/v1/messages", "/agent-harness-egress/model/v1/messages",
        "/model/v1/messages/count_tokens", "/model/v1/messagesx", "/model/v1", "/model/x", "/mcp", "/mcp-macro/x", "/mcp-macrox", "/mcp-preview/x", "/git",
        "/app/", "/auth/login/password", "/auth/jwt/macro_api_token", "/dss/documents/0b1c", "/cognition/chat",
        "/agent-harness/sessions", "/preview/x", "/.well-known/oauth-protected-resource/mcp",
        "/chat/completions", "/sync/x", "/oauth2/authorize",
    ]
    rows += [(method, path, BLOCKED) for path in blocked for method in ("GET", "POST")]
    # The metered model route is POST only at the edge.
    rows += [(method, "/model/v1/messages", BLOCKED) for method in ("GET", "PUT", "DELETE", "PATCH")]
    return rows


# Dot segments, raw and encoded: whatever reaches the egress listener must
# still be an egress path once cleaned.
EGRESS_TRICKS = [
    "/mcp/../anthropic/v1/messages", "/mcp/%2e%2e/anthropic/v1/messages", "/git/../health",
    "/mcp-macro/../agent-harness-egress/health", "/mcp/..%2fanthropic/v1/messages", "//anthropic/v1/messages",
    "/MCP-MACRO", "/Git/info/refs", "/model/v1/messages/../../../anthropic/v1/messages",
    "/model/v1/%2e%2e/%2e%2e/anthropic/v1/messages",
]


# Raw paths the egress site must refuse outright (404, nothing reaches the
# listener): "..", "//", and a percent-encoded slash, dot or backslash in any
# case, on the MCP, git and model routes. Sent as written (no client cleaning).
EGRESS_RAW_REFUSED = [
    "/anthropic/v1/x/../../../mcp/foo", "/anthropic/v1/x/../../../mcp-macro", "/mcp/github/../github",
    "/mcp/./github/..", "/mcp//github", "//mcp/github", "/mcp-custom//k1", "/mcp/%2fgithub",
    "/mcp/github%2F..", "/mcp/%2e%2e/x", "/mcp/%2E%2E/x", "/mcp/a%5cb", "/mcp/a%5Cb", "/mcp/github%2e",
    "/git/../git/info/refs", "/git//git-upload-pack", "/git/info%2frefs", "/git/%2E%2E/git/git-receive-pack",
    "/git/git-upload-pack%5c", "/model/v1/x/../messages", "/model/v1//messages", "/model//v1/messages",
    "/model/v1/messages/..", "/model/v1/messages%2f", "/model/v1/%2e%2e/v1/messages", "/model%2Fv1/messages",
    "/model/v1/messages%5C",
]


def is_egress_path(path: str) -> bool:
    import posixpath
    import urllib.parse
    # Caddy's path matcher ignores case; the listener's router does not, so a
    # path that differs only in case reaches no route there.
    clean = posixpath.normpath(urllib.parse.unquote(path.split("?", 1)[0])).lower()
    return clean in EGRESS_EXACT or clean.startswith(EGRESS_PREFIXES)


def adapt(caddy: str, config: pathlib.Path, env: dict[str, str]) -> tuple[int, dict | None, str]:
    res = subprocess.run([caddy, "adapt", "--config", str(config), "--adapter", "caddyfile"],
                         env=env, capture_output=True, text=True)
    try:
        return res.returncode, json.loads(res.stdout), res.stderr
    except ValueError:
        return res.returncode, None, res.stderr


def server_hosts(server: dict) -> set[str]:
    return {host for route in server.get("routes", []) for match in route.get("match", [])
            for host in match.get("host", [])}


def check_egress_adapted(caddy: str, tmp: str) -> int:
    """The real files, adapted: off has no egress site, on has its own listener."""
    failures = 0
    base = pathlib.Path(tmp) / "adapt"
    sites = base / "sites"
    sites.mkdir(parents=True)
    text = CADDYFILE.read_text()
    assert text.count(SITES_IMPORT) == 1
    config = base / "Caddyfile"
    config.write_text(text.replace(SITES_IMPORT, f"import {sites}/*.Caddyfile"))
    env = dict(os.environ, AMALGAMENT_SITE="console.example.test", AMALGAMENT_AUTH_SITE="login.example.test",
               SYNC_UPSTREAM="sync.example.test:443", AMALGAMENT_EGRESS_SITE=EGRESS_NAME,
               XDG_DATA_HOME=tmp, XDG_CONFIG_HOME=tmp)

    print("\negress site, adapted from the real files")
    code, off, err = adapt(caddy, config, env)
    servers = (off or {}).get("apps", {}).get("http", {}).get("servers", {})
    listens = sorted(addr for server in servers.values() for addr in server.get("listen", []))
    raw = json.dumps(off)
    ok = code == 0 and EGRESS_NAME not in raw and "8102" not in raw and ":8443" not in listens
    failures += not ok
    print(f"{'ok  ' if ok else 'FAIL'} off (no file mounted) | no egress site, no :8443, no 8102 | "
          f"exit {code}, listeners {listens}{'' if code == 0 else ', ' + err[-500:]}")

    (sites / "egress.Caddyfile").write_text(EGRESS_CADDYFILE.read_text())
    code, on, err = adapt(caddy, config, env)
    servers = (on or {}).get("apps", {}).get("http", {}).get("servers", {})
    by_listen = {tuple(server.get("listen", [])): server for server in servers.values()}
    egress = by_listen.get((":8443",))
    others = [server for listen, server in by_listen.items() if listen != (":8443",)]
    ok = code == 0 and egress is not None and server_hosts(egress) == {EGRESS_NAME}
    failures += not ok
    print(f"{'ok  ' if ok else 'FAIL'} on: the :8443 listener serves only {EGRESS_NAME} | "
          f"exit {code}, listeners {sorted(by_listen)}, hosts {egress and sorted(server_hosts(egress))}"
          f"{'' if code == 0 else ', ' + err[-500:]}")
    ok = code == 0 and all(EGRESS_NAME not in server_hosts(server) for server in others) and \
        all("8102" not in json.dumps(server) for server in others)
    failures += not ok
    print(f"{'ok  ' if ok else 'FAIL'} on: no other listener serves {EGRESS_NAME} or reaches 8102")
    ok = code == 0 and egress is not None and "agent-harness-service:8102" in json.dumps(egress) and \
        not re.search(r'"dial": "(?!agent-harness-service:8102")', json.dumps(egress))
    failures += not ok
    print(f"{'ok  ' if ok else 'FAIL'} on: the :8443 listener dials only agent-harness-service:8102")
    policies = (on or {}).get("apps", {}).get("tls", {}).get("automation", {}).get("policies", [])
    egress_policy = [p for p in policies if EGRESS_NAME in p.get("subjects", [])]
    ok = len(egress_policy) == 1 and all(
        issuer.get("challenges", {}).get("http", {}).get("disabled") is True
        for issuer in egress_policy[0].get("issuers", []) if issuer.get("module") == "acme")
    failures += not ok
    print(f"{'ok  ' if ok else 'FAIL'} on: its certificate uses no HTTP challenge (no port 80 on the egress address)")
    return failures


def check_egress_served(caddy: str, tmp: str, stub_port: int, egress_stub_port: int) -> int:
    """The egress site on loopback, plain HTTP, with stubs for every upstream."""
    failures = 0
    base = pathlib.Path(tmp) / "served"
    sites = base / "sites"
    sites.mkdir(parents=True)
    console_port, egress_port = free_port(), free_port()
    site = EGRESS_CADDYFILE.read_text()
    assert site.count(EGRESS_ADDRESS) == 1
    site = site.replace(EGRESS_ADDRESS, f"http://{EGRESS_NAME}:{egress_port}")
    # TLS options do not apply to a plain HTTP site on loopback.
    site, removed = re.subn(r"\n\ttls \{\n.*?\n\t\}\n", "\n", site, flags=re.S)
    assert removed == 1
    site, n = re.subn(r"reverse_proxy agent-harness-service:8102", f"reverse_proxy 127.0.0.1:{egress_stub_port}", site)
    assert n == 2
    (sites / "egress.Caddyfile").write_text(site)
    text = CADDYFILE.read_text().replace(SITES_IMPORT, f"import {sites}/*.Caddyfile")
    text = re.sub(r"reverse_proxy [a-z_-]+:\d+", f"reverse_proxy 127.0.0.1:{stub_port}", text)
    web = base / "web"
    web.mkdir()
    (web / "index.html").write_text("the web build")
    text = text.replace("root * /srv/frontend", f"root * {web}")
    config = base / "Caddyfile"
    config.write_text(text)
    env = dict(os.environ, AMALGAMENT_SITE=f"http://127.0.0.1:{console_port}",
               AMALGAMENT_AUTH_SITE=f"http://127.0.0.1:{free_port()}", SYNC_UPSTREAM=f"127.0.0.1:{stub_port}",
               XDG_DATA_HOME=tmp, XDG_CONFIG_HOME=tmp)
    caddy_proc = start(caddy, config, env, egress_port)
    if caddy_proc is None:
        return 1
    host = {"Host": f"{EGRESS_NAME}:{egress_port}"}
    try:
        print("\negress site on loopback: method path | expected | got")
        for method, path, want in egress_expectations():
            status, seen = ask(egress_port, path, host, method=method)
            if want == BLOCKED:
                got = BLOCKED if status == 404 and seen is None else f"{status}, {seen}"
            elif status == 200 and seen and seen["upstream"] == "egress listener":
                got = seen["path"]
            else:
                got = f"{status}, {seen}"
            ok = got == want
            failures += not ok
            print(f"{'ok  ' if ok else 'FAIL'} {method} {path} | {want} | {got}")

        print("\negress site: dot segments and case; the listener sees only egress paths")
        for path in EGRESS_TRICKS:
            status, seen = ask(egress_port, path, host)
            ok = seen is None or (seen["upstream"] == "egress listener" and is_egress_path(seen["path"]))
            failures += not ok
            print(f"{'ok  ' if ok else 'FAIL'} {path} | 404 or an egress path | {status}, {seen and seen['path']}")

        print("\negress site: raw paths with '..', '//' or an encoded slash, dot or backslash are refused")
        for path in EGRESS_RAW_REFUSED:
            for method in ("GET", "POST"):
                status, seen = ask(egress_port, path, host, method=method)
                ok = status == 404 and seen is None
                failures += not ok
                print(f"{'ok  ' if ok else 'FAIL'} {method} {path} | 404, no upstream | {status}, {seen}")

        print("\negress site: headers the listener receives (every internal, key and forwarding header sent)")
        sent = dict(host, **{h: "dummy" for h in INTERNAL_HEADERS + EGRESS_STRIPPED})
        sent["forwarded"] = "for=203.0.113.9"
        sent["x-forwarded-for"] = "203.0.113.9"
        for path in ("/mcp-macro", "/mcp/github", "/mcp/internal", "/git/git-upload-pack", "/model/v1/messages"):
            status, seen = ask(egress_port, path, sent)
            got = (seen["internal_headers"], seen["egress_stripped"], seen["host"]) if status == 200 and seen \
                else f"status {status}"
            want = ([], [], f"{EGRESS_NAME}:{egress_port}")
            ok = got == want
            failures += not ok
            print(f"{'ok  ' if ok else 'FAIL'} {path} | none, none, Host kept | {got}")

        print("\negress listener: other names on its port, and the app site with egress on")
        for name in ("console.example.test", "127.0.0.1", "login.example.test"):
            status, seen = ask(egress_port, "/mcp-macro", {"Host": name})
            ok = seen is None
            failures += not ok
            print(f"{'ok  ' if ok else 'FAIL'} Host {name} on the egress port | no upstream | {status}, {seen}")
        status, seen = ask(console_port, "/mcp-macro")
        ok = seen is None or seen["upstream"] != "egress listener"
        failures += not ok
        print(f"{'ok  ' if ok else 'FAIL'} /mcp-macro on the app site | not the egress listener | {status}, {seen}")
        status, seen = ask(console_port, "/cognition/chat")
        ok = status == 200 and seen and seen["upstream"] == "service" and seen["path"] == "/cognition/chat"
        failures += not ok
        print(f"{'ok  ' if ok else 'FAIL'} /cognition/chat on the app site, egress on | served as before | {status}")
    finally:
        stop(caddy_proc)
    return failures


def start(caddy: str, config: pathlib.Path, env: dict[str, str], port: int):
    proc = subprocess.Popen([caddy, "run", "--config", str(config), "--adapter", "caddyfile"],
                            env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
    deadline = time.time() + 20
    while True:
        try:
            socket.create_connection(("127.0.0.1", port), timeout=0.5).close()
            return proc
        except OSError:
            if proc.poll() is not None or time.time() > deadline:
                print("caddy did not start:\n" + (proc.stderr.read() if proc.stderr else "")[-2000:])
                stop(proc)
                return None
            time.sleep(0.2)


def stop(proc) -> None:
    proc.terminate()
    try:
        proc.wait(timeout=10)
    except subprocess.TimeoutExpired:
        proc.kill()


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--caddy", required=True, help="path to a caddy binary")
    args = ap.parse_args()

    env = dict(os.environ, AMALGAMENT_SITE="console.example.test", AMALGAMENT_AUTH_SITE="login.example.test",
               SYNC_UPSTREAM="sync.example.test:443")
    validate = subprocess.run([args.caddy, "validate", "--config", str(CADDYFILE), "--adapter", "caddyfile"],
                              env=env, capture_output=True, text=True)
    print(f"caddy validate (the file as committed): exit {validate.returncode}")
    if validate.returncode != 0:
        print(validate.stderr[-2000:])
        return 1

    stub_port, console_port, login_port = free_port(), free_port(), free_port()
    stub = http.server.ThreadingHTTPServer(("127.0.0.1", stub_port), Stub)
    threading.Thread(target=stub.serve_forever, daemon=True).start()

    with tempfile.TemporaryDirectory() as tmp:
        web = pathlib.Path(tmp) / "web"
        web.mkdir()
        (web / "index.html").write_text("the web build")
        text = CADDYFILE.read_text()
        # Egress off: the import names an empty directory.
        empty_sites = pathlib.Path(tmp) / "no-sites"
        empty_sites.mkdir()
        assert text.count(SITES_IMPORT) == 1
        text = text.replace(SITES_IMPORT, f"import {empty_sites}/*.Caddyfile")
        text, upstreams = re.subn(r"reverse_proxy [a-z_-]+:\d+", f"reverse_proxy 127.0.0.1:{stub_port}", text)
        assert upstreams >= 15, upstreams
        assert text.count("root * /srv/frontend") == 1
        text = text.replace("root * /srv/frontend", f"root * {web}")
        config = pathlib.Path(tmp) / "Caddyfile"
        config.write_text(text)
        env = dict(os.environ, AMALGAMENT_SITE=f"http://127.0.0.1:{console_port}",
                   AMALGAMENT_AUTH_SITE=f"http://127.0.0.1:{login_port}", SYNC_UPSTREAM=f"127.0.0.1:{stub_port}",
                   XDG_DATA_HOME=tmp, XDG_CONFIG_HOME=tmp)
        caddy = subprocess.Popen([args.caddy, "run", "--config", str(config), "--adapter", "caddyfile"],
                                 env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
        try:
            deadline = time.time() + 20
            while True:
                try:
                    socket.create_connection(("127.0.0.1", console_port), timeout=0.5).close()
                    break
                except OSError:
                    if caddy.poll() is not None or time.time() > deadline:
                        print("caddy did not start:\n" + (caddy.stderr.read() if caddy.stderr else "")[-2000:])
                        return 1
                    time.sleep(0.2)

            failures = 0
            print("\npath | expected | got")
            for path, want in expectations():
                # The web build is files: read it. Everything else is posted.
                status, seen = ask(console_port, path, method="GET" if want == "the web build" else "POST")
                if want == BLOCKED:
                    got = BLOCKED if status == 404 else f"{status}, service saw {seen and seen.get('path')}"
                elif want == "the web build":
                    got = want if status == 200 and seen is None else f"{status}"
                else:
                    got = seen["path"] if status == 200 and seen else f"{status}"
                ok = got == want
                failures += not ok
                print(f"{'ok  ' if ok else 'FAIL'} {path} | {want} | {got}")

            print("\npath | internal headers the service may receive | received (all six were sent)")
            sent = {h: "dummy" for h in INTERNAL_HEADERS}
            for path, want in HEADERS_KEPT.items():
                status, seen = ask(console_port, path, sent)
                got = seen["internal_headers"] if status == 200 and seen else f"status {status}"
                ok = got == sorted(want)
                failures += not ok
                print(f"{'ok  ' if ok else 'FAIL'} {path} | {sorted(want)} | {got}")
            # The login site forwards none, on the paths it serves.
            status, seen = ask(login_port, "/oauth2/authorize", sent)
            got = seen["internal_headers"] if status == 200 and seen else f"status {status}"
            ok = got == []
            failures += not ok
            print(f"{'ok  ' if ok else 'FAIL'} login site /oauth2/authorize | [] | {got}")
            status, _ = ask(login_port, "/api/user", sent)
            ok = status == 404
            failures += not ok
            print(f"{'ok  ' if ok else 'FAIL'} login site /api/user | {BLOCKED} | {status}")

            total = len(expectations()) + len(HEADERS_KEPT) + 2
            print(f"\n{total - failures} of {total} answers as expected (app and login sites, egress off)")
        finally:
            caddy.terminate()
            try:
                caddy.wait(timeout=10)
            except subprocess.TimeoutExpired:
                caddy.kill()

        egress_stub_port = free_port()
        egress_stub = http.server.ThreadingHTTPServer(("127.0.0.1", egress_stub_port), Stub)
        egress_stub.name = "egress listener"
        threading.Thread(target=egress_stub.serve_forever, daemon=True).start()
        try:
            egress_failures = check_egress_adapted(args.caddy, tmp)
            egress_failures += check_egress_served(args.caddy, tmp, stub_port, egress_stub_port)
        finally:
            egress_stub.shutdown()
            stub.shutdown()
        print(f"\negress site: {egress_failures} unexpected answers")
        return 1 if failures or egress_failures else 0


if __name__ == "__main__":
    sys.exit(main())
