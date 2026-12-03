# Sandbox egress site (Amalgament host)

A sandboxed coding agent that runs outside the workspace host (agent37)
reaches the workspace's MCP servers, its session's git repository and, when
`SANDBOX_MODEL_PROXY_ENABLED` is on, the metered model route through the
harness's egress listener (`agent_harness_service`, port 8102). On the
host that listener is in-network only. This page is how the owner publishes
it, and only it, on an address of its own.

Off by default. Nothing here changes a running host until settings
`egress_host` is set and `setup-host.sh` is re-run.

## Shape

- **Name.** settings `egress_host` (for example `egress.amalgament.com`).
  `generate.py` refuses a name the workspace or platform serves (the app,
  login and account origins, the compose defaults, the preview domain).
- **Address.** A second Elastic IP on the host, mapped to a secondary private
  address on the host's interface (settings `egress_private_address`). The
  app and login sites move onto the host's primary private address (settings
  `app_private_address`). So the egress address carries one port, 443, and
  one site. A sandbox allow list holding that one address
  (`{"allow": ["<egress IP>"]}`) cannot reach the workspace app, whatever
  name it sends. An address-only list also closes the DNS path
  (agent37 live checks, 2026-11-17), so the sandbox pins the name to the
  address itself.
- **Site.** `infra/amalgament/egress.Caddyfile`, mounted at
  `/etc/caddy/sites/` by `infra/amalgament/compose.egress.yml` only; the
  Caddyfile imports that directory and imports nothing when it is empty.
  The site listens on the edge's port 8443 (host port 443 on the egress
  address only), routes `/mcp/*`, `/mcp-custom/*`, `/mcp-macro`,
  `/mcp-preview`, `/git/*` and `POST /model/v1/messages` (the metered model
  route) to `agent-harness-service:8102`, and answers 404 for everything
  else. It removes the six internal headers, the agent teammate key header
  and every forwarding and client-address header (`Forwarded`, the whole
  `X-Forwarded-*` family, `X-Real-IP`, `Via`, `X-Client-IP`,
  `X-Cluster-Client-IP`, `True-Client-IP`, `CF-Connecting-IP`,
  `CF-Connecting-IPv6`, `Fastly-Client-IP`, `X-Original-Forwarded-For`,
  `X-ProxyUser-Ip`), so the listener sees no client address and no
  edge-asserted identity. Certificates come by TLS-ALPN only;
  the egress address publishes no port 80.
- **Runtimes.** With the site on, `EXTERNAL_EGRESS_BASE_URL` is
  `https://<egress_host>` (what outside runtimes are told), and the harness's
  own in-network egress address is unchanged.

### Auth on what is served

Every routed path needs the session egress token (`Authorization: Bearer`
or, for git, Basic with the token as the password), checked by the listener:
`agent_egress` (`session_token`, then `EgressService::proxy`) and the session
tools (`internal_mcp.rs`, `AuthenticatedSession`). Not routed, so 404 at the
edge: `/health` (answers without a token), the second mount under
`/agent-harness-egress/*` (the metered model route's prefixed form
included), and the unmetered model gateway (`/anthropic/*`,
`/brain/anthropic/*`).

The metered model route (`POST /model/v1/messages`, the token as `x-api-key`
or Bearer) is routed by the edge whatever the switch says, POST only. The
listener mounts it only while `SANDBOX_MODEL_PROXY_ENABLED` is on; off, it
answers exactly as an unknown path (404, empty body). On, each call is a
funded run charged to the session owner, and a request without a token is
401.

`test_generate.py` (`SandboxEgressSite`) fails when a new route appears on
the egress router, so each new route gets an edge decision.
`env/edge_check.py` runs the real Caddy: off adapts to no egress site; on
adapts to a :8443 listener for the egress name only, dialing only 8102; and
on loopback only egress paths reach the listener, with no internal or
forwarding header.

## Before turning it on

1. **Git approval rule deployed.** A security trace found that publishing
   egress widens a known issue unless two fixes are in: the bot owner-claim
   fix (on this line since `24fd12743`) and an approval rule on git egress
   (built separately). No setting reports the git rule, so `generate.py`
   cannot check it: confirm the deployed build has it before step 4.
2. **Address.** The owner runs
   the operator's egress-address script (dry run),
   then with `--apply`. It adds one secondary private address to the host's
   interface, allocates one Elastic IP tagged `amalgament-sandbox-egress`,
   associates it with that private address only, and prints the DNS record
   and the settings lines. Cost: a public IPv4 address is $0.005 an hour,
   about $3.65 a month. On the host, `ip -4 -o addr show` must list the
   secondary address (Amazon Linux 2023 adds it on its own; `setup-host.sh`
   refuses to start the egress site until it is there).
3. **DNS.** Create `A <egress_host> -> <egress IP>`, DNS only (not proxied):
   the certificate is issued over that address, and the sandbox allow list
   holds it.
4. **Settings.** Add `egress_host`, `egress_private_address` and
   `app_private_address` to the host's `settings.json`, then re-run
   `setup-host.sh`. It reads them with `generate.py egress`, adds
   `-f compose.egress.yml`, checks both addresses are on the interface and
   that Docker Compose is 2.24.4 or later (`!override`), validates the
   Caddyfile with the egress site, and starts the stack.
5. **Check from outside.** With
   `code() { curl -sS -o /dev/null -w '%{http_code}\n' "$@"; }`:
   - `code https://<egress_host>/health` is 404.
   - `code -X POST https://<egress_host>/mcp-macro` (no token) is 401.
   - `https://<egress IP>` with the console name
     (`--resolve console.amalgament.com:443:<egress IP>`) gets no workspace
     page.
   - Model route, switch off (the default): `code -X POST -H
     'content-type: application/json' -d '{}'
     https://<egress_host>/model/v1/messages` is 404.
   - Model route, either state: a GET of
     `https://<egress_host>/model/v1/messages` is 404, and so are POSTs to
     `/anthropic/v1/messages` and `/agent-harness-egress/model/v1/messages`.
   - Model route, switch on: the same POST with no token is 401.
   - Raw paths: `code --path-as-is
     https://<egress_host>/anthropic/v1/x/../../../mcp/foo` and
     `code https://<egress_host>/mcp/%2e%2e/x` are 404 (the site refuses a
     raw path holding `..`, `//`, or `%2f`, `%2e`, `%5c` in any case).

Turning it off: empty `egress_host` and re-run `setup-host.sh`; the edge
publishes on every address again as before. Release the address with the
undo lines the address script prints.

## Why a second address on the host, not a separate proxy

| | Second Elastic IP on the host | Separate small proxy |
| --- | --- | --- |
| Cost | about $3.65 a month (one IPv4) | about $7.40 a month (t4g.nano about $3.07, its own IPv4 $3.65, 8 GB disk about $0.64) |
| Moving parts | one compose override, one Caddy site | another instance to patch, its own TLS, a private path to port 8102 and a security group rule for it |
| Isolation | same edge process as the app, separated by listener and address | separate process and host |

The separate proxy isolates the edge process too, but costs twice as much and
adds an instance to keep patched. The listener split already keeps the
workspace off the egress address, so the second address is recommended.

## The sandbox image

the operator's image-publishing script (dry run by default)
creates one private ECR repository, `amalgament-sandbox` in us-east-2
(immutable tags, scan on push, keeps the newest 5 images), builds
`crates/agent_harness/container` for linux/amd64 with `docker buildx` and
pushes it, then prints the digest and size. Storage is about $0.10 per
GB-month; pulls by agent37 leave AWS at about $0.09 per GB. How agent37
authenticates its pulls (ECR login tokens last 12 hours) is a separate
decision.
