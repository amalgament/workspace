#!/usr/bin/env python3
"""Per-service runtime env for the Amalgament single-host deployment.

    python3 infra/amalgament/env/generate.py --settings infra/amalgament/settings.json --out <dir>
    python3 infra/amalgament/env/generate.py render --in <dir> --out /run/amalgament/env
    python3 infra/amalgament/env/generate.py check-random --settings <settings.json>

`generate` (the default) is offline and deterministic. It scans this checkout
for what the services read, writes one `<service>.env` per container, and
fails when a check fails:

  * every `service_url!` in crates/macro_service_urls has an `OVERRIDE_*` in
    every Rust service file, and none of them names a *.macro.com or
    *.macroverse.workers.dev host. The one exception is a third-party
    provider's own address (PROVIDER_URLS): it is left to the code, and the
    code's default is checked against the address expected here;
  * nothing that turns on a feature this deployment keeps off is written to
    any file (off_switch_failures);
  * every env var a service's config loader requires (MacroConfig fields with
    no default and not optional, and `env_vars!` types the service's crate
    closure constructs) is present in that service's file;
  * no secret appears as a literal: secret values are either a Secrets Manager
    secret NAME (for vars the code resolves through Secrets Manager in prod)
    or an `sm:<name>` reference that `render` resolves on the host;
  * every secret referenced is declared in infra/amalgament/secrets.json.

`render` runs on the host. It replaces each `sm:<name>` with the secret value
fetched by the AWS CLI (instance role) and writes 0600 files to a tmpfs; the
values are never printed.

`check-random` also runs on the host. It reads each secret that secrets.json
marks `"placeholder": "random"` (one that verifies signatures) and fails if
its value is empty, a known placeholder word or shorter than 24 characters.
It reads the secret itself and not the rendered env file, because the
services fetch these by name: the rendered file holds only the name. Only
names are printed. Python 3.11+, standard library only.
"""

from __future__ import annotations

import argparse
import ipaddress
import json
import os
import pathlib
import re
import subprocess
import sys
import tomllib
import urllib.parse

HERE = pathlib.Path(__file__).resolve().parent
REPO = HERE.parents[2]
SECRETS_JSON = HERE.parent / "secrets.json"
SM_REF = "sm:"
# A secret inside a larger value: "smurl:<secret id>|<template>", where the
# template's "{}" takes the secret (render). For URLs that carry a password.
SM_URL = "smurl:"

# ── What runs ───────────────────────────────────────────────────────────────
# compose service name -> crate dir, and which src/bin entries belong to the
# binary this container runs (other bins are one-off tools and are not scanned).
# `resolved_secrets`: vars a library would fetch by name, but which this
# service reads as values from its env (it holds no AWS credentials), so
# they are rendered as `sm:` references here.
RUST_SERVICES: dict[str, dict] = {
    "authentication-service": {"crate": "services/authentication_service", "bins": []},
    "connection_gateway": {"crate": "services/connection_gateway", "bins": []},
    "contacts_service": {"crate": "services/contacts_service", "bins": []},
    "document_storage_service": {"crate": "services/document_storage_service", "bins": []},
    "document_upload_finalizer": {"crate": "services/document_upload_finalizer_handler", "bins": ["local_worker.rs"]},
    "email_service": {"crate": "services/email_service", "bins": []},
    "email_pubsub_workers": {"crate": "services/email_service", "bins": ["pubsub_workers"]},
    "calendar_service": {"crate": "services/calendar_service", "bins": []},
    "notification_service": {"crate": "services/notification_service", "bins": []},
    "search_processing_service": {"crate": "services/search_processing_service", "bins": []},
    "static_file_service": {"crate": "services/static_file_service", "bins": []},
    "unfurl_service": {"crate": "services/unfurl_service", "bins": []},
    # Fetches user-supplied URLs, so no instance role (imds-guard.sh): its
    # JWT secrets are rendered values (src/main.rs ResolvedEnvSecrets).
    "image_proxy_service": {
        "crate": "services/image_proxy_service",
        "bins": [],
        "resolved_secrets": ["JWT_SECRET_KEY", "MACRO_API_TOKEN_PUBLIC_KEY"],
    },
    "agent_harness_service": {"crate": "services/agent_harness_service", "bins": []},
}

# Non-Rust containers: the vars each reads, from their source
# (services/lexical-service/src/server.ts, services/sync-service/src,
# docker/sync-service.Dockerfile, docker/ai-editing-worker.Dockerfile).
NODE_SERVICES: dict[str, list[str]] = {
    "lexical_service": ["PORT", "INTERNAL_AUTH_KEY", "SYNC_SERVICE_AUTH_KEY", "SYNC_SERVICE_URL"],
    "sync_service": ["INTERNAL_API_SECRET_KEY", "DOCUMENT_PERMISSIONS_SECRET", "DSS_INTERNAL_AUTH_KEY"],
    # Its provider keys are added only in the "full" AI editing state
    # (node_service_vars); in every other state the file holds no key.
    "ai_editing_worker": ["AI_EDITING_LLM_ROUTES", "SYNC_WS_BASE"],
    "websocket_service": [],
}

# settings `ai_editing`: how much of the AI editing worker this host runs.
#   off         the worker does not run; no tool that needs it is offered.
#   mechanical  the worker runs with its two model routes refused and no
#               provider key; the tools that run no model are offered.
#   full        the worker runs every route on the provider keys. Its model
#               routes hold no prepaid credit, so setup-host.sh refuses it.
AI_EDITING_MODES = ("off", "mechanical", "full")
# The provider keys the worker's model routes read, and only in "full".
AI_EDITING_PROVIDER_KEYS = ["OPENAI_API_KEY", "ANTHROPIC_API_KEY"]

# In-network addresses (compose service names / aliases in compose.yml).
NET = {
    "auth": "http://authentication-service:8080",
    "dss": "http://document-storage-service:8080",
    "search_processing": "http://search-processing-service:8080",
    "connection_gateway": "http://connection-gateway:8080",
    "connection_gateway_ws": "ws://connection-gateway:8080",
    "harness": "http://agent-harness-service:8080",
    "harness_egress": "http://agent-harness-service:8102",
    "notification": "http://notification-service:8080",
    "static_file": "http://static-file-service:8080",
    "unfurl": "http://unfurl-service:8080",
    "contacts": "http://contacts-service:8080",
    "email": "http://email-service:8080",
    "calendar": "http://calendar-service:8080",
    "image_proxy": "http://image-proxy-service:8080",
    "lexical": "http://lexical-service:8096",
    "sync": "http://sync-service:8787",
    "ai_editing": "http://ai-editing-worker:8933",
    # The app test runner's run socket, on the app_test_socket volume only
    # the harness mounts (the runner has no network).
    "app_test_runner": "unix:/run/app-tests/runner.sock",
    # Not deployed on this host; an unresolvable in-network name fails closed
    # instead of reaching Macro's gateway.
    "convert": "http://convert-service.invalid:8080",
    "kafka": "kafka:29092",
    "redis": "redis://redis:6379",
    "opensearch": "http://opensearch:9200",
    "fusionauth": "http://fusionauth:9011",
    "postgres": "postgres:5432",
}

# Where macrodb and fusionauth live (settings `database.mode`):
#   neon  the Neon project (macrodb-url, settings.neon), until the cutover;
#   host  the `postgres` compose service on this host (docs/amalgament-host-postgres.md).
# Rollback is flipping the setting back and re-running setup-host.sh.
DATABASE_MODES = ("neon", "host")
# Host mode: roles the `postgres` service creates (infra/amalgament/postgres/init.sh).
HOST_DB = {
    "macrodb": "macrodb",
    "macrodb_owner": "macrodb_owner",
    "fusionauth": "fusionauth",
    "fusionauth_app": "fusionauth_app",
}


def ai_editing_mode(st: dict) -> str:
    mode = st.get("ai_editing", "off")
    if mode not in AI_EDITING_MODES:
        raise ValueError(f'ai_editing must be "off", "mechanical" or "full", not {mode!r}')
    return mode


# settings `egress_host`: the public name a sandbox outside this host uses to
# reach the harness's egress listener (egress.Caddyfile, compose.egress.yml,
# docs/amalgament-sandbox-egress.md). Empty or absent, the default, is off:
# no site, no port, and the egress base URL stays in-network. Set, it needs
# the two private addresses the edge publishes on, so the egress address
# carries nothing but the egress site.
# The names the edge serves, or that compose falls back to, that the egress
# site must never share (compose.yml AMALGAMENT_SITE, AMALGAMENT_AUTH_SITE).
EDGE_DEFAULT_HOSTS = ("console.amalgament.com", "login.amalgament.com")
DNS_NAME = re.compile(r"(?=.{4,253}$)(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,63}")


def egress_settings(st: dict) -> dict[str, str] | None:
    """The egress site's compose values, or None when it is off.

    Raises ValueError for a setting that would put the egress site on a name
    the workspace serves, or on an address it shares."""
    host = st.get("egress_host", "")
    if not isinstance(host, str):
        raise ValueError("egress_host must be a string (empty: off)")
    if not host:
        return None
    if not DNS_NAME.fullmatch(host):
        raise ValueError(f"egress_host must be a lower-case DNS name with no port or scheme, not {host!r}")
    taken = set(EDGE_DEFAULT_HOSTS)
    for key in ("app_origin", "platform_origin", "fusionauth_public_origin"):
        if st.get(key):
            taken.add((urllib.parse.urlsplit(st[key]).hostname or "").lower())
    if host in taken:
        raise ValueError(f"egress_host {host} is a name the workspace or the platform already serves")
    preview = str(st.get("preview_domain") or "").lower()
    if preview and (host == preview or host.endswith("." + preview)):
        raise ValueError(f"egress_host {host} is inside the preview domain {preview}")
    addresses = {}
    for key in ("egress_private_address", "app_private_address"):
        value = st.get(key, "")
        try:
            address = ipaddress.IPv4Address(value)
        except (ipaddress.AddressValueError, ValueError, TypeError):
            raise ValueError(f"{key} must be the host's private IPv4 address when egress_host is set, not {value!r}") from None
        if not address.is_private or address.is_loopback or address.is_unspecified or address.is_link_local:
            raise ValueError(f"{key} must be a private interface address, not {value}")
        addresses[key] = str(address)
    if addresses["egress_private_address"] == addresses["app_private_address"]:
        raise ValueError("egress_private_address must differ from app_private_address: "
                         "the egress address carries the egress site and nothing else")
    return {
        "AMALGAMENT_EGRESS_SITE": host,
        "AMALGAMENT_EGRESS_ADDRESS": addresses["egress_private_address"],
        "AMALGAMENT_APP_ADDRESS": addresses["app_private_address"],
    }


def egress_base_url(st: dict) -> str:
    egress = egress_settings(st)
    return "https://" + egress["AMALGAMENT_EGRESS_SITE"] if egress else NET["harness_egress"]


def node_service_vars(svc: str, st: dict) -> list[str]:
    """The vars a non-Rust container gets under these settings."""
    wanted = list(NODE_SERVICES[svc])
    if svc == "ai_editing_worker" and ai_editing_mode(st) == "full":
        wanted += AI_EDITING_PROVIDER_KEYS
    return wanted


def database_mode(st: dict) -> str:
    mode = (st.get("database") or {}).get("mode", "neon")
    if mode not in DATABASE_MODES:
        raise SystemExit(f"settings database.mode must be one of {DATABASE_MODES}, not {mode!r}")
    return mode

# Constructions the scan over-reports: a library function that builds the env
# type is only called from a binary the service does not run. Each entry names
# the call path that was checked.
NOT_ON_PATH = {
    "USER_ID": "crates/memory Config::from_env (EnvVars::new) is only called by crates/memory/src/main.rs",
}

# service_url! types whose default is the third-party provider's own address in
# every environment (crates/macro_service_urls, "Google's host in every
# environment"). The override exists only to point a test at an emulator, so
# none is written; the code's prod default must equal the address here, and a
# change upstream fails generation until someone has read it.
PROVIDER_URLS = {
    "OVERRIDE_GMAIL_API_URL": "https://www.googleapis.com/gmail/v1",
    "OVERRIDE_GOOGLE_CALENDAR_API_URL": "https://www.googleapis.com/calendar/v3",
    "OVERRIDE_GOOGLE_PEOPLE_API_URL": "https://people.googleapis.com/v1",
    "OVERRIDE_GOOGLE_OAUTH_CERTS_URL": "https://www.googleapis.com/oauth2/v3/certs",
    "OVERRIDE_GOOGLE_OAUTH_AUTHORIZATION_URL": "https://accounts.google.com/o/oauth2/v2/auth",
    "OVERRIDE_GOOGLE_OAUTH_TOKEN_URL": "https://oauth2.googleapis.com/token",
    "OVERRIDE_GOOGLE_OAUTH_REVOKE_URL": "https://oauth2.googleapis.com/revoke",
    "OVERRIDE_GOOGLE_OAUTH_TOKEN_INFO_URL": "https://www.googleapis.com/oauth2/v3/tokeninfo",
    "OVERRIDE_MICROSOFT_GRAPH_URL": "https://graph.microsoft.com/v1.0/",
    "OVERRIDE_MICROSOFT_LOGIN_URL": "https://login.microsoftonline.com/",
    "OVERRIDE_MICROSOFT_LOGIN_PAGE_URL": "https://login.microsoftonline.com/",
}

# MacroConfig structs a service loads only after another setting selects them,
# so their fields are required only where that setting is written. Each entry
# names the gate and the call path that was checked.
#   agent_harness_service: Config::computer_fleet() (src/config.rs) loads
#   IncusFleetSettings or DockerFleetSettings only when COMPUTERS_FLEET names
#   that fleet; unset, it returns None before reading either group.
CONDITIONAL_CONFIGS = {
    "IncusFleetSettings": "COMPUTERS_FLEET",
    "DockerFleetSettings": "COMPUTERS_FLEET",
}

# Placeholders for values the merged code requires at startup for features
# that stay off here. None is a credential and none reaches a real service.
INERT_HOST = re.compile(r"^https://[a-z0-9.-]+\.invalid(/|$)")
# document_storage_service refuses to start without a PostHog project key
# (src/config.rs). It only reads feature flags with it, and the host below
# does not resolve, so every flag reads as off. No other service may hold a
# key: in the agent harness a key turns on suggestion and routine generation,
# agent teammates and MCP analytics (owner decision 2026-11-17).
POSTHOG_PLACEHOLDER_KEY = "disabled-no-posthog-project"
POSTHOG_INERT_HOST = "https://posthog.invalid"
POSTHOG_KEY_HOLDERS = {"document_storage_service"}
# Server-side capture in the agent harness (LLM, MCP and error events,
# services/agent_harness_service/src/server_analytics.rs) reads its own pair,
# POSTHOG_CAPTURE_API_KEY and POSTHOG_CAPTURE_HOST, which turn on nothing but
# capture (owner decision 2026-11-19). The key is the project's public token,
# the same one the web build ships (infra/amalgament/build-web.sh); it can
# only send events. On unless settings say
# `"posthog_server_analytics": false`.
POSTHOG_CAPTURE_TOKEN = "phc_wpkCRysb8Zuy5HvsFvXMCJKzA3rFhUCXfsKXgPMskN3X"
POSTHOG_CAPTURE_HOST = "https://us.i.posthog.com"

# Variables that switch on something this deployment keeps off (owner
# decisions 2026-11-17 and the spend audit of that date). Writing one to any
# env file fails generation; turning a feature on starts with editing this
# table on purpose.
KEPT_OFF = {
    "TAVILY_API_KEY": "web search through Tavily (a separate bill outside the gateway)",
    "MACRO_MEMORY_GENERATION": "nightly memory refresh (charged to customers for work they did not start)",
    "CONNECT_CUSTOMER_KEY": "Macro Connect",
    "OPENBAO_ADDRESS": "passwords (OpenBao)",
    "PASSWORDS_JWT_ISSUER": "passwords",
    "PASSWORDS_JWT_SIGNING_KEY": "passwords",
    "COMPUTERS_FLEET": "team computers",
    "FOCUS_ENABLED_EMAIL_DOMAINS": "thread due dates (email focus worker)",
    "ENABLE_AI_USAGE_BILLING": "upstream settlement, auto-reload and overage charges on the Stripe key",
    # crates/macro_user_id/src/staff.rs: unset, no account is staff, and the
    # staff-only routes (system status broadcast, staff invite links) are
    # not mounted. This deployment has no staff domain.
    "STAFF_EMAIL_DOMAIN": "staff accounts (system status broadcast, staff invite links)",
    # Upstream's production config sets it (macro-transcriber), so a copied
    # setting could bring it in. LIVEKIT_SERVER_URL's .invalid check below is
    # the second layer.
    "LIVEKIT_TRANSCRIPTION_AGENT_NAME": "call transcription: a LiveKit speech-to-text agent per call on our account, no AiFeature, admission or prepaid hold (crates/call/src/outbound/livekit_rtc_client.rs:508-519); money review required before enabling",
}
# Switches that may be written only as off. Account managers (an agent
# account holding a lasting key that acts as a person) stay off; the name is
# the one the service change is expected to read.
ONLY_FALSE = {
    "ACCOUNT_MANAGERS_ENABLED": "account managers",
}
KEPT_OFF_PREFIXES = {
    "COMPUTERS_": "team computers",
    "STRIPE_COMPUTER_": "team computer billing",
}


def off_switch_failures(svc: str, env: dict[str, str]) -> list[str]:
    """Why this service's env would turn on something kept off; empty when clean."""
    out = []
    for var in sorted(env):
        why = KEPT_OFF.get(var) or next((w for p, w in KEPT_OFF_PREFIXES.items() if var.startswith(p)), None)
        if why:
            out.append(f"{svc}: {var} must stay unset here: {why}")
    for var, why in ONLY_FALSE.items():
        if env.get(var, "false") != "false":
            out.append(f"{svc}: {var} may only be false here: {why}")
    if "POSTHOG_API_KEY" in env:
        if svc not in POSTHOG_KEY_HOLDERS:
            out.append(f"{svc}: POSTHOG_API_KEY must stay unset here: it turns on PostHog-flagged features")
        elif env["POSTHOG_API_KEY"] != POSTHOG_PLACEHOLDER_KEY:
            out.append(f"{svc}: POSTHOG_API_KEY must be the placeholder, not a project key")
    if ("POSTHOG_API_KEY" in env or "POSTHOG_HOST" in env) and env.get("POSTHOG_HOST") != POSTHOG_INERT_HOST:
        out.append(f"{svc}: POSTHOG_HOST must be {POSTHOG_INERT_HOST}")
    # The code reads STRIPE_ENABLED as on unless it is false, off or 0
    # (authentication_service create_user.rs stripe_billing_off): unset or
    # misspelled, the Stripe checkout, portal and plan-change routes mount and
    # the Stripe workers start beside the live key. So the authentication
    # service must carry exactly `false`, and no file may carry anything else.
    if svc == STRIPE_SWITCH_HOLDER and env.get("STRIPE_ENABLED") != "false":
        out.append(f"{svc}: STRIPE_ENABLED must be exactly false, not {env.get('STRIPE_ENABLED', 'unset')!r}")
    elif env.get("STRIPE_ENABLED", "false") != "false":
        out.append(f"{svc}: STRIPE_ENABLED must be exactly false")
    # Calls and agent speech are off: the LiveKit address never resolves.
    if "LIVEKIT_SERVER_URL" in env and not INERT_HOST.match(env["LIVEKIT_SERVER_URL"]):
        out.append(f"{svc}: LIVEKIT_SERVER_URL must be an .invalid host while LiveKit is off")
    # Under every_feature the thread due date worker exits and background AI
    # is admitted against credits or not at all.
    if env.get("ENABLE_AI_USAGE_ENFORCEMENT", "every_feature") != "every_feature":
        out.append(f"{svc}: ENABLE_AI_USAGE_ENFORCEMENT must be every_feature")
    return out


def settings_switch_failures(st: dict, svc: str, env: dict[str, str]) -> list[str]:
    """Switches that only a settings key may turn on, checked against the key.

    The agent37 sandbox provider needs `sandbox.provider` "agent37"; the
    public egress origin needs `egress_host`. Without the key, no file may
    carry the provider, any AGENT37_ value or an egress origin other than the
    in-network one, so an install cannot turn either on by accident.
    The sandbox model proxy needs `sandbox_model_proxy_enabled` true; without
    it, SANDBOX_MODEL_PROXY_ENABLED may only be false.
    """
    out = []
    if st.get("sandbox_model_proxy_enabled") is not True:
        if env.get("SANDBOX_MODEL_PROXY_ENABLED", "false") != "false":
            out.append(f"{svc}: SANDBOX_MODEL_PROXY_ENABLED may only be false unless settings "
                       "sandbox_model_proxy_enabled is true")
    elif svc != "agent_harness_service" and "SANDBOX_MODEL_PROXY_ENABLED" in env:
        out.append(f"{svc}: SANDBOX_MODEL_PROXY_ENABLED belongs to the harness only")
    block = st.get("sandbox")
    agent37 = isinstance(block, dict) and block.get("provider") == "agent37"
    if not agent37:
        if env.get("SANDBOX_PROVIDER", "daytona") != "daytona":
            out.append(f"{svc}: SANDBOX_PROVIDER may only be daytona unless settings sandbox.provider is agent37")
        for var in sorted(v for v in env if v.startswith("AGENT37_")):
            out.append(f"{svc}: {var} must stay unset unless settings sandbox.provider is agent37")
    if not egress_settings(st):
        if env.get("EXTERNAL_EGRESS_BASE_URL", NET["harness_egress"]) != NET["harness_egress"]:
            out.append(f"{svc}: EXTERNAL_EGRESS_BASE_URL must be {NET['harness_egress']} unless settings egress_host is set")
    if not published_apps_settings(st):
        for var in sorted(v for v in env if v.startswith(PUBLISHED_APPS_PREFIXES)):
            out.append(f"{svc}: {var} must stay unset unless settings published_apps.enabled is true")
    if not site_capture_settings(st):
        for var in sorted(v for v in env if v.startswith("BROWSER_RUN_")):
            out.append(f"{svc}: {var} must stay unset unless settings site_capture.enabled is true")
    elif svc != "agent_harness_service":
        for var in sorted(v for v in env if v.startswith("BROWSER_RUN_")):
            out.append(f"{svc}: {var} belongs to the harness only")
    if not custom_connections_settings(st).get("for_all"):
        if env.get("CUSTOM_CONNECTIONS_FOR_ALL", "false") != "false":
            out.append(f"{svc}: CUSTOM_CONNECTIONS_FOR_ALL may only be false unless settings "
                       "custom_connections.for_all is true")
    elif svc != "agent_harness_service" and "CUSTOM_CONNECTIONS_FOR_ALL" in env:
        out.append(f"{svc}: CUSTOM_CONNECTIONS_FOR_ALL belongs to the harness only")
    for var in sorted(v for v in env if v.startswith("AMALGAMENT_EGRESS_")):
        out.append(f"{svc}: {var} is a compose value for the edge, never a service variable")
    return out


STRIPE_SWITCH_HOLDER = "authentication-service"

# The authentication service refuses to start on a Stripe price id outside
# this pattern (src/config.rs configured_price_id, used by seat_prices() for
# STRIPE_PRICE_ID and STRIPE_MAX_PRICE_ID). The value comes from the host's
# settings (third_party.stripe_price_id), so its shape is checked here.
STRIPE_PRICE_ID_SHAPE = re.compile(r"price_[A-Za-z0-9_]{1,64}")
STRIPE_PRICE_ID_VAR = re.compile(r"STRIPE_\w*PRICE_ID")


def price_id_failures(svc: str, env: dict[str, str]) -> list[str]:
    """Stripe price ids the service would refuse at startup."""
    return [
        f"{svc}: {var} must match ^price_[A-Za-z0-9_]{{1,64}}$ or the authentication service will not start "
        "(settings third_party.stripe_price_id)"
        for var in sorted(env)
        if STRIPE_PRICE_ID_VAR.fullmatch(var) and not STRIPE_PRICE_ID_SHAPE.fullmatch(env[var])
    ]


UPSTREAM_HOST = re.compile(r"(^|[/.])(macro\.com|macroverse\.workers\.dev)(:|/|$)")


# ── Source scanning ─────────────────────────────────────────────────────────
def paste_snake_upper(name: str) -> str:
    """`paste`'s `:snake:upper`, which env_var!/service_url!/queue! use."""
    out, prev = [], "_"
    for ch in name:
        if ch.isupper() and prev != "_":
            out.append("_")
        out.append(ch)
        prev = ch
    return "".join(out).upper()


ENV_NAME = re.compile(r"[A-Z][A-Z0-9_]{2,}")


def strip_comments(text: str) -> str:
    """Drop comments and blank string contents (so braces and `//` inside
    strings cannot confuse the scanner), keeping literals that look like env
    var names."""
    out, i, n = [], 0, len(text)
    while i < n:
        c = text[i]
        if text.startswith("//", i):
            j = text.find("\n", i)
            i = n if j == -1 else j
        elif text.startswith("/*", i):
            j = text.find("*/", i + 2)
            i = n if j == -1 else j + 2
        elif c == "r" and re.match(r'r#*"', text[i:]) and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")):
            hashes = re.match(r'r(#*)"', text[i:]).group(1)
            end = text.find('"' + hashes, i + 2 + len(hashes))
            end = n if end == -1 else end
            body = text[i + 2 + len(hashes) : end]
            out.append('"' + (body if ENV_NAME.fullmatch(body) else "") + '"')
            i = end + 1 + len(hashes)
        elif c == '"':
            j = i + 1
            while j < n and text[j] != '"':
                j += 2 if text[j] == "\\" else 1
            body = text[i + 1 : j]
            out.append('"' + (body if ENV_NAME.fullmatch(body) else "") + '"')
            i = j + 1
        elif c == "'" and re.match(r"'(\\.|[^\\'])'", text[i:]):
            out.append("' '")
            i += len(re.match(r"'(\\.|[^\\'])'", text[i:]).group(0))
        else:
            out.append(c)
            i += 1
    return "".join(out)


def balanced(text: str, start: int, open_ch: str, close_ch: str) -> str:
    """The body of the bracket pair whose opener is the first `open_ch` at/after start."""
    i = text.index(open_ch, start)
    depth = 0
    for k in range(i, len(text)):
        if text[k] == open_ch:
            depth += 1
        elif text[k] == close_ch:
            depth -= 1
            if depth == 0:
                return text[i + 1 : k]
    return ""


def crate_closure(crate: pathlib.Path, seen: set[pathlib.Path] | None = None) -> set[pathlib.Path]:
    """The crate plus every workspace crate it reaches through path dependencies."""
    seen = set() if seen is None else seen
    if crate in seen:
        return seen
    seen.add(crate)
    data = tomllib.loads((crate / "Cargo.toml").read_text())
    tables = [data.get("dependencies") or {}]
    tables += [t.get("dependencies") or {} for t in (data.get("target") or {}).values()]
    for table in tables:
        for spec in table.values():
            if isinstance(spec, dict) and "path" in spec:
                dep = (crate / spec["path"]).resolve()
                if (dep / "Cargo.toml").exists():
                    crate_closure(dep, seen)
    return seen


def rust_sources(crate: pathlib.Path, bins: list[str] | None) -> list[pathlib.Path]:
    """Non-test sources. For the service's own crate (`bins` a list) only the listed
    src/bin entries; for a dependency (`bins` None) only its library."""
    out = []
    for path in (crate / "src").rglob("*.rs"):
        rel = path.relative_to(crate)
        if path.name in ("test.rs", "tests.rs") or any(p in ("test", "tests", "testing") for p in rel.parts):
            continue
        if len(rel.parts) > 2 and rel.parts[1] == "bin" and (bins is None or rel.parts[2] not in bins):
            continue
        if bins is None and rel.parts == ("src", "main.rs"):
            continue  # a dependency's own binary entry point is not on this service's path
        out.append(path)
    return out


ENV_MACRO = re.compile(r"\b(maybe_)?env_vars?!\s*[({]")
SECRET_CALL = re.compile(r"\b(get_maybe_secret_value|get_secret_value|new_from_secret_manager)\s*\(")
TOLERANT = re.compile(r"unwrap_or|\.ok\(\)|is_ok\(|is_err\(|let\s+Ok\(|if\s+let\s|match\s")
NOT_FIELDS = {"environment", "as_ref", "clone", "to_owned", "to_string", "value", "await", "as_str", "into", "unwrap"}


class CrateScan:
    """Everything one crate declares or does that touches env configuration."""

    def __init__(self, crate: pathlib.Path, bins: list[str] | None):
        self.required_types: set[str] = set()  # env_vars!/env_var! single types
        self.optional_types: set[str] = set()
        self.groups: dict[str, tuple[bool, list[str]]] = {}  # struct-form env_var! groups
        self.constructed: set[str] = set()  # T::new( / T::unwrap_new(
        self.config_fields: list[dict] = []  # MacroConfig fields
        self.secret_name_vars: set[str] = set()
        self.literals: set[str] = set()
        for path in rust_sources(crate, bins):
            raw = path.read_text()
            text = strip_comments(raw)
            self._env_macros(text)
            self._constructions(text)
            self.literals |= set(re.findall(r'"([A-Z][A-Z0-9_]{2,})"', text))
            if "MacroConfig" in text:
                self._macro_configs(text, str(path.relative_to(REPO)))
            self._secret_calls(text)

    def _constructions(self, text: str) -> None:
        """`T::new()` call sites whose statement does not handle absence."""
        for m in re.finditer(r"\b(\w+)::(?:new|unwrap_new)\s*\(", text):
            start = max(text.rfind(c, 0, m.start()) for c in ";{}")
            end = text.find(";", m.end())
            stmt = text[start + 1 : end if end != -1 else m.end() + 200]
            if not TOLERANT.search(stmt):
                self.constructed.add(m.group(1))

    def _env_macros(self, text: str) -> None:
        for m in ENV_MACRO.finditer(text):
            opener = text[m.end() - 1]
            body = balanced(text, m.end() - 1, opener, ")" if opener == "(" else "}")
            optional = bool(m.group(1))
            body = re.sub(r"#\[[^\]]*\]", "", body)
            for gm in re.finditer(r"struct\s+(\w+)\s*\{([^}]*)\}", body):
                members = re.findall(r"(?:pub(?:\([^)]*\))?\s+)?(\w+)\s*(?:,|$)", gm.group(2).strip())
                self.groups[gm.group(1)] = (optional, members)
            for name in re.findall(r"struct\s+(\w+)\s*;", body):
                (self.optional_types if optional else self.required_types).add(name)

    def _macro_configs(self, text: str, file: str) -> None:
        for m in re.finditer(r"#\[derive\([^)]*MacroConfig[^)]*\)\]", text):
            k = text.index("struct", m.end())
            struct = re.match(r"struct\s+(\w+)", text[k:]).group(1)
            body = balanced(text, k, "{", "}")
            depth, cur, fields = 0, "", []
            for ch in body:
                if ch in "<([{":
                    depth += 1
                elif ch in ">)]}":
                    depth -= 1
                if ch == "," and depth == 0:
                    fields.append(cur)
                    cur = ""
                else:
                    cur += ch
            fields.append(cur)
            for field in fields:
                attrs = re.findall(r"#\[(.*?)\]\s*(?=#|pub|\w+\s*:)", field, flags=re.S)
                decl = re.sub(r"#\[.*?\]\s*(?=#|pub|\w+\s*:)", "", field, flags=re.S).strip()
                fm = re.match(r"(?:pub(?:\([^)]*\))?\s+)?(\w+)\s*:\s*(.+)$", decl, re.S)
                if not fm:
                    continue
                ty = " ".join(fm.group(2).split())
                self.config_fields.append(
                    {
                        "key": fm.group(1).upper(),
                        "struct": struct,
                        "ty": ty,
                        "default": any(a.strip().startswith("macro_config_default") for a in attrs),
                        "file": file,
                    }
                )
                if re.match(r"(?:[\w:]+::)?LocalOrRemoteSecret\s*<", ty) or re.match(
                    r"(?:[\w:]+::)?OptionalLocalOrRemoteSecret\s*<", ty
                ):
                    self.secret_name_vars.add(fm.group(1).upper())

    def _secret_calls(self, text: str) -> None:
        for m in SECRET_CALL.finditer(text):
            args = balanced(text, m.end() - 1, "(", ")")
            for t in re.findall(r"\b([A-Z]\w+)::(?:new|unwrap_new)\s*\(", args):
                self.secret_name_vars.add(paste_snake_upper(t))
            for f in re.findall(r"\b(?:config|env|maybe_env|cfg)\s*\.\s*(\w+)", args):
                if f not in NOT_FIELDS:
                    self.secret_name_vars.add(f.upper())


_CRATE_CACHE: dict[tuple[pathlib.Path, tuple | None], CrateScan] = {}


def scan_crate(crate: pathlib.Path, bins: list[str] | None) -> CrateScan:
    key = (crate, tuple(bins) if bins is not None else None)
    if key not in _CRATE_CACHE:
        _CRATE_CACHE[key] = CrateScan(crate, bins)
    return _CRATE_CACHE[key]


class ServiceScan:
    def __init__(self, name: str, spec: dict):
        own_dir = (REPO / spec["crate"]).resolve()
        own = scan_crate(own_dir, spec["bins"])
        deps = [scan_crate(c, None) for c in crate_closure(own_dir) if c != own_dir]
        scans = [own, *deps]
        req_types = set().union(*(s.required_types for s in scans))
        opt_types = set().union(*(s.optional_types for s in scans))
        constructed = set().union(*(s.constructed for s in scans))
        self.required: dict[str, str] = {}
        # Fields of a config group loaded only when its gate is set: var -> gate.
        self.conditional: dict[str, str] = {}
        # Gates that are no longer optional in code (the table would then hide
        # a value the service needs at startup).
        self.gate_failures: list[str] = []
        gates = {f["key"]: f for f in own.config_fields if f["key"] in CONDITIONAL_CONFIGS.values()}
        for field in own.config_fields:
            ty = field["ty"]
            head = re.sub(r"<.*", "", ty).split("::")[-1].strip()
            inner = re.search(r"<\s*([\w:]+)\s*>", ty)
            if field["default"] or head in ("Option", "OptionalLocalOrRemoteSecret"):
                continue
            if head == "LocalOrRemoteSecret" and inner:
                head = inner.group(1).split("::")[-1]
            if head in opt_types and head not in req_types:
                continue
            gate = CONDITIONAL_CONFIGS.get(field["struct"])
            if gate:
                if gate not in gates or not gates[gate]["ty"].startswith("Option<"):
                    self.gate_failures.append(
                        f"{name}: {field['struct']} is listed as loaded only when {gate} is set, "
                        f"but {gate} is not an optional config field in {field['file']}")
                self.conditional.setdefault(field["key"], gate)
                continue
            self.required[field["key"]] = f"MacroConfig field in {field['file']}"
        # A field in both an always-loaded and a gated group stays required.
        for key in self.required:
            self.conditional.pop(key, None)
        for t in req_types & constructed:
            self.required.setdefault(paste_snake_upper(t), f"env_vars! {t} constructed")
        # Struct-form groups have generic names (`EnvVars`); count one only where
        # its own crate constructs it.
        for s in scans:
            for g, (optional, members) in s.groups.items():
                if not optional and g in s.constructed:
                    for t in members:
                        if paste_snake_upper(t) in NOT_ON_PATH:
                            continue
                        self.required.setdefault(paste_snake_upper(t), f"env_var! group {g} constructed")
        self.secret_name_vars = set().union(*(s.secret_name_vars for s in scans)) - set(
            spec.get("resolved_secrets", [])
        )
        # Every var name this service's code could read: declared env types,
        # config keys, and string literals naming vars.
        self.known = {paste_snake_upper(t) for t in req_types | opt_types}
        for s in scans:
            for _, members in s.groups.values():
                self.known |= {paste_snake_upper(t) for t in members}
        for s in scans:
            self.known |= {f["key"] for f in s.config_fields} | s.literals
        self.known |= set(self.required)


def scan_service_urls() -> list[str]:
    """Every service_url! type in crates/macro_service_urls (override var names)."""
    text = strip_comments((REPO / "crates/macro_service_urls/src/lib.rs").read_text())
    text = text.split("macro_rules! service_url", 1)[0] + text.split("macro_rules! service_url", 1)[1].split("\n}\n", 1)[1]
    names = re.findall(r"\b(?:pub\s+)?(?:struct\s+)?(\w+)\s*\{\s*local:", text)
    return sorted({"OVERRIDE_" + paste_snake_upper(n) for n in names})


def scan_service_url_prod_defaults() -> dict[str, str]:
    """Override var name -> the prod default the code falls back to."""
    # Not strip_comments: it blanks the URL strings this needs.
    text = re.sub(r"(?m)^\s*//.*$", "", (REPO / "crates/macro_service_urls/src/lib.rs").read_text())
    found = re.findall(r"\b(\w+)\s*\{\s*local:\s*\"[^\"]*\",\s*dev:\s*\"[^\"]*\",\s*prod:\s*\"([^\"]*)\"", text)
    return {"OVERRIDE_" + paste_snake_upper(n): prod for n, prod in found}


def scan_queues() -> dict[str, str]:
    """macro_queues type -> prod queue name."""
    # Not strip_comments: it blanks the name strings this needs.
    text = re.sub(r"(?m)^\s*//.*$", "", (REPO / "crates/macro_queues/src/lib.rs").read_text())
    return dict(re.findall(r"\b(\w+)\s*\{\s*local:\s*\"[^\"]*\",\s*dev:\s*\"[^\"]*\",\s*prod:\s*\"([^\"]*)\"", text))


def scan_local_queue_bindings() -> list[tuple[str, str, str]]:
    """(macro_queues type, env var, Name|Url) from xtask_local's resources.rs."""
    text = strip_comments((REPO / "tooling/xtask/crates/xtask_local/src/local/resources.rs").read_text())
    consts = dict(re.findall(r"pub const (\w+): &str = macro_queues::(\w+)::LOCAL;", text))
    out = []
    for m in re.finditer(r"Queue\s*\{\s*name:\s*([\w:]+),\s*bindings:\s*&\[(.*?)\],\s*\}", text, re.S):
        name = m.group(1)
        qtype = name.split("::")[1] if name.startswith("macro_queues::") else consts.get(name)
        for key, form in re.findall(r"\(\s*([\w:\"]+)\s*,\s*(Name|Url)\s*\)", m.group(2)):
            if key.startswith('"'):
                var = key.strip('"')
            else:
                var = "OVERRIDE_" + paste_snake_upper(key.split("::")[1])
            out.append((qtype, var, form))
    return out


def scan_local_resource_keys() -> tuple[list[str], list[str]]:
    """Bucket and table env keys from resources.rs (for coverage)."""
    text = (REPO / "tooling/xtask/crates/xtask_local/src/local/resources.rs").read_text()
    buckets = re.findall(r"Bucket\s*\{[^}]*env_key:\s*\"(\w+)\"", text, re.S)
    tables = re.findall(r"Table\s*\{[^}]*env_key:\s*\"(\w+)\"", text, re.S)
    return buckets, tables


# ── Values ──────────────────────────────────────────────────────────────────
class Secret:
    """A var whose value is the Secrets Manager secret `id` (under the prefix)."""

    def __init__(self, sid: str):
        self.sid = sid


class SecretUrl(Secret):
    """A var whose value is `template` with the secret `id` in place of {}."""

    def __init__(self, sid: str, template: str):
        super().__init__(sid)
        assert template.count("{}") == 1 and "|" not in template
        self.template = template


REDIS_URL = SecretUrl("redis-password", "redis://:{}@" + NET["redis"].removeprefix("redis://"))


def build_values(st: dict, queues: dict[str, str], bindings) -> dict[str, object]:
    app = st["app_origin"].rstrip("/")
    acct, region = st["account_id"], st["region"]
    sqs = f"https://sqs.{region}.amazonaws.com/{acct}/"
    b, t, fa, cf, kms = st["buckets"], st["tables"], st["fusionauth"], st["cloudfront"], st["kms"]
    sync_url = st.get("sync_service_url") or NET["sync"]
    macrodb_url = Secret("macrodb-host-url" if database_mode(st) == "host" else "macrodb-url")
    ai_edit_url = st.get("ai_editing_worker_url") or NET["ai_editing"]
    v: dict[str, object] = {
        "ENVIRONMENT": "prod",
        "MACRO_AWS_REGION": region,
        "AWS_REGION": region,
        "AWS_DEFAULT_REGION": region,
        "RUST_LOG": st.get("rust_log", "info"),
        # No trace or metric collector runs on the host. Empty turns OTLP
        # export off in macro_entrypoint (unset would retry 127.0.0.1:4317
        # forever); the filter keeps any span layer from recording.
        "OTEL_EXPORTER_OTLP_ENDPOINT": "",
        "OTEL_TRACE_FILTER": "off",
        "DD_ENV": "amalgament-prod",
        "PORT": "8080",
        "FRONTEND_ORIGIN": app,
        "APP_BASE_URL": app,
        # Brand (crates/brand) and the Platform bridge.
        "BRAND_WEB_ORIGIN": app,
        "BRAND_AUTH_SENDER": st["auth_sender"],
        "AMALGAMENT_PLATFORM_ORIGIN": st["platform_origin"].rstrip("/"),
        "AMALGAMENT_BRIDGE_KEY": Secret("amalgament-bridge-key"),
        # Per-message charge lines for the platform's rate card, which prices
        # production AI. On before any AI is charged: without lines a rate_card
        # batch with AI cost is held (423).
        "AMALGAMENT_PER_MESSAGE_LINES": "true",
        # The standard model, priced at the rate card's flat 5 credits a
        # message, and the paid default (owner decision 2026-11-11). Every
        # other model is priced by the platform from its cost. Both ids
        # Haiku is recorded under: direct (`claude-haiku-4-5`, and its dated
        # variants) and through OpenRouter (`openrouter/anthropic/<dotted id>`).
        # Through Vercel AI Gateway it is `vercel/anthropic/claude-haiku-4.5`
        # and `vercel/anthropic/claude-haiku-5.5` (standard up to its 95,000
        # prompt-token ceiling, prepaid_run.rs), listed only while that route
        # is on (settings anthropic_via).
        "AMALGAMENT_STANDARD_AI_MODELS": "claude-haiku-4-5,openrouter/anthropic/claude-haiku-4.5"
        + (",vercel/anthropic/claude-haiku-4.5,vercel/anthropic/claude-haiku-5.5"
           if vercel_ai_gateway(st) else ""),
        # Per-person public MCP limits, so one connected agent (ChatGPT,
        # Claude) cannot loop calls without end: 10 a second, 5,000 a day
        # (the default 50,000 is sized for a stress case, not launch).
        "AMALGAMENT_MCP_RATE_LIMITS": "true",
        "AMALGAMENT_MCP_CALLS_PER_DAY": "5000",
        # Meter outside actions (calls to Composio or Pipedream apps) and
        # agent writes over MCP. An organization that never bought credits
        # makes no outside call; past the free allowances (50 calls, 100
        # writes a day) a call is charged only after an owner acknowledged the
        # price. Needs the platform's refusal of charged actions while
        # PRODUCT_AGENT_ACTIONS is off (fix/pre-onboarding): deploy that first,
        # or a paid organization's charged call holds its batch, AI included.
        "AMALGAMENT_OUTSIDE_ACTIONS": "true",
        "AMALGAMENT_AGENT_ACTIONS": "true",
        # Workers (crates/workspace_workers): off until the owner turns them on
        # with settings `"workers_enabled": true` (service_overrides).
        # Off, the harness serves no /workers routes and runs no worker
        # sandbox, listener or sweeper, and routines that pick a worker are
        # refused.
        "WORKERS_ENABLED": "false",
        # Infra.
        "KAFKA_BROKERS": NET["kafka"],
        # Redis requires a password (review finding); it rides in the URL.
        "REDIS_URI": REDIS_URL,
        "REDIS_HOST": REDIS_URL,
        "DOCUMENT_STORAGE_SERVICE_REDIS_URI": REDIS_URL,
        "LAST_ONLINE_REDIS_URI": REDIS_URL,
        "OPENSEARCH_URL": NET["opensearch"],
        "OPENSEARCH_USERNAME": "macrouser",
        "OPENSEARCH_PASSWORD": Secret("opensearch-password"),
        "DATABASE_URL": macrodb_url,
        "DATABASE_URL_READONLY": macrodb_url,
        "MACRO_DB_URL": macrodb_url,
        # Service URLs (every service_url!; checked below).
        "OVERRIDE_APP_SERVICE_URL": app,
        "OVERRIDE_AUTH_SERVICE_URL": NET["auth"],
        "OVERRIDE_DOCUMENT_STORAGE_SERVICE_URL": NET["dss"],
        "OVERRIDE_CONVERT_SERVICE_URL": NET["convert"],
        "OVERRIDE_SEARCH_PROCESSING_SERVICE_URL": NET["search_processing"],
        "OVERRIDE_CONNECTION_GATEWAY_URL": NET["connection_gateway"],
        "OVERRIDE_CONNECTION_GATEWAY_WEBSOCKET_URL": NET["connection_gateway_ws"],
        "OVERRIDE_DOCUMENT_COGNITION_SERVICE_URL": NET["harness"] + "/cognition",
        "OVERRIDE_NOTIFICATION_SERVICE_URL": NET["notification"],
        "OVERRIDE_STATIC_FILE_SERVICE_URL": NET["static_file"],
        "OVERRIDE_STATIC_FILE_PUBLIC_URL": app + "/static-file",
        "OVERRIDE_AGENT_HARNESS_SERVICE_URL": NET["harness"],
        # The public https route to the harness (Caddyfile handle_path
        # /agent-harness/*): unsubscribe links in customer email point here,
        # so a recipient's mail client can reach /unsubscribe/{token}. The
        # in-network address above never works for that. Checked by
        # check-switches (UNSUBSCRIBE_LINK_SERVICES).
        "AGENT_HARNESS_PUBLIC_URL": app + "/agent-harness",
        "OVERRIDE_SCHEDULED_ACTION_SERVICE_URL": NET["harness"] + "/scheduled-action",
        "OVERRIDE_AGENT_HARNESS_EGRESS_URL": NET["harness_egress"],
        "OVERRIDE_MCP_SERVICE_URL": NET["harness"],
        "OVERRIDE_MCP_PUBLIC_URL": app + "/mcp",
        # MCP clients (ChatGPT, Claude) sign in through the Amalgament platform,
        # the account the workspace uses, not FusionAuth's Google IdP.
        "MCP_PLATFORM_SIGN_IN_URL": app + "/auth/amalgament/mcp/start",
        "OVERRIDE_COGNITION_PUBLIC_URL": app + "/cognition",
        "OVERRIDE_UNFURL_SERVICE_URL": NET["unfurl"],
        "OVERRIDE_CONTACTS_SERVICE_URL": NET["contacts"],
        "OVERRIDE_EMAIL_SERVICE_URL": NET["email"],
        "OVERRIDE_CALENDAR_SERVICE_URL": NET["calendar"],
        "OVERRIDE_IMAGE_PROXY_SERVICE_URL": NET["image_proxy"],
        "OVERRIDE_LEXICAL_SERVICE_URL": NET["lexical"],
        "OVERRIDE_SYNC_SERVICE_URL": sync_url,
        "OVERRIDE_AI_EDITING_WORKER_URL": ai_edit_url,
        # Every service that assembles AI tools reads it, but only the
        # harness mounts the socket's volume (compose.yml), so only it
        # reaches the runner; the others leave TestApp off
        # (APP_TEST_RUNS_ENABLED).
        "OVERRIDE_APP_TEST_RUNNER_URL": NET["app_test_runner"],
        # Which editing-worker tools the AI is offered (settings `ai_editing`;
        # documents::domain::editing_mode). Every service that assembles AI
        # tools reads it, so the tool list matches what this host runs.
        "AI_EDITING_MODE": ai_editing_mode(st),
        # The harness dials its preview MCP over https only outside a local
        # stack (agent_egress refuses a credential in cleartext), so it goes
        # through the edge, which routes /preview back to the harness.
        "OVERRIDE_PREVIEW_GATEWAY_URL": app + "/preview",
        # New with the 2026-11 upstream merge. Each default in code is an
        # upstream host, so each is set.
        # Agent repos live in the harness (it nests them at /agent-git). The
        # authentication service calls this address with the internal key, so
        # it is the in-network harness and never an outside host. Clone
        # addresses for agent teammates are built from it too; that feature is
        # off, and needs an edge route before it is turned on.
        "OVERRIDE_AGENT_GIT_SERVICE_URL": NET["harness"] + "/agent-git",
        # The public origin an agent teammate's SDK calls: here the edge,
        # which routes the same path prefixes upstream's gateway does.
        "OVERRIDE_API_GATEWAY_URL": app,
        # Macro Connect is off (no CONNECT_CUSTOMER_KEY), so this is never
        # dialed; unresolvable in case it ever is.
        "OVERRIDE_CONNECT_API_URL": "https://connect-api.invalid",
        # Upstream's separate ChatGPT MCP Worker, which the MCP broker would
        # mint tokens for. None is deployed here: ChatGPT connects to /mcp.
        "OVERRIDE_MCP_CHATGPT_SERVICE_URL": "https://mcp-chatgpt.invalid",
        "PIPEDREAM_ALLOWED_ORIGINS": app,
        # The egress origin runtimes outside this host are given: the
        # egress site when settings `egress_host` is set, else in-network
        # only (no outside runtime can reach it).
        "EXTERNAL_EGRESS_BASE_URL": egress_base_url(st),
        # Buckets and tables.
        "DOCUMENT_STORAGE_BUCKET": b["doc-storage"],
        "DOCX_DOCUMENT_UPLOAD_BUCKET": b["docx-upload"],
        "STATIC_STORAGE_BUCKET": b["static-file-storage"],
        "ATTACHMENT_BUCKET": b["email-attachments"],
        "UPLOAD_STAGING_BUCKET": b["bulk-upload-staging"],
        "CALL_RECORDING_BUCKET_NAME": b["call-recording"],
        "AGENT_SESSION_CHANGES_BUCKET": b["agent-session-changes"],
        "GITHUB_PULL_REQUEST_PATCH_BUCKET": b["github-pull-request-patches"],
        "BULK_UPLOAD_REQUESTS_TABLE": t["bulk-upload"],
        "CONNECTION_GATEWAY_TABLE": t["connection-gateway"],
        "STATIC_FILE_SERVICE_DYNAMODB_TABLE_NAME": t["static-file-metadata"],
        "BACKFILL_JOBS_TABLE": t["search-processing-backfill-jobs"],
        # The ai_tools SQS clients need these to enqueue (deployed: Doppler).
        "ENABLE_EMAIL_SCHEDULED_QUEUE": "true",
        "ENABLE_GMAIL_OPS_QUEUE": "true",
        "GMAIL_LABEL_WRITE_BATCHES_ENABLED": "true",
        "SLACK_IMPORT_ENABLED": "false",
        "SLACK_IMPORT_CONCURRENCY": "1",
        # Internal service-to-service auth: one shared key, as on a local stack.
        "INTERNAL_API_SECRET_KEY": Secret("internal-api-key"),
        "INTERNAL_API_KEY": Secret("internal-api-key"),
        "INTERNAL_AUTH_KEY": Secret("internal-api-key"),
        "AUTHENTICATION_SERVICE_SECRET_KEY": Secret("internal-api-key"),
        "SYNC_SERVICE_AUTH_KEY": Secret("internal-api-key"),
        "SERVICE_INTERNAL_AUTH_KEY": Secret("internal-api-key"),
        "DOCUMENT_STORAGE_SERVICE_AUTH_KEY": Secret("internal-api-key"),
        "DSS_INTERNAL_AUTH_KEY": Secret("internal-api-key"),
        "DOCUMENT_PERMISSION_JWT": Secret("document-permission-jwt"),
        "DOCUMENT_PERMISSIONS_SECRET": Secret("document-permission-jwt"),
        "INTERNAL_CALL_SECRET": Secret("internal-call-secret"),
        "URL_SIGNING_HMAC": Secret("url-signing-hmac"),
        # FusionAuth and JWT validation (crates/macro_auth).
        "BASE_URL": app + "/auth",
        "FUSIONAUTH_BASE_URL": NET["fusionauth"],
        # Browser-facing FusionAuth origin for OAuth redirects (Caddyfile
        # auth site); API calls stay on FUSIONAUTH_BASE_URL.
        "FUSIONAUTH_PUBLIC_URL": st["fusionauth_public_origin"],
        "FUSIONAUTH_CLIENT_ID": fa["application_id"],
        "FUSIONAUTH_OAUTH_REDIRECT_URI": app + "/auth/oauth/redirect",
        "FUSIONAUTH_API_KEY_SECRET_KEY": Secret("fusionauth-api-key"),
        "FUSIONAUTH_API_KEY": Secret("fusionauth-api-key"),
        "FUSIONAUTH_CLIENT_SECRET_KEY": Secret("fusionauth-client-secret"),
        "FUSIONAUTH_IDENTITY_PROVIDER_ID": fa["google_gmail_idp_id"],
        "GITHUB_IDP_ID": fa["github_idp_id"],
        "AUDIENCE": fa["application_id"],
        "ISSUER": fa["issuer"],
        "JWT_SECRET_KEY": Secret("jwt-signing-secret"),
        "MACRO_API_TOKEN_ISSUER": st["macro_api_token_issuer"],
        "MACRO_API_TOKEN_PUBLIC_KEY": Secret("macro-api-token-public-key"),
        "MACRO_API_TOKEN_PRIVATE_SECRET_KEY": Secret("macro-api-token-private-key"),
        "MACRO_API_TOKEN_EXPIRY_SECONDS": "3600",
        "ACCOUNT_LINK_STATE_SECRET": Secret("account-link-state-secret"),
        # KMS (users' third-party credentials).
        "CURSOR_API_KEY_KMS_KEY_ID": kms["cursor_api_key"],
        "CODEX_OAUTH_KMS_KEY_ID": kms["codex_oauth"],
        "MCP_OAUTH_KMS_KEY_ID": kms["mcp_oauth"],
        "MICROSOFT_TOKEN_KMS_KEY_ID": kms["microsoft_token"],
        "MCP_CREDENTIALS_KEY_SECRET_NAME": Secret("mcp-credentials-key"),
        # CloudFront-signed reads (see docs/amalgament-self-host.md).
        "DOCUMENT_STORAGE_SERVICE_CLOUDFRONT_DISTRIBUTION_URL": cf["documents_url"],
        "DOCUMENT_STORAGE_SERVICE_CLOUDFRONT_SIGNER_PUBLIC_KEY_ID": cf["public_key_id"],
        "DOCUMENT_STORAGE_SERVICE_CLOUDFRONT_SIGNER_PRIVATE_KEY": Secret("cloudfront-signer-private-key"),
        "DOCUMENT_STORAGE_SERVICE_CLOUDFRONT_SIGNER_PRIVATE_KEY_SECRET_NAME": Secret("cloudfront-signer-private-key"),
        "EMAIL_SERVICE_CLOUDFRONT_DISTRIBUTION_URL": cf["email_attachments_url"],
        "EMAIL_SERVICE_CLOUDFRONT_SIGNER_PUBLIC_KEY_ID": cf["public_key_id"],
        "EMAIL_SERVICE_CLOUDFRONT_SIGNER_PRIVATE_KEY": Secret("cloudfront-signer-private-key"),
        # Mail: SES with the instance role (no SMTP_HOST).
        "SENDER_BASE_ADDRESS": st["sender_base_address"],
        # AI billing pricing (crates/ai_billing; published plan table).
        "AI_USAGE_FREE_INCLUDED_ALLOWANCE_CENTS": "500",
        "AI_USAGE_INCLUDED_ALLOWANCE_CENTS": "1500",
        "AI_USAGE_MAX_INCLUDED_ALLOWANCE_CENTS": "15000",
        "AI_USAGE_OVERAGE_MARKUP_PERCENT": "25",
        # Every AI feature is admitted and counted, background ones included
        # (memory profile, call summaries, chat titles, Auto mode, projections,
        # dictation, duplicate checks): an organization with no platform
        # credits gets no AI at all, and one with credits is charged for all
        # of it (owner decision, 2026-11-07). `true` would leave background AI
        # free on our keys; `false` admits unlimited AI on our keys. Settlement
        # (ENABLE_AI_USAGE_BILLING) stays off: the platform ledger charges.
        "ENABLE_AI_USAGE_ENFORCEMENT": "every_feature",
        # Memory (crates/memory): upstream's nightly refresh only. It stays
        # off here until MACRO_MEMORY_GENERATION is set to on.
        # Agent harness: no local containers in prod; Daytona unarmed until a key exists.
        "HARNESS_BOT_ID": "00000000-0000-0000-0000-00000000a9e7",
        "DAYTONA_SNAPSHOT": "macro-agent-harness",
        "DEV_DANGEROUS_LOCAL_CONTAINERS": "false",
        # Agent app previews run agent-written code, so their domain must not
        # share a parent with the app or the platform (agent_preview validates
        # this). Previews are off until a separate registrable domain exists;
        # the settings name an .invalid domain meanwhile.
        "PREVIEW_DOMAIN": st["preview_domain"],
        "PREVIEW_SSH_HOST": st["preview_domain"],
        "PREVIEW_SSH_HOST_KEY": Secret("preview-ssh-host-key"),
        "ENABLE_NON_USER_OWNERS": "false",
        # Third-party integrations: ids are settings, secrets are operator TODOs.
        # App connections, imports and the AI's app tools go through Composio
        # (owner decision, 2026-11-05); the Pipedream values stay as
        # placeholders because the harness egress config still requires them.
        # Mail and calendar connect through the same Composio project
        # (docs/amalgament-composio-mail.md): email_service,
        # email_pubsub_workers and calendar_service read this name too
        # (provider_transport::install_composio_from_env, composio_mail), so
        # the scan hands it to them as it does to the agent harness.
        "CONNECTIONS_PROVIDER": "composio",
        "COMPOSIO_API_KEY_SECRET_NAME": Secret("composio-api-key"),
        "PIPEDREAM_CLIENT_ID": st["third_party"]["pipedream_client_id"],
        "PIPEDREAM_PROJECT_ID": st["third_party"]["pipedream_project_id"],
        "PIPEDREAM_ENVIRONMENT": "production",
        "PIPEDREAM_API_URL": "https://api.pipedream.com",
        "PIPEDREAM_MCP_URL": "https://remote.mcp.pipedream.net",
        "PIPEDREAM_CLIENT_SECRET": Secret("pipedream-client-secret"),
        "PIPEDREAM_WEBHOOK_SECRET": Secret("pipedream-webhook-secret"),
        "PIPEDREAM_WEBHOOK_URI": Secret("pipedream-webhook-uri"),
        "GOOGLE_CLIENT_ID": st["third_party"]["google_client_id"],
        "GOOGLE_CLIENT_SECRET_KEY": Secret("google-client-secret"),
        "GMAIL_CLIENT_ID": st["third_party"]["google_client_id"],
        "GMAIL_CLIENT_SECRET": Secret("google-client-secret"),
        "GMAIL_GCP_QUEUE": st["third_party"]["gmail_gcp_queue"],
        "GITHUB_CLIENT_ID": st["third_party"]["github_client_id"],
        "GITHUB_CLIENT_SECRET": Secret("github-client-secret"),
        "STRIPE_SECRET_KEY": Secret("stripe-secret-key"),
        # Billing lives on the platform: signup creates no Stripe customer,
        # and the Stripe checkout, portal and plan-change routes are not
        # mounted, so nothing here can start a charge on this key.
        "STRIPE_ENABLED": "false",
        "STRIPE_WEBHOOK_SECRET_KEY": Secret("stripe-webhook-secret"),
        "STRIPE_PRICE_ID": st["third_party"]["stripe_price_id"],
        "ANTHROPIC_API_KEY": Secret("anthropic-api-key"),
        "OPENAI_API_KEY": Secret("openai-api-key"),
        # Release 0df750fa's document_storage_service still refuses to start
        # without a non-empty key; later builds need one only when duplicate
        # detection is on. Detection is off here, so Cohere is never called.
        # Remove after the next release build.
        "COHERE_API_KEY": "unused-duplicate-detection-off",
        "SLACK_MCP_CLIENT_ID": st["third_party"]["slack_mcp_client_id"],
        "SLACK_MCP_CLIENT_SECRET": Secret("slack-mcp-client-secret"),
        "GITHUB_SYNC_APP_URL": st["third_party"]["github_sync_app_url"],
        "GITHUB_SYNC_APP_CLIENT_ID": st["third_party"]["github_sync_app_client_id"],
        "GITHUB_SYNC_APP_CLIENT_SECRET": Secret("github-sync-app-client-secret"),
        "GITHUB_SYNC_APP_PEM_SECRET_KEY": Secret("github-sync-app-pem"),
        "GITHUB_INSTALLATION_STATE_SECRET": Secret("github-installation-state-secret"),
        "GITHUB_WEBHOOK_SECRET_KEY": Secret("github-webhook-secret"),
        # LiveKit is off: the settings name an .invalid host (checked in
        # off_switch_failures). The harness now needs the key and secret to
        # start; both are placeholders, and its speech routes are not served
        # while AI runs on prepaid credits.
        "LIVEKIT_SERVER_URL": st["third_party"]["livekit_server_url"],
        "LIVEKIT_API_KEY": st["third_party"]["livekit_api_key"],
        "LIVEKIT_API_SECRET": Secret("livekit-api-secret"),
        "CAL_WEBHOOK_SECRET_KEY": Secret("cal-webhook-secret"),
        "CAL_EVENT_TYPE_CONTENT_NAMES_KEY": Secret("cal-event-type-content-names"),
        "META_PIXEL_ID": st["third_party"]["meta_pixel_id"],
        "META_ACCESS_TOKEN": Secret("meta-access-token"),
        # Kafka is self-hosted on the private compose network, not MSK.
        "KAFKA_AUTH": "plaintext",
        # Calendar search is off by default in code, for environments whose
        # calendar index does not exist yet. Here setup-host.sh creates every
        # index before the services start, so the indexer writes calendar
        # events (search_processing_service) and search reads them
        # (document_storage_service). Off, both silently skip them.
        "CALENDAR_SEARCH_ENABLED": "true",
        # The macro MCP upstream is the harness itself on that network.
        "MACRO_MCP_ALLOW_HTTP": "on",
    }
    for qtype, var, form in bindings:
        name = queues.get(qtype, "")
        if not name:
            raise SystemExit(f"no prod queue name for {qtype} (bound to {var} in resources.rs)")
        v[var] = sqs + name if form == "Url" else name
    # The doc-storage upload events reach the finalizer through SNS (provision-aws.sh).
    v["DOCUMENT_UPLOAD_FINALIZER_QUEUE_URL"] = sqs + queues["DocumentUploadFinalizerQueue"]
    return v


# Per-service additions on top of the shared map.
# Vars a service's scan finds through a dependency but the service never
# uses, withheld so it holds no credential it cannot need. The URL-fetching
# services are off the stores network (compose.yml) and have no store code.
WITHHELD: dict[str, set[str]] = {
    "image_proxy_service": {"REDIS_URI", "REDIS_HOST", "DOCUMENT_STORAGE_SERVICE_REDIS_URI", "LAST_ONLINE_REDIS_URI"},
    "unfurl_service": {"REDIS_URI", "REDIS_HOST", "DOCUMENT_STORAGE_SERVICE_REDIS_URI", "LAST_ONLINE_REDIS_URI"},
}


def vercel_ai_gateway(st: dict) -> bool:
    """Whether Claude and the allowlisted models go through Vercel AI Gateway.

    Owner decision 2026-11-14 (owner): switch inference to Vercel AI Gateway
    (no token markup; zero data retention asked per request, which has no
    surcharge). Off until settings.json says `"anthropic_via": "vercel"`.
    """
    via = st.get("anthropic_via", "")
    if via not in ("", "vercel"):
        raise SystemExit(f'settings anthropic_via must be "vercel" or absent, not {via!r}')
    return via == "vercel"


CLOUDFLARE_KEYS = ("account_id",)


def cloudflare_settings(st: dict) -> dict:
    """The optional settings `cloudflare` block, checked.

    `account_id` is the Cloudflare account whose Workers AI answers the
    harness's Jev decisions (Clef Flash). Set, the harness also gets the
    Workers AI token (Secrets Manager cloudflare-workers-ai-token). Absent,
    nothing is written and Jev-backed features stay off.
    """
    block = st.get("cloudflare")
    if block is None:
        return {}
    if not isinstance(block, dict):
        raise ValueError("cloudflare must be an object")
    unknown = sorted(k for k in block if k not in CLOUDFLARE_KEYS and not k.startswith("_"))
    if unknown:
        raise ValueError(f"cloudflare has unknown keys {unknown}; known: {list(CLOUDFLARE_KEYS)}")
    account_id = block.get("account_id", "")
    if not isinstance(account_id, str) or (account_id and not re.fullmatch(r"[0-9a-f]{32}", account_id)):
        raise ValueError("cloudflare.account_id must be the 32-character hex Cloudflare account id")
    return {"account_id": account_id} if account_id else {}


MICROSOFT_KEYS = ("client_id", "tenant_id", "outlook_connections", "outlook_sync", "outlook_writes", "outlook_push")
GUID = re.compile(r"[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}")
# Entra's shared endpoints; anything else must be one directory's id.
MICROSOFT_SHARED_TENANTS = ("common", "organizations", "consumers")


def microsoft_settings(st: dict) -> dict:
    """The optional settings `microsoft` block, checked.

    Outlook mail and calendar connect through our own Entra app (owner
    decision 2026-11-12). Absent, nothing Microsoft is written beyond the
    token KMS key, as before. `client_id` hands the authentication service
    the app's id, tenant and client secret (Secrets Manager
    microsoft-client-secret); it wants all three or none
    (config.rs resolve_microsoft_credentials). The three switches default
    off: `outlook_connections` admits new mailboxes, `outlook_sync` runs the
    mail and calendar sync loops, `outlook_writes` lets them write.
    `outlook_push` gives the mail workers the public address of the email
    service, so they open Microsoft Graph subscriptions that call
    `<app_origin>/email/outlook/webhook/{id}`; off, mail is polled.
    """
    block = st.get("microsoft")
    if block is None:
        return {}
    if not isinstance(block, dict):
        raise ValueError("microsoft must be an object")
    unknown = sorted(k for k in block if k not in MICROSOFT_KEYS and not k.startswith("_"))
    if unknown:
        raise ValueError(f"microsoft has unknown keys {unknown}; known: {list(MICROSOFT_KEYS)}")
    client_id = block.get("client_id", "")
    if not isinstance(client_id, str) or (client_id and not GUID.fullmatch(client_id)):
        raise ValueError("microsoft.client_id must be the Entra application (client) id, a GUID")
    tenant_id = block.get("tenant_id", "common")
    if not isinstance(tenant_id, str) or not (tenant_id in MICROSOFT_SHARED_TENANTS or GUID.fullmatch(tenant_id)):
        raise ValueError(
            f"microsoft.tenant_id must be one of {list(MICROSOFT_SHARED_TENANTS)} or a directory (tenant) GUID")
    out = {"client_id": client_id, "tenant_id": tenant_id}
    for key in ("outlook_connections", "outlook_sync", "outlook_writes", "outlook_push"):
        value = block.get(key, False)
        if not isinstance(value, bool):
            raise ValueError(f"microsoft.{key} must be true or false")
        out[key] = value
    if out["outlook_connections"] and not client_id:
        raise ValueError("microsoft.client_id is required when microsoft.outlook_connections is true")
    if out["outlook_push"] and not str(st.get("app_origin", "")).startswith("https://"):
        raise ValueError("microsoft.outlook_push needs an https app_origin: Microsoft calls it")
    return out


PUBLISHED_APPS_KEYS = ("enabled", "email_from", "deployment", "account_id", "zone_id", "routes_namespace_id",
                       "turnstile_site_key", "cname_target", "protected_suffixes")
HEX32 = re.compile(r"[0-9a-f]{32}")
HOSTNAME = re.compile(r"(?=.{1,253}$)([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,63}")
TURNSTILE_SITE_KEY = re.compile(r"0x[0-9A-Za-z_-]{8,64}")
DEPLOYMENT_TAG = re.compile(r"[a-z0-9._-]{1,64}")


def published_apps_settings(st: dict) -> dict:
    """The optional settings `published_apps` block, checked.

    App publishing (crates/app_publishing) and the business hostnames it is
    served on (crates/customer_domains). Absent or `enabled` false, nothing
    is written and both stay off: owners get "not available yet" and every
    link answers "not published". `enabled` true needs every other key, and
    the two secrets published-apps-bridge-secret and
    customer-domains-cloudflare-token. `email_from` sends invite sign-in
    codes through SES with the instance role, whose Mail grant covers only
    the `sender_base_address` identity, so it must be an address there.
    `protected_suffixes` are hostnames no business may connect; the app
    origin's host must fall under one.
    """
    block = st.get("published_apps")
    if block is None:
        return {}
    if not isinstance(block, dict):
        raise ValueError("published_apps must be an object")
    unknown = sorted(k for k in block if k not in PUBLISHED_APPS_KEYS and not k.startswith("_"))
    if unknown:
        raise ValueError(f"published_apps has unknown keys {unknown}; known: {list(PUBLISHED_APPS_KEYS)}")
    enabled = block.get("enabled", False)
    if not isinstance(enabled, bool):
        raise ValueError("published_apps.enabled must be true or false")
    if not enabled:
        return {}
    for key in PUBLISHED_APPS_KEYS[1:]:
        if key not in block:
            raise ValueError(f"published_apps.{key} is required when published_apps.enabled is true")
    email_from = block["email_from"]
    if not isinstance(email_from, str) or not re.fullmatch(
            r"[a-z0-9._+-]+@" + re.escape(st["sender_base_address"]), email_from):
        raise ValueError(
            f"published_apps.email_from must be an address at {st['sender_base_address']} "
            "(the SES identity the instance role may send from)")
    deployment = block["deployment"]
    if not isinstance(deployment, str) or not DEPLOYMENT_TAG.fullmatch(deployment):
        raise ValueError("published_apps.deployment must be 1 to 64 characters of a-z, 0-9, '.', '_' or '-'")
    for key in ("account_id", "zone_id", "routes_namespace_id"):
        if not isinstance(block[key], str) or not HEX32.fullmatch(block[key]):
            raise ValueError(f"published_apps.{key} must be a 32-character lowercase hex Cloudflare id")
    site_key = block["turnstile_site_key"]
    if not isinstance(site_key, str) or not TURNSTILE_SITE_KEY.fullmatch(site_key):
        raise ValueError("published_apps.turnstile_site_key must be a Turnstile site key (0x...)")
    cname_target = block["cname_target"]
    if not isinstance(cname_target, str) or not HOSTNAME.fullmatch(cname_target):
        raise ValueError("published_apps.cname_target must be a lowercase hostname")
    suffixes = block["protected_suffixes"]
    if (not isinstance(suffixes, list) or not suffixes
            or not all(isinstance(x, str) and HOSTNAME.fullmatch(x) for x in suffixes)):
        raise ValueError("published_apps.protected_suffixes must be a non-empty list of lowercase hostnames")
    origin_host = urllib.parse.urlparse(st.get("app_origin", "")).hostname or ""
    if not any(origin_host == x or origin_host.endswith("." + x) for x in suffixes):
        raise ValueError(f"published_apps.protected_suffixes must cover the app origin's host {origin_host!r}")
    return {
        "email_from": email_from,
        "deployment": deployment,
        "account_id": block["account_id"],
        "zone_id": block["zone_id"],
        "routes_namespace_id": block["routes_namespace_id"],
        "turnstile_site_key": site_key,
        "cname_target": cname_target,
        "protected_suffixes": ",".join(suffixes),
    }


# Every variable the block writes; none may appear while it is off.
PUBLISHED_APPS_PREFIXES = ("PUBLISHED_APPS_", "CUSTOMER_DOMAINS_")

SITE_CAPTURE_KEYS = ("enabled", "account_id")


def site_capture_settings(st: dict) -> dict:
    """The optional settings `site_capture` block, checked.

    Capturing the person's own site in a real browser (crates/site_capture:
    CaptureSite, ComparePage), on Cloudflare Browser Run. Absent or `enabled`
    false, nothing is written and the tools answer that capturing is not
    available. `enabled` true needs `account_id` (the Cloudflare account
    whose Browser Run is used) and the secret browser-run-api-token, a token
    with only Account > Browser Rendering > Edit on that account.
    """
    block = st.get("site_capture")
    if block is None:
        return {}
    if not isinstance(block, dict):
        raise ValueError("site_capture must be an object")
    unknown = sorted(k for k in block if k not in SITE_CAPTURE_KEYS and not k.startswith("_"))
    if unknown:
        raise ValueError(f"site_capture has unknown keys {unknown}; known: {list(SITE_CAPTURE_KEYS)}")
    enabled = block.get("enabled", False)
    if not isinstance(enabled, bool):
        raise ValueError("site_capture.enabled must be true or false")
    if not enabled:
        return {}
    account_id = block.get("account_id")
    if not isinstance(account_id, str) or not HEX32.fullmatch(account_id):
        raise ValueError("site_capture.account_id must be a 32-character lowercase hex Cloudflare id")
    return {"account_id": account_id}


CUSTOM_CONNECTIONS_KEYS = ("for_all",)


def custom_connections_settings(st: dict) -> dict:
    """The optional settings `custom_connections` block, checked.

    `for_all` true lets every member make custom connections and lets every
    member's AI create and use them (CUSTOM_CONNECTIONS_FOR_ALL in the
    harness; owner decision, 2026-11-28). Off or absent, only owners
    and admins make them. It needs `kms.custom_connections`: without the key
    the harness seals and opens no login, so the switch would do nothing.
    """
    block = st.get("custom_connections")
    if block is None:
        return {}
    if not isinstance(block, dict):
        raise ValueError("custom_connections must be an object")
    unknown = sorted(k for k in block if k not in CUSTOM_CONNECTIONS_KEYS and not k.startswith("_"))
    if unknown:
        raise ValueError(f"custom_connections has unknown keys {unknown}; known: {list(CUSTOM_CONNECTIONS_KEYS)}")
    for_all = block.get("for_all", False)
    if not isinstance(for_all, bool):
        raise ValueError("custom_connections.for_all must be true or false")
    if for_all and not (st.get("kms") or {}).get("custom_connections"):
        raise ValueError("custom_connections.for_all needs kms.custom_connections (the key logins are sealed under)")
    return {"for_all": for_all}


# Services whose email tools or workers put unsubscribe links in customer
# email (ai_tools::unsubscribe_public_base): each needs the public https
# base, or those sends are refused.
UNSUBSCRIBE_LINK_SERVICES = ("agent_harness_service", "document_storage_service")


def unsubscribe_public_base(st: dict) -> str:
    """The base unsubscribe links are served below: the app origin's
    /agent-harness route."""
    return st["app_origin"].rstrip("/") + "/agent-harness"


def expected_switches(st: dict) -> dict[str, dict[str, str]]:
    """The switch values settings ask for, by service.

    The one place these are decided: generation writes them, and
    `check-switches` (setup-host.sh, after render) fails the install when a
    rendered env file lacks one, so a switch set in settings is never lost
    to a re-render and never set by hand.
    """
    out: dict[str, dict[str, str]] = {}
    if custom_connections_settings(st).get("for_all"):
        out.setdefault("agent_harness_service", {})["CUSTOM_CONNECTIONS_FOR_ALL"] = "true"
    return out


def switch_check_failures(st: dict, rendered: dict[str, dict[str, str]]) -> list[str]:
    """Each expected switch a rendered env file lacks or holds otherwise.

    `rendered` maps a service to its rendered variables. Only switch names
    and their expected (non-secret) values are reported, never a value read
    from a file.
    """
    out = []
    for svc, wanted in sorted(expected_switches(st).items()):
        env = rendered.get(svc)
        if env is None:
            out.append(f"{svc}: no rendered env file, but settings set {', '.join(sorted(wanted))}")
            continue
        for var, value in sorted(wanted.items()):
            if env.get(var) != value:
                out.append(f"{svc}: settings ask for {var}={value}, the rendered env does not have it")
    out.extend(unsubscribe_base_failures(st, rendered))
    return out


def unsubscribe_base_failures(st: dict, rendered: dict[str, dict[str, str]]) -> list[str]:
    """Each rendered service that puts unsubscribe links in customer email
    and lacks the public https base, or holds another than the app origin's
    /agent-harness route. Without it those sends are refused."""
    out = []
    wanted = unsubscribe_public_base(st) if st.get("app_origin") else None
    for svc in UNSUBSCRIBE_LINK_SERVICES:
        if svc not in rendered:
            continue
        value = rendered[svc].get("AGENT_HARNESS_PUBLIC_URL", "")
        if not value.startswith("https://"):
            out.append(f"{svc}: AGENT_HARNESS_PUBLIC_URL must be an https address; unsubscribe links would not reach anyone")
        elif wanted is not None and value != wanted:
            out.append(f"{svc}: AGENT_HARNESS_PUBLIC_URL must be {wanted}, the edge's route to the harness")
    return out


SANDBOX_PROVIDERS = ("daytona", "agent37")
AGENT37_KEYS = ("template", "deployment", "egress_addresses", "instance_type", "region",
                "pool_running", "pool_stopped", "runner_template", "runner_idle_minutes",
                "runner_shape", "ai_runtime_default", "opencode_owners")
# The shapes a chat's opencode runner may be created at (vCPU x GB); the
# harness refuses anything else.
AGENT37_RUNNER_SHAPES = ("2x4", "1x1")
# The longest a chat's opencode runner may sit idle before it is stopped.
AGENT37_MAX_RUNNER_IDLE_MINUTES = 30
# The most warm pool members per state; the harness refuses more.
AGENT37_MAX_POOL_DEPTH = 10
AGENT37_INSTANCE_TYPES = ("default", "vm", "performance")
AGENT37_DEPLOYMENT = re.compile(r"[a-z0-9._-]{1,64}")


def agent37_egress_address(value: object) -> str:
    """One entry of sandbox.agent37.egress_addresses: a literal public IPv4
    address, as the harness checks it (types.rs EgressAddresses)."""
    if not isinstance(value, str):
        raise ValueError("sandbox.agent37.egress_addresses entries must be IPv4 address strings")
    try:
        address = ipaddress.IPv4Address(value)
    except ValueError:
        raise ValueError(
            f"sandbox.agent37.egress_addresses entry {value!r} is not a literal IPv4 address; a name "
            "would turn DNS back on inside the sandbox") from None
    # The same ranges the harness refuses (Rust's Ipv4Addr checks); Python's
    # is_private would also refuse the documentation ranges.
    private = any(address in ipaddress.IPv4Network(net) for net in ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16"))
    if (private or address.is_loopback or address.is_link_local or address.is_multicast
            or address.is_unspecified or address == ipaddress.IPv4Address("255.255.255.255")):
        raise ValueError(f"sandbox.agent37.egress_addresses entry {value!r} is not a public address")
    return str(address)


def sandbox_settings(st: dict) -> dict[str, str]:
    """The harness's sandbox provider values from the optional `sandbox` block.

    Absent, the harness runs on Daytona as before (`SANDBOX_PROVIDER=daytona`,
    the same as the code's default with local containers off) and no agent37
    value is written. `local` is not offered: it needs local Docker, which a
    deployed host never enables. agent37 is used only when `provider` says so,
    and then it needs a `sandbox.agent37` block with a template, a deployment
    tag and `egress_addresses`: the egress host's public IPv4 addresses, never
    a name. Each address must serve egress alone, with nothing else
    listening, because an address on agent37's allow list opens every port on
    it. The key is Secrets Manager agent37-api-key.
    """
    block = st.get("sandbox")
    if block is None:
        block = {}
    if not isinstance(block, dict):
        raise ValueError("sandbox must be an object")
    unknown = sorted(k for k in block if k not in ("provider", "agent37") and not k.startswith("_"))
    if unknown:
        raise ValueError(f"sandbox has unknown keys {unknown}; known: ['provider', 'agent37']")
    provider = block.get("provider", "daytona")
    if provider not in SANDBOX_PROVIDERS:
        raise ValueError(f"sandbox.provider must be one of {list(SANDBOX_PROVIDERS)}, not {provider!r}")
    out = {"SANDBOX_PROVIDER": provider}
    agent37 = block.get("agent37")
    if provider != "agent37":
        if agent37 is not None:
            raise ValueError('sandbox.agent37 is set but sandbox.provider is not "agent37"; remove one')
        return out
    if not isinstance(agent37, dict):
        raise ValueError('sandbox.provider "agent37" needs a sandbox.agent37 object')
    unknown = sorted(k for k in agent37 if k not in AGENT37_KEYS and not k.startswith("_"))
    if unknown:
        raise ValueError(f"sandbox.agent37 has unknown keys {unknown}; known: {list(AGENT37_KEYS)}")
    addresses = agent37.get("egress_addresses")
    if not isinstance(addresses, list) or not addresses:
        raise ValueError(
            "sandbox.agent37.egress_addresses is required: a non-empty list of the egress host's IPv4 "
            "addresses; agent37 sandboxes are never created without it")
    if len(addresses) > 100:
        raise ValueError("sandbox.agent37.egress_addresses holds more than 100 entries")
    template = agent37.get("template")
    if not isinstance(template, str) or not template.strip():
        raise ValueError("sandbox.agent37.template is required: the registered template, such as name@3")
    deployment = agent37.get("deployment")
    if not isinstance(deployment, str) or not AGENT37_DEPLOYMENT.fullmatch(deployment):
        raise ValueError("sandbox.agent37.deployment must be 1 to 64 characters of a-z, 0-9, '.', '_' or '-'")
    instance_type = agent37.get("instance_type", "vm")
    if instance_type not in AGENT37_INSTANCE_TYPES:
        raise ValueError(f"sandbox.agent37.instance_type must be one of {list(AGENT37_INSTANCE_TYPES)}")
    region = agent37.get("region", "us")
    if not isinstance(region, str) or not region:
        raise ValueError("sandbox.agent37.region must be a region name")
    # The warm pool: ready instances kept running or stopped for new coder
    # sessions, platform cost, never billed to a customer. Both 0 is off.
    pool = {}
    for key in ("pool_running", "pool_stopped"):
        depth = agent37.get(key, 0)
        if isinstance(depth, bool) or not isinstance(depth, int) or not 0 <= depth <= AGENT37_MAX_POOL_DEPTH:
            raise ValueError(f"sandbox.agent37.{key} must be a whole number from 0 to {AGENT37_MAX_POOL_DEPTH}")
        pool[f"AGENT37_{key.upper()}"] = str(depth)
    # The opencode runner for chats on the `ai-runtime` flag's opencode arm:
    # its template turns the runtime on (absent, every chat runs in process),
    # and its idle minutes stop a runner nobody has used, ending its billed
    # time (default 10).
    runner = {}
    runner_template = agent37.get("runner_template")
    if runner_template is not None:
        if not isinstance(runner_template, str) or not runner_template.strip():
            raise ValueError("sandbox.agent37.runner_template must be a registered template, such as name@1")
        runner["AGENT37_RUNNER_TEMPLATE"] = runner_template.strip()
    idle = agent37.get("runner_idle_minutes")
    if idle is not None:
        if isinstance(idle, bool) or not isinstance(idle, int) or not 1 <= idle <= AGENT37_MAX_RUNNER_IDLE_MINUTES:
            raise ValueError(
                f"sandbox.agent37.runner_idle_minutes must be a whole number from 1 to {AGENT37_MAX_RUNNER_IDLE_MINUTES}")
        runner["AGENT37_RUNNER_IDLE_MINUTES"] = str(idle)
    shape = agent37.get("runner_shape")
    if shape is not None:
        if shape not in AGENT37_RUNNER_SHAPES:
            raise ValueError(f"sandbox.agent37.runner_shape must be one of {list(AGENT37_RUNNER_SHAPES)}")
        runner["AGENT37_RUNNER_SHAPE"] = shape
    # Who runs on the runner (no PostHog flag key here): every chat when the
    # default is opencode, else the listed owners (Macro user ids). With a
    # runner template and no default named, every chat runs on opencode
    # (owner decision, 2026-11-25: direct tools in the runner for every chat);
    # `inmem` stays a value to fall back to.
    runtime_default = agent37.get("ai_runtime_default")
    if runtime_default is None and "AGENT37_RUNNER_TEMPLATE" in runner:
        runtime_default = "opencode"
    owners = agent37.get("opencode_owners")
    if (runtime_default is not None or owners is not None) and "AGENT37_RUNNER_TEMPLATE" not in runner:
        raise ValueError("sandbox.agent37.ai_runtime_default and opencode_owners need runner_template")
    if runtime_default is not None:
        if runtime_default not in ("inmem", "opencode"):
            raise ValueError("sandbox.agent37.ai_runtime_default must be inmem or opencode")
        runner["AI_RUNTIME_DEFAULT"] = runtime_default
    if owners is not None:
        if not isinstance(owners, list) or not all(
                isinstance(o, str) and o.startswith("macro|") and "," not in o for o in owners):
            raise ValueError("sandbox.agent37.opencode_owners must be a list of Macro user ids (macro|<email>)")
        if owners:
            runner["AI_RUNTIME_OPENCODE_OWNERS"] = ",".join(o.strip() for o in owners)
    out.update({
        "AGENT37_TEMPLATE": template.strip(),
        "AGENT37_DEPLOYMENT": deployment,
        "AGENT37_EGRESS_ADDRESSES": ",".join(agent37_egress_address(value) for value in addresses),
        "AGENT37_INSTANCE_TYPE": instance_type,
        "AGENT37_REGION": region,
        **pool,
        **runner,
    })
    return out


def calendar_switches(st: dict) -> dict[str, bool]:
    """The two optional top-level calendar switches, checked; both default off.

    `calendar_sync_enabled` is the calendar service's master switch: the sync
    scheduler, the calendar outbox, backfills, the Outlook calendar loops and
    the scheduling routes all wait on it. `calendar_scope_enabled` lets the
    authentication service ask for calendar permission on its own Google and
    Microsoft consent pages; off, a calendar request gets the mail consent.
    """
    out = {}
    for key in ("calendar_sync_enabled", "calendar_scope_enabled"):
        value = st.get(key, False)
        if not isinstance(value, bool):
            raise ValueError(f"{key} must be true or false")
        out[key] = value
    return out


def setting(st: dict, path: str) -> object:
    """A settings value by dotted path (`microsoft.client_id`); None when absent."""
    cur: object = st
    for part in path.split("."):
        if not isinstance(cur, dict):
            return None
        cur = cur.get(part)
    return cur


def posthog_server_analytics(st: dict) -> bool:
    """Whether the harness sends server events to PostHog (default on)."""
    value = st.get("posthog_server_analytics", True)
    if not isinstance(value, bool):
        raise ValueError("posthog_server_analytics must be true or false")
    return value


def service_overrides(st: dict) -> dict[str, dict[str, object]]:
    workers_enabled = st.get("workers_enabled", False)
    if not isinstance(workers_enabled, bool):
        raise ValueError("workers_enabled must be true or false")
    # TestApp: the AI runs the apps it builds in the app_test_runner
    # container (owner decision, 2026-11-25). On unless settings say
    # `"app_test_runs": false`; off, TestApp says test runs are not available.
    app_test_runs = st.get("app_test_runs", True)
    if not isinstance(app_test_runs, bool):
        raise ValueError("app_test_runs must be true or false")
    # Sandboxed coding agents' model calls through the egress
    # (/model/v1/messages), metered and charged to the session owner. Only
    # through the Vercel gateway: the route needs AI_GATEWAY_API_KEY.
    sandbox_model_proxy = st.get("sandbox_model_proxy_enabled", False)
    if not isinstance(sandbox_model_proxy, bool):
        raise ValueError("sandbox_model_proxy_enabled must be true or false")
    if sandbox_model_proxy and not vercel_ai_gateway(st):
        raise ValueError('sandbox_model_proxy_enabled needs settings anthropic_via "vercel"')
    code_projects_enabled = st.get("code_projects_enabled", False)
    code_projects_namespace = st.get("code_projects_namespace", "")
    if code_projects_enabled and not code_projects_namespace:
        raise ValueError("code_projects_namespace is required when code projects are enabled")
    code_projects_account_id = st.get("code_projects_account_id", "")
    if code_projects_enabled and not re.fullmatch(r"[0-9a-f]{32}", code_projects_account_id):
        raise ValueError(
            "code_projects_account_id must be the 32-character hex Cloudflare account id "
            "when code projects are enabled")
    # The worker joins documents on the sync service over a websocket: the
    # deployed sync worker when settings name one, else the host's container.
    sync_ws = re.sub(r"^http", "ws", st.get("sync_service_url") or NET["sync"])
    overrides: dict[str, dict[str, object]] = {
        "lexical_service": {"PORT": "8096", "SYNC_SERVICE_URL": st.get("sync_service_url") or NET["sync"]},
        # Required at startup, for flag reads only; see POSTHOG_PLACEHOLDER_KEY.
        "document_storage_service": {
            "POSTHOG_API_KEY": POSTHOG_PLACEHOLDER_KEY,
            "POSTHOG_HOST": POSTHOG_INERT_HOST,
        },
        "ai_editing_worker": {
            # Only "on" serves the worker's model routes (POST /edit, the
            # canvas edit action and POST /spreadsheet/instructions);
            # services/ai-editing-worker/src/llm-routes.ts.
            "AI_EDITING_LLM_ROUTES": "on" if ai_editing_mode(st) == "full" else "off",
            "SYNC_WS_BASE": sync_ws,
        },
        "agent_harness_service": {
            # In-app turns load the owner's skills and carry the workspace
            # map. The harness has no PostHog key (KEPT_OFF), so without
            # these every flag reads as off; on, both run for everyone.
            "AI_SKILL_ROUTING": "on",
            "AI_WORKSPACE_MAP": "on",
            # Agent teammates' bare repos (agent_git.rs). The feature is off,
            # but the harness refuses to start unless the directory exists
            # (the agent_git_repos volume in compose.yml) and the two limits
            # are set; these are upstream's own local values.
            "REPO_STORAGE_ROOT": "/var/lib/amalgament/agent-git",
            "MAX_REPO_SIZE_BYTES": "524288000",
            "PUSHES_PER_MINUTE": "30",
            # Served at /.well-known/openai-apps-challenge for the ChatGPT
            # Apps Directory. Not a credential, and not reachable here: the
            # edge answers 404 for that path. A real token needs a setting
            # and an edge route.
            "OPENAI_DOMAIN_VERIFICATION_TOKEN": "not-configured",
            # Workers run only in the harness, and only when settings.json says
            # `"workers_enabled": true` (the base value above stays "false").
            "WORKERS_ENABLED": "true" if workers_enabled else "false",
            "CODE_PROJECTS_ENABLED": "true" if code_projects_enabled else "false",
            # Only the harness mounts the runner's socket.
            "APP_TEST_RUNS_ENABLED": "true" if app_test_runs else "false",
            # Sandboxed coding agents' model calls through the egress
            # (/model/v1/messages, metered and charged to the session owner).
            # Off unless settings say `"sandbox_model_proxy_enabled": true`;
            # off, the route answers 404.
            "SANDBOX_MODEL_PROXY_ENABLED": "true" if sandbox_model_proxy else "false",
            "CODE_PROJECTS_NAMESPACE": code_projects_namespace,
            "CODE_PROJECTS_CACHE_DIR": "/var/lib/amalgament/code-cache",
            # The account id and the token exist only while the feature is on.
            **({"CODE_PROJECTS_ACCOUNT_ID": code_projects_account_id,
                "CF_ARTIFACTS_TOKEN": Secret("cf-artifacts-token")}
               if code_projects_enabled else {}),
        },
    }
    if vercel_ai_gateway(st):
        # Only the harness installs the gateway allowlist (model_catalog.rs);
        # in a service without it every gateway call is refused, so the
        # others keep calling Anthropic directly until they install it too.
        # The key is Secrets Manager amalgament/prod/ai-gateway-api-key.
        overrides["agent_harness_service"].update({
            "ANTHROPIC_VIA_VERCEL": "1",
            "AI_GATEWAY_API_KEY": Secret("ai-gateway-api-key"),
        })
    cloudflare_account_id = cloudflare_settings(st).get("account_id")
    if cloudflare_account_id:
        # Every Jev decision in the harness (memory privacy review, skills and
        # documentation selection, Auto model and mode choice, retitle checks,
        # routine conditions, trigger classification) runs on Workers AI's
        # Clef Flash with these two (owner decision, 2026-11-20;
        # SystemOneJev::shared). The same pair turns on Clairic field
        # extraction. The token is Secrets Manager
        # amalgament/prod/cloudflare-workers-ai-token.
        overrides["agent_harness_service"].update({
            "CLOUDFLARE_ACCOUNT_ID": cloudflare_account_id,
            "CLOUDFLARE_API_TOKEN": Secret("cloudflare-workers-ai-token"),
        })
    # Custom connection logins are sealed under this key (a KMS envelope per
    # login). Only the harness reads it, and it is left out entirely when the
    # setting is unset, so the harness stores and opens no login (fails closed).
    custom_connections_key = (st.get("kms") or {}).get("custom_connections")
    if custom_connections_key:
        overrides.setdefault("agent_harness_service", {})["CUSTOM_CONNECTIONS_KMS_KEY_ID"] = custom_connections_key
    # Switches settings decide (custom connections for every member, today);
    # check-switches holds an install to them after render.
    for svc, switches in expected_switches(st).items():
        overrides.setdefault(svc, {}).update(switches)
    microsoft = microsoft_settings(st)
    if microsoft.get("client_id"):
        # Only the authentication service holds the app's credentials; the
        # mail and calendar services ask it for tokens over the internal routes.
        overrides.setdefault("authentication-service", {}).update({
            "MICROSOFT_CLIENT_ID": microsoft["client_id"],
            "MICROSOFT_TENANT_ID": microsoft["tenant_id"],
            "MICROSOFT_CLIENT_SECRET": Secret("microsoft-client-secret"),
        })
    # Each switch is written only when on, to the services whose config reads
    # it; off or absent, the code's default (false) stands.
    for key, var, services in (
        ("outlook_connections", "OUTLOOK_CONNECTIONS_ENABLED",
         ("authentication-service", "email_service", "email_pubsub_workers")),
        ("outlook_sync", "OUTLOOK_SYNC_ENABLED", ("email_service", "email_pubsub_workers", "calendar_service")),
        ("outlook_writes", "OUTLOOK_WRITES_ENABLED", ("email_service", "email_pubsub_workers", "calendar_service")),
    ):
        if microsoft.get(key):
            for svc in services:
                overrides.setdefault(svc, {})[var] = "true"
    if microsoft.get("outlook_push"):
        # The Graph watch loop runs in the mail workers and builds its
        # callback from this address; it skips itself unless it is https
        # (crates/email/src/domain/mailbox/watches.rs). Nothing else in that
        # binary reads it, and every other service keeps the in-network URL.
        overrides.setdefault("email_pubsub_workers", {})["OVERRIDE_EMAIL_SERVICE_URL"] = (
            st["app_origin"].rstrip("/") + "/email")
    published = published_apps_settings(st)
    if published:
        # Business hostnames: document storage serves /domains and runs the
        # two-minute check; the harness's AI tools connect and check them too.
        domains = {
            "CUSTOMER_DOMAINS_CLOUDFLARE_TOKEN": Secret("customer-domains-cloudflare-token"),
            "CUSTOMER_DOMAINS_ACCOUNT_ID": published["account_id"],
            "CUSTOMER_DOMAINS_ZONE_ID": published["zone_id"],
            "CUSTOMER_DOMAINS_ROUTES_NAMESPACE_ID": published["routes_namespace_id"],
            "CUSTOMER_DOMAINS_TURNSTILE_SITE_KEY": published["turnstile_site_key"],
            "CUSTOMER_DOMAINS_CNAME_TARGET": published["cname_target"],
            "CUSTOMER_DOMAINS_PROTECTED_SUFFIXES": published["protected_suffixes"],
            "PUBLISHED_APPS_DEPLOYMENT": published["deployment"],
        }
        # Document storage verifies the runtime's signed bridge calls and
        # sends invite codes (SES, instance role).
        overrides.setdefault("document_storage_service", {}).update({
            **domains,
            "PUBLISHED_APPS_BRIDGE_SECRET": Secret("published-apps-bridge-secret"),
            "PUBLISHED_APPS_EMAIL_FROM": published["email_from"],
        })
        overrides["agent_harness_service"].update({**domains, "PUBLISHED_APPS_ENABLED": "true"})
    capture = site_capture_settings(st)
    if capture:
        # Only the harness runs the AI tools that drive the browser.
        overrides.setdefault("agent_harness_service", {}).update({
            "BROWSER_RUN_ACCOUNT_ID": capture["account_id"],
            "BROWSER_RUN_API_TOKEN": Secret("browser-run-api-token"),
        })
    # Only the harness runs sandboxes. agent37's key goes with its values and
    # only when agent37 is selected.
    sandbox = sandbox_settings(st)
    overrides["agent_harness_service"].update(sandbox)
    if posthog_server_analytics(st):
        overrides["agent_harness_service"].update({
            "POSTHOG_CAPTURE_API_KEY": POSTHOG_CAPTURE_TOKEN,
            "POSTHOG_CAPTURE_HOST": POSTHOG_CAPTURE_HOST,
        })
    if sandbox["SANDBOX_PROVIDER"] == "agent37":
        overrides["agent_harness_service"]["AGENT37_API_KEY"] = Secret("agent37-api-key")
    calendar = calendar_switches(st)
    if calendar["calendar_sync_enabled"]:
        overrides.setdefault("calendar_service", {})["CALENDAR_SYNC_ENABLED"] = "true"
    if calendar["calendar_scope_enabled"]:
        overrides.setdefault("authentication-service", {})["CALENDAR_SCOPE_ENABLED"] = "true"
    # Event-triggered routines for every business (owner decision,
    # 2026-11-19). The harness runs them only with AMALGAMENT_OUTSIDE_ACTIONS
    # on too (Config::event_routines_active), and with no PostHog key every
    # owner has them. On by default; settings `"event_routines_enabled": false`
    # turns them off.
    event_routines = st.get("event_routines_enabled", True)
    if not isinstance(event_routines, bool):
        raise ValueError("event_routines_enabled must be true or false")
    overrides["agent_harness_service"]["EVENT_ROUTINES_ENABLED"] = "true" if event_routines else "false"
    # Prospecting's data calls go through treg, billed at cost from workspace
    # credits (crates/treg_client). Only the harness builds the prospecting
    # tools and routes; without the key they stay hidden and /prospecting
    # answers not available. Off unless settings say `"treg_enabled": true`.
    # The key is Secrets Manager amalgament/prod/treg-api-key.
    treg = st.get("treg_enabled", False)
    if not isinstance(treg, bool):
        raise ValueError("treg_enabled must be true or false")
    if treg:
        overrides["agent_harness_service"]["TREG_API_KEY"] = Secret("treg-api-key")
    return overrides


SECRETISH = re.compile(r"(SECRET|PASSWORD|TOKEN|_KEY$|_PEM|DATABASE_URL|DB_URL|HMAC|_JWT$|WEBHOOK_URI)")
NOT_SECRET = {
    "CURSOR_API_KEY_KMS_KEY_ID", "CODEX_OAUTH_KMS_KEY_ID", "MCP_OAUTH_KMS_KEY_ID", "MICROSOFT_TOKEN_KMS_KEY_ID",
    "DOCUMENT_STORAGE_SERVICE_CLOUDFRONT_SIGNER_PUBLIC_KEY_ID", "EMAIL_SERVICE_CLOUDFRONT_SIGNER_PUBLIC_KEY_ID",
    "MACRO_API_TOKEN_EXPIRY_SECONDS", "MACRO_API_TOKEN_ISSUER", "LIVEKIT_API_KEY", "POSTHOG_API_KEY",
    # The project's public capture token (see POSTHOG_CAPTURE_TOKEN).
    "POSTHOG_CAPTURE_API_KEY",
    # Turnstile's public site key; the widget's secret stays in the runtime.
    "CUSTOMER_DOMAINS_TURNSTILE_SITE_KEY",
    # A public verification string, and a placeholder here (see overrides).
    "OPENAI_DOMAIN_VERIFICATION_TOKEN",
    # Not a credential: a placeholder for release 0df750fa only (see values).
    "COHERE_API_KEY",
}


# ── Generation ──────────────────────────────────────────────────────────────
def render_value(var: str, value: object, secret_names: set[str], prefix: str) -> str:
    if isinstance(value, SecretUrl):
        return f"{SM_URL}{prefix}{value.sid}|{value.template}"
    if isinstance(value, Secret):
        name = prefix + value.sid
        # A *_SECRET_NAME variable always names the secret, even where the
        # scan cannot see the code that fetches it (ai_tools reads
        # MCP_CREDENTIALS_KEY_SECRET_NAME through a local binding). Rendering a
        # value there sends the secret to Secrets Manager as a resource name,
        # and the access-denied error then logs it.
        return name if var in secret_names or var.endswith("_SECRET_NAME") else SM_REF + name
    return str(value)


def generate(st: dict, out: pathlib.Path) -> int:
    failures: list[str] = []
    secrets = {s["name"]: s for s in json.loads(SECRETS_JSON.read_text())["secrets"]}
    prefix = st["secret_prefix"]
    queues = scan_queues()
    bindings = scan_local_queue_bindings()
    values = build_values(st, queues, bindings)
    overrides = service_overrides(st)
    service_urls = scan_service_urls()
    bucket_keys, table_keys = scan_local_resource_keys()

    prod_defaults = scan_service_url_prod_defaults()
    for var in service_urls:
        if var in PROVIDER_URLS:
            if var in values:
                failures.append(f"{var} is a provider address left to the code; remove its value")
            if prod_defaults.get(var) != PROVIDER_URLS[var]:
                failures.append(
                    f"{var}: the code's prod default is {prod_defaults.get(var)!r}, not the provider "
                    f"address {PROVIDER_URLS[var]!r} expected here")
        elif var not in values:
            failures.append(f"no value for {var} (service_url! in crates/macro_service_urls)")
    for var in PROVIDER_URLS:
        if var not in service_urls:
            failures.append(f"{var} is listed as a provider address but is no longer a service_url!")
    for var in bucket_keys + table_keys + [b[1] for b in bindings]:
        if var not in values:
            failures.append(f"no value for {var} (xtask_local resources.rs)")
    provisioned = set(re.findall(r"^make_queue (\S+)", (HERE.parent / "provision-aws.sh").read_text(), re.M))
    for qtype, var, _ in bindings:
        if queues[qtype] not in provisioned and not qtype.startswith("SlackImport"):
            failures.append(f"{var} names {queues[qtype]}, which provision-aws.sh does not create")
    every_value = list(values.items()) + [item for extra in overrides.values() for item in extra.items()]
    for var, value in every_value:
        if not isinstance(value, Secret) and UPSTREAM_HOST.search(str(value)):
            failures.append(f"{var} points at an upstream host: {value}")
        if SECRETISH.search(var) and var not in NOT_SECRET and not isinstance(value, Secret) and value != "":
            failures.append(f"{var} looks secret but has a literal value")
        if isinstance(value, Secret) and value.sid not in secrets:
            failures.append(f"{var} uses undeclared secret {value.sid} (add it to secrets.json)")

    out.mkdir(parents=True, exist_ok=True)
    report: dict[str, dict] = {}
    used_secrets: dict[str, set[str]] = {}
    for svc, spec in RUST_SERVICES.items():
        scan = ServiceScan(svc, spec)
        env: dict[str, str] = {}
        for var, value in {**values, **overrides.get(svc, {})}.items():
            # Secrets go only where this service's code names the var.
            if isinstance(value, Secret) and var not in scan.known:
                continue
            if var in WITHHELD.get(svc, set()):
                if var in scan.required:
                    failures.append(f"{svc}: {var} is withheld but required")
                continue
            env[var] = render_value(var, value, scan.secret_name_vars, prefix)
            if isinstance(value, Secret):
                used_secrets.setdefault(value.sid, set()).add(svc)
        env["DD_SERVICE"] = svc
        failures += scan.gate_failures
        # A gated config group is required once its gate is written.
        required = dict(scan.required)
        for k, gate in scan.conditional.items():
            if gate in env:
                required[k] = f"MacroConfig field loaded when {gate} is set"
        missing = sorted(k for k in required if k not in env)
        for k in missing:
            failures.append(f"{svc}: required {k} missing ({required[k]})")
        for var in service_urls:
            if var not in env and var not in PROVIDER_URLS:
                failures.append(f"{svc}: {var} missing")
        failures += off_switch_failures(svc, env)
        failures += settings_switch_failures(st, svc, env)
        failures += price_id_failures(svc, env)
        conflicts = sorted(
            k for k in scan.secret_name_vars if k in values and not isinstance(values[k], Secret) and values[k] != ""
        )
        for k in conflicts:
            failures.append(f"{svc}: {k} is read through Secrets Manager but has a literal value")
        report[svc] = {
            "required": len(required),
            "present": len(required) - len(missing),
            "secret_name_vars": sorted(k for k in env if k in scan.secret_name_vars and isinstance(values.get(k), Secret)),
            "secret_refs": sorted(k for k, val in env.items() if val.startswith((SM_REF, SM_URL))),
        }
        write_env(out / f"{svc}.env", svc, env)
    for svc in NODE_SERVICES:
        wanted = node_service_vars(svc, st)
        merged = {**values, **overrides.get(svc, {})}
        env = {}
        for var in wanted:
            if var not in merged:
                failures.append(f"{svc}: no value for {var}")
                continue
            env[var] = render_value(var, merged[var], set(), prefix)
            if isinstance(merged[var], Secret):
                used_secrets.setdefault(merged[var].sid, set()).add(svc)
        failures += off_switch_failures(svc, env)
        failures += settings_switch_failures(st, svc, env)
        report[svc] = {
            "required": len(wanted),
            "present": len(env),
            "secret_refs": sorted(k for k, val in env.items() if val.startswith((SM_REF, SM_URL))),
        }
        write_env(out / f"{svc}.env", svc, env)
    fa_env = fusionauth_env(st, prefix)
    write_env(out / "fusionauth.env", "fusionauth", fa_env)
    # The edge proxy's upstreams for the Cloudflare-side workers: a deployed
    # worker's URL when settings name one, else the host's workerd container.
    edge_env = {
        "SYNC_UPSTREAM": st.get("sync_service_url") or "sync_service:8787",
    }
    write_env(out / "edge.env", "edge", edge_env)
    for value in fa_env.values():
        if value.startswith(SM_REF + prefix):
            used_secrets.setdefault(value[len(SM_REF + prefix) :], set()).add("fusionauth")
    # Redis's own password (compose.yml writes it into the server's config).
    redis_env = {"REDIS_PASSWORD": SM_REF + prefix + "redis-password"}
    write_env(out / "redis.env", "redis", redis_env)
    used_secrets.setdefault("redis-password", set()).add("redis")
    pg_env = postgres_env(prefix)
    write_env(out / "postgres.env", "postgres", pg_env)
    for value in pg_env.values():
        if value.startswith(SM_REF + prefix):
            used_secrets.setdefault(value[len(SM_REF + prefix) :], set()).add("postgres")

    # A secret tagged with a database_mode is read only in that mode; in the
    # other mode it must not be used, and its read_by is not checked.
    mode = database_mode(st)
    # secrets.json lists the AI editing worker as a reader of the provider
    # keys. It reads them only in the "full" state; in the others its env
    # file must not hold them, so it is not expected among the readers.
    idle_readers = set() if ai_editing_mode(st) == "full" else {"ai_editing_worker"}
    for sid, readers in used_secrets.items():
        if sid not in secrets:
            failures.append(f"secret {sid} used by {sorted(readers)} is not in secrets.json")
        elif secrets[sid].get("database_mode", mode) != mode:
            failures.append(f"secret {sid} is for database mode {secrets[sid]['database_mode']} but used in {mode} mode")
        elif set(secrets[sid]["read_by"]) - idle_readers != readers:
            failures.append(f"secrets.json {sid}.read_by {sorted(secrets[sid]['read_by'])} != generated {sorted(readers)}")
    for sid in secrets:
        if secrets[sid].get("database_mode", mode) != mode:
            continue
        # A secret for a feature behind a setting is unused while it is off.
        # A secret for a route that is off (settings `unused_unless_setting`)
        # is declared ahead so the host role may read it once it is on.
        enabled_by = secrets[sid].get("enabled_by_setting")
        unused_unless = secrets[sid].get("unused_unless_setting")
        if (enabled_by and not setting(st, enabled_by)) or (unused_unless and not setting(st, unused_unless)):
            continue
        if sid not in used_secrets and not secrets[sid].get("used_outside_env"):
            failures.append(f"secrets.json declares {sid} but no env file uses it")

    (out / "coverage.json").write_text(json.dumps({"service_urls": service_urls, "services": report}, indent=2) + "\n")
    print(f"service URLs covered: {len(service_urls) - len(PROVIDER_URLS)} OVERRIDE_* in every Rust service file, "
          f"{len(PROVIDER_URLS)} provider addresses left to the code")
    for svc, r in report.items():
        print(f"  {svc:28} required {r['present']}/{r['required']}  sm-refs {len(r.get('secret_refs', []))}")
    if failures:
        print("\nFAILED:", file=sys.stderr)
        for f in failures:
            print("  " + f, file=sys.stderr)
        return 1
    print(f"database mode: {mode}")
    print(f"ok: wrote {len(report) + 4} env files to {out}")
    return 0


def fusionauth_env(st: dict, prefix: str) -> dict[str, str]:
    fa, neon = st["fusionauth"], st["neon"]
    if database_mode(st) == "host":
        # The host's init script creates the database and FusionAuth's role,
        # which owns it, so FusionAuth gets no root credentials: silent mode
        # finds the database and user and only creates or upgrades its schema.
        db = {
            "DATABASE_URL": f"jdbc:postgresql://{NET['postgres']}/{HOST_DB['fusionauth']}",
            "DATABASE_USERNAME": HOST_DB["fusionauth_app"],
            "DATABASE_PASSWORD": SM_REF + prefix + "fusionauth-app-db-password",
        }
    else:
        db = {
            "DATABASE_URL": f"jdbc:postgresql://{neon['fusionauth_host']}:5432/{neon['fusionauth_database']}?sslmode=require",
            # FusionAuth's own role, which its silent setup creates and which owns
            # the schema. The Neon owner role acts as root only to create it: with
            # one role for both, setup tries to GRANT the role to itself, which
            # Postgres refuses, and without root it stops in maintenance mode.
            "DATABASE_USERNAME": neon.get("fusionauth_app_user", "fusionauth_app"),
            "DATABASE_PASSWORD": SM_REF + prefix + "fusionauth-app-db-password",
            "DATABASE_ROOT_USERNAME": neon["fusionauth_user"],
            "DATABASE_ROOT_PASSWORD": SM_REF + prefix + "fusionauth-db-password",
        }
    return {
        **db,
        "FUSIONAUTH_APP_SILENT_MODE": "true",
        "FUSIONAUTH_APP_RUNTIME_MODE": fa["runtime_mode"],
        "FUSIONAUTH_APP_URL": NET["fusionauth"],
        "FUSIONAUTH_APP_MEMORY": fa.get("memory", "512M"),
        "SEARCH_TYPE": "database",
        "FUSIONAUTH_APP_KICKSTART_FILE": "/usr/local/fusionauth/kickstart/kickstart.json",
        # Read by the kickstart as #{ENV.*}, so FusionAuth and the services
        # share one value for each.
        "KICKSTART_API_KEY": SM_REF + prefix + "fusionauth-api-key",
        "KICKSTART_CLIENT_SECRET": SM_REF + prefix + "fusionauth-client-secret",
        "KICKSTART_JWT_SECRET": SM_REF + prefix + "jwt-signing-secret",
        "KICKSTART_INTERNAL_AUTH_KEY": SM_REF + prefix + "internal-api-key",
        # The google and google_gmail identity providers (env/kickstart.py).
        "KICKSTART_GOOGLE_CLIENT_SECRET": SM_REF + prefix + "google-client-secret",
    }


def postgres_env(prefix: str) -> dict[str, str]:
    """The host's `postgres` service. It runs in both database modes, so the
    roles exist before the cutover restores into it. The superuser password is
    set at first start only; the init script sets the two role passwords on
    every setup-host.sh run, so rotating one is: change the secret, re-run."""
    return {
        "POSTGRES_USER": "postgres",
        "POSTGRES_PASSWORD": SM_REF + prefix + "postgres-superuser-password",
        "MACRODB_OWNER_PASSWORD": SM_REF + prefix + "postgres-macrodb-owner-password",
        "FUSIONAUTH_APP_PASSWORD": SM_REF + prefix + "fusionauth-app-db-password",
    }


def write_env(path: pathlib.Path, svc: str, env: dict[str, str]) -> None:
    lines = [
        f"# GENERATED by infra/amalgament/env/generate.py for {svc}; do not edit.",
        "# Values of the form sm:<secret name> are resolved on the host by `generate.py render`.",
    ]
    for k in sorted(env):
        lines.append(f"{k}={quote(env[k])}")
    path.write_text("\n".join(lines) + "\n")


def quote(value: str) -> str:
    """Compose env_file double-quoted form: \\n escapes, $$ for a literal $."""
    if value == "" or re.fullmatch(r"[A-Za-z0-9_./:@,+=-]+", value) and "$" not in value:
        return value
    esc = value.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n").replace("$", "$$")
    return f'"{esc}"'


def unquote(value: str) -> str:
    if len(value) >= 2 and value[0] == value[-1] == '"':
        inner = value[1:-1].replace("$$", "$")
        return re.sub(r'\\(["\\n])', lambda m: "\n" if m.group(1) == "n" else m.group(1), inner)
    return value


# ── Render (host only; network) ─────────────────────────────────────────────
def render(src: pathlib.Path, dst: pathlib.Path, region: str) -> int:
    dst.mkdir(parents=True, exist_ok=True)
    os.chmod(dst, 0o700)
    cache: dict[str, str] = {}
    for path in sorted(src.glob("*.env")):
        out_lines = []
        for line in path.read_text().splitlines():
            if not line or line.startswith("#"):
                out_lines.append(line)
                continue
            key, _, raw = line.partition("=")
            value = unquote(raw)
            template = None
            if value.startswith(SM_URL):
                name, _, template = value[len(SM_URL) :].partition("|")
                value = SM_REF + name
            if value.startswith(SM_REF):
                name = value[len(SM_REF) :]
                if name not in cache:
                    res = subprocess.run(
                        ["aws", "--region", region, "secretsmanager", "get-secret-value",
                         "--secret-id", name, "--query", "SecretString", "--output", "text"],
                        capture_output=True, text=True,
                    )
                    if res.returncode != 0:
                        print(f"{path.name}: cannot read secret {name} for {key}", file=sys.stderr)
                        return 1
                    cache[name] = res.stdout.rstrip("\n")
                value = cache[name]
                if template is not None:
                    value = template.replace("{}", value)
            out_lines.append(f"{key}={quote(value)}")
        target = dst / path.name
        fd = os.open(target, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(fd, "w") as fh:
            fh.write("\n".join(out_lines) + "\n")
    print(f"rendered {len(list(src.glob('*.env')))} env files into {dst}")
    return 0


# ── Secrets that must be random (host only; network) ────────────────────────
PLACEHOLDER_WORDS = ("disabled", "TODO")
MIN_RANDOM_SECRET_CHARS = 24


def weak_secret_value(value: str) -> bool:
    """Whether a value could be guessed: empty, a placeholder word, or short."""
    value = value.strip()
    return value in PLACEHOLDER_WORDS or len(value) < MIN_RANDOM_SECRET_CHARS


def random_secret_names() -> list[str]:
    """Secrets marked `"placeholder": "random"` in secrets.json."""
    return sorted(s["name"] for s in json.loads(SECRETS_JSON.read_text())["secrets"]
                  if s.get("placeholder") == "random")


def weak_random_secrets(names: list[str], fetch) -> list[str]:
    """The names whose value is missing, unreadable or guessable. `fetch`
    returns the value for a name, or None when it cannot be read."""
    weak = []
    for name in names:
        value = fetch(name)
        if value is None or weak_secret_value(value):
            weak.append(name)
    return weak


def check_random(st: dict, region: str) -> int:
    prefix = st["secret_prefix"]

    def fetch(name: str) -> str | None:
        res = subprocess.run(
            ["aws", "--region", region, "secretsmanager", "get-secret-value",
             "--secret-id", prefix + name, "--query", "SecretString", "--output", "text"],
            capture_output=True, text=True,
        )
        return res.stdout.rstrip("\n") if res.returncode == 0 else None

    names = random_secret_names()
    weak = weak_random_secrets(names, fetch)
    for name in weak:
        print(f"  not random: {prefix}{name}", file=sys.stderr)
    if not weak:
        print(f"random secrets checked: {len(names)}")
    return 1 if weak else 0


def read_rendered(src: pathlib.Path) -> dict[str, dict[str, str]]:
    """Each rendered env file's variables, by service (the file name),
    unquoted as render wrote them. Values stay in memory, never printed."""
    rendered: dict[str, dict[str, str]] = {}
    for path in sorted(src.glob("*.env")):
        env: dict[str, str] = {}
        for line in path.read_text().splitlines():
            key, sep, value = line.partition("=")
            if not sep or key.startswith("#"):
                continue
            env[key.strip()] = unquote(value.strip())
        rendered[path.stem] = env
    return rendered


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("command", nargs="?", default="generate",
                    choices=["generate", "render", "check-random", "check-switches", "egress"])
    ap.add_argument("--settings", type=pathlib.Path, help="non-secret settings JSON (generate)")
    ap.add_argument("--out", type=pathlib.Path, help="output directory (generate, render)")
    ap.add_argument("--in", dest="src", type=pathlib.Path,
                    help="generated env dir (render), or rendered env dir (check-switches)")
    ap.add_argument("--region", default="us-east-2", help="Secrets Manager region (render)")
    args = ap.parse_args()
    if args.command == "egress":
        # For setup-host.sh: the compose values of the egress site, one
        # KEY=value per line, or nothing when it is off. Exit 1 on a bad setting.
        if not args.settings:
            ap.error("egress needs --settings")
        try:
            egress = egress_settings(json.loads(args.settings.read_text()))
        except ValueError as error:
            print(f"egress: {error}", file=sys.stderr)
            return 1
        for key, value in (egress or {}).items():
            print(f"{key}={value}")
        return 0
    if args.command == "check-switches":
        # For setup-host.sh, after render: every switch settings ask for is in
        # the rendered env. Exit 1 naming each one that is not.
        if not args.settings or not args.src:
            ap.error("check-switches needs --settings and --in")
        failures = switch_check_failures(json.loads(args.settings.read_text()), read_rendered(args.src))
        for failure in failures:
            print(f"  {failure}", file=sys.stderr)
        if not failures:
            print("settings switches present in the rendered env")
        return 1 if failures else 0
    if args.command == "check-random":
        if not args.settings:
            ap.error("check-random needs --settings")
        st = json.loads(args.settings.read_text())
        return check_random(st, st.get("region", args.region))
    if not args.out:
        ap.error(f"{args.command} needs --out")
    if args.command == "render":
        if not args.src:
            ap.error("render needs --in")
        return render(args.src, args.out, args.region)
    if not args.settings:
        ap.error("generate needs --settings")
    return generate(json.loads(args.settings.read_text()), args.out)


if __name__ == "__main__":
    sys.exit(main())
