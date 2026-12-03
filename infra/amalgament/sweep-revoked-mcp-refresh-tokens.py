#!/usr/bin/env python3
"""One-off sweep, to run once after b4eceb7be is deployed (review 2026-11-11).

Before that fix, FusionAuth refused every revocation the MCP broker sent (the
client used a form body; FusionAuth 1.62.1 takes JSON only). The broker still
recorded the grant as revoked and refuses those refresh tokens itself, but the
FusionAuth refresh tokens stayed live upstream. When the upstream call failed,
the broker kept the binding, so every such token is findable by digest:

    bindings whose grant_id is in mcp_oauth_revoked_grants

This script lists each FusionAuth user's refresh tokens, hashes each the way
the broker does (base64url, no padding, of SHA-256), and revokes the ones whose
digest is on that list. Nothing else is touched: console sessions and live MCP
grants have no revoked binding.

Dry run by default; --apply revokes. Reads, never prints, secrets from the
environment: DATABASE_URL (MacroDB, read-only is enough), FUSIONAUTH_URL,
FUSIONAUTH_API_KEY. Nothing goes on a command line.

    DATABASE_URL=... FUSIONAUTH_URL=... FUSIONAUTH_API_KEY=... \\
      python3 infra/amalgament/sweep-revoked-mcp-refresh-tokens.py [--apply]
"""
from __future__ import annotations

import base64
import hashlib
import json
import os
import subprocess
import sys
import urllib.parse
import urllib.request

QUERY = (
    "SELECT b.refresh_token_digest FROM mcp_oauth_refresh_token_bindings b "
    "JOIN mcp_oauth_revoked_grants g ON g.grant_id = b.grant_id"
)


def digest(token: str) -> str:
    return base64.urlsafe_b64encode(hashlib.sha256(token.encode()).digest()).rstrip(b"=").decode()


def revoked_digests() -> set[str]:
    url = urllib.parse.urlparse(os.environ["DATABASE_URL"])
    env = {**os.environ, "PGHOST": url.hostname or "", "PGPORT": str(url.port or 5432),
           "PGUSER": urllib.parse.unquote(url.username or ""), "PGPASSWORD": urllib.parse.unquote(url.password or ""),
           "PGDATABASE": url.path.lstrip("/")}
    query = urllib.parse.parse_qs(url.query)
    if "sslmode" in query:
        env["PGSSLMODE"] = query["sslmode"][0]
    out = subprocess.run(["psql", "-At", "-c", QUERY], env=env, check=True, capture_output=True, text=True).stdout
    return {line.strip() for line in out.splitlines() if line.strip()}


def fusionauth(method: str, path: str, body: dict | None = None) -> dict:
    request = urllib.request.Request(
        os.environ["FUSIONAUTH_URL"].rstrip("/") + path, method=method,
        headers={"Authorization": os.environ["FUSIONAUTH_API_KEY"], "Content-Type": "application/json"},
        data=json.dumps(body).encode() if body is not None else None,
    )
    with urllib.request.urlopen(request, timeout=30) as response:
        raw = response.read()
        return json.loads(raw) if raw else {}


def users():
    start = 0
    while True:
        page = fusionauth("POST", "/api/user/search", {"search": {"queryString": "*", "numberOfResults": 500, "startRow": start}})
        found = page.get("users") or []
        yield from found
        start += len(found)
        if not found or start >= page.get("total", 0):
            return


def main() -> int:
    apply = "--apply" in sys.argv[1:]
    wanted = revoked_digests()
    print(f"revoked broker grants still bound: {len(wanted)}")
    if not wanted:
        return 0
    matched = 0
    for user in users():
        listing = fusionauth("GET", f"/api/jwt/refresh?userId={urllib.parse.quote(user['id'])}")
        for token in listing.get("refreshTokens") or []:
            value = token.get("token")
            if not isinstance(value, str):
                print("FusionAuth did not return refresh token values; cannot match digests. Stopping.", file=sys.stderr)
                return 2
            if digest(value) in wanted:
                matched += 1
                print(f"{'revoking' if apply else 'would revoke'} refresh token {token.get('id')} of user {user['id']}")
                if apply:
                    fusionauth("DELETE", f"/api/jwt/refresh?tokenId={urllib.parse.quote(token['id'])}")
    print(f"{'revoked' if apply else 'would revoke'}: {matched} of {len(wanted)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
