#!/usr/bin/env python3
"""Check that every app slug the product hard-codes connects on Composio.

A release preflight: it reads a checkout (or a release's repo tarball,
unpacked), collects the app slugs the web app and the crates name, maps each
through the backend's alias table (TOOLKIT_ALIASES in
crates/pipedream_mcp/src/outbound/composio.rs), and asks Composio, read
only, whether each toolkit exists and is one the catalog offers: a sign-in
Composio manages, a DCR OAuth sign-in, or a pasted token (the same rule as
offered_entry there).

    composio_slug_check.py --repo <checkout> [--secret-id amalgament/prod/composio-api-key]

The API key is read from Secrets Manager with the caller's AWS session
(`aws secretsmanager get-secret-value`), kept in memory and never printed.
--key-env NAME reads it from an environment variable instead (tests).
Exit 0 when every slug resolves and is offered, 1 when any does not, 2 when
the check could not run (no key, no network, unreadable sources).
"""

from __future__ import annotations

import argparse
import json
import os
import pathlib
import re
import subprocess
import sys
import urllib.error
import urllib.request

DEFAULT_API_URL = "https://backend.composio.dev/api/v3.1"
DEFAULT_SECRET_ID = "amalgament/prod/composio-api-key"
COMPOSIO_RS = "crates/pipedream_mcp/src/outbound/composio.rs"
TOKEN_RS = "crates/pipedream_mcp/src/outbound/composio/token.rs"
DCR_SCHEME = "DCR_OAUTH"

# Slugs that never go through Composio, with the reason.
NOT_COMPOSIO = {
    "github": "connected by Macro's own GitHub account link",
    "macro": "Macro's own MCP server",
    "github_git": "Macro's git egress, not an app",
}


def read(repo: pathlib.Path, rel: str) -> str:
    path = repo / rel
    if not path.is_file():
        raise FileNotFoundError(f"{rel} is not in the checkout")
    return path.read_text()


def block(text: str, start: str) -> str:
    """The text from `start` to the first line that closes it (`];`, `}`)."""
    i = text.index(start)
    end = re.search(r"\n(\]|\}|\))[^\n]*;?\n", text[i:])
    return text[i : i + end.end()] if end else text[i:]


def aliases(repo: pathlib.Path) -> dict[str, str]:
    """The backend's app slug to Composio toolkit slug table."""
    table = block(read(repo, COMPOSIO_RS), "const TOOLKIT_ALIASES")
    pairs = re.findall(r'\(\s*"([a-z0-9_-]+)",\s*"([a-z0-9_-]+)"\s*\)', table)
    if not pairs:
        raise ValueError("TOOLKIT_ALIASES has no pairs; the parser and composio.rs disagree")
    return dict(pairs)


def token_schemes(repo: pathlib.Path) -> set[str]:
    line = re.search(r"TOKEN_SCHEMES: \[&str; \d+\] = \[([^\]]*)\]", read(repo, TOKEN_RS))
    if not line:
        raise ValueError("TOKEN_SCHEMES not found in token.rs")
    return set(re.findall(r'"([A-Z_]+)"', line.group(1)))


def collect(repo: pathlib.Path) -> dict[str, set[str]]:
    """Every hard-coded app slug, with where it was found."""
    found: dict[str, set[str]] = {}

    def add(slug: str, where: str) -> None:
        found.setdefault(slug, set()).add(where)

    web = "apps/web/src"
    catalog = f"{web}/features/connector-import/core/catalog.ts"
    for slug in re.findall(r"appSlug: '([a-z0-9_-]+)'", read(repo, catalog)):
        add(slug, "connector-import catalog")

    tools = f"{web}/features/onboarding/core/tools.ts"
    featured = block(read(repo, tools), "export const ONBOARDING_PRIORITY_TOOLS")
    for slug in re.findall(r"\['([a-z0-9_-]+)', '", featured):
        add(slug, "onboarding featured tools")

    slugs = read(repo, f"{web}/lib/core/pipedream/slugs.ts")
    connect = re.search(r"SLACK_CONNECT_SLUG = '([a-z0-9_-]+)'", slugs)
    if not connect:
        raise ValueError("SLACK_CONNECT_SLUG not found in slugs.ts")
    add(connect.group(1), "slugs.ts")

    granola = read(repo, f"{web}/features/granola-connect/core/granola.ts")
    for slug in re.findall(r"GRANOLA_(?:MCP_)?APP_SLUG = '([a-z0-9_-]+)'", granola):
        add(slug, "granola")

    view = read(repo, f"{web}/features/settings/connections/integrations-view.tsx")
    for slug in re.findall(r"useAgentProviderItem\(props\.model, '([a-z0-9_-]+)'\)", view):
        # Slack's row connects Pipedream's OAuth app (connectSlugForPipedreamApp).
        add(connect.group(1) if slug == "slack" else slug, "Integrations agent tools")

    sources = block(read(repo, "crates/import/src/domain/models.rs"), "pub fn pipedream_app_slugs")
    for group in re.findall(r"=> &\[([^\]]*)\]", sources):
        for slug in re.findall(r'"([a-z0-9_-]+)"', group):
            add(slug, "crates/import sources")

    # Not crates/agent_egress: its approval tables name MCP servers on every
    # provider (native ones such as Datadog, Macro Connect's Google Drive)
    # to tell reads from writes; none is an app connected through Composio.

    for slug in list(found):
        if slug in NOT_COMPOSIO:
            del found[slug]
    if not found:
        raise ValueError("no slugs collected; the parsers and the sources disagree")
    return found


def offered(toolkit: dict, tokens: set[str]) -> bool:
    """offered_entry's rule: something to connect, a tool, and a sign-in
    Composio manages, a DCR sign-in, or a pasted token."""
    meta = toolkit.get("meta") or {}
    if toolkit.get("no_auth") or meta.get("tools_count") == 0:
        return False
    schemes = {s.upper() for s in toolkit.get("auth_schemes") or []}
    schemes |= {str(d.get("mode", "")).upper() for d in toolkit.get("auth_config_details") or []}
    return bool(toolkit.get("composio_managed_auth_schemes")) or DCR_SCHEME in schemes or bool(schemes & tokens)


def fetch_toolkit(api_url: str, key: str, slug: str) -> dict | None:
    """The toolkit, or None when Composio has none by that slug."""
    request = urllib.request.Request(f"{api_url.rstrip('/')}/toolkits/{slug}", headers={"x-api-key": key})
    try:
        with urllib.request.urlopen(request, timeout=20) as response:
            return json.load(response)
    except urllib.error.HTTPError as error:
        if error.code == 404:
            return None
        # The body can echo request details; only the status is reported.
        raise RuntimeError(f"Composio answered {error.code} for {slug}") from None


def secret_key(secret_id: str, region: str) -> str:
    result = subprocess.run(
        ["aws", "--region", region, "secretsmanager", "get-secret-value",
         "--secret-id", secret_id, "--query", "SecretString", "--output", "text"],
        capture_output=True, text=True,
    )
    if result.returncode != 0 or not result.stdout.strip():
        raise RuntimeError(f"could not read {secret_id} from Secrets Manager")
    return result.stdout.strip()


def check(repo: pathlib.Path, api_url: str, key: str) -> list[str]:
    """One line per slug that does not resolve or is not offered."""
    table = aliases(repo)
    tokens = token_schemes(repo)
    problems = []
    for slug, where in sorted(collect(repo).items()):
        toolkit_slug = table.get(slug, slug)
        shown = slug if toolkit_slug == slug else f"{slug} -> {toolkit_slug}"
        toolkit = fetch_toolkit(api_url, key, toolkit_slug)
        if toolkit is None:
            problems.append(f"UNRESOLVED  {shown}  ({', '.join(sorted(where))})")
        elif not offered(toolkit, tokens):
            problems.append(f"NOT OFFERED {shown}  ({', '.join(sorted(where))})")
        else:
            print(f"ok          {shown}")
    return problems


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--repo", type=pathlib.Path, required=True, help="checkout or unpacked repo tarball")
    ap.add_argument("--api-url", default=DEFAULT_API_URL)
    ap.add_argument("--secret-id", default=DEFAULT_SECRET_ID)
    ap.add_argument("--region", default="us-east-2")
    ap.add_argument("--key-env", help="read the API key from this environment variable instead")
    args = ap.parse_args(argv)
    try:
        key = os.environ.get(args.key_env, "") if args.key_env else secret_key(args.secret_id, args.region)
        if not key:
            raise RuntimeError("no Composio API key")
        problems = check(args.repo, args.api_url, key)
    except (OSError, ValueError, RuntimeError, urllib.error.URLError) as error:
        print(f"composio slug check could not run: {error}", file=sys.stderr)
        return 2
    for line in problems:
        print(line)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
