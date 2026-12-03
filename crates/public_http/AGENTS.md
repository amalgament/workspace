# public_http

## What it is

Shared infrastructure: HTTP clients for URLs a person or an outside server
supplied (custom MCP servers and the OAuth endpoints their metadata names).
Outside `ENVIRONMENT=local` such a client reaches only public internet
addresses, on every request and every redirect hop.

## Start here

- `src/lib.rs`: `is_public_ip` (private, loopback, link-local and metadata,
  CGNAT, reserved, IPv6 unique/link local, NAT64, 6to4, Teredo, mapped),
  `check_host` and `check_url` (an early check when a URL is entered),
  `PublicOnlyResolver`, and `PublicHttp`, which applies the resolver, a
  refusal of literal non-public addresses (through the proxy hook, the one
  place reqwest shows every request URL) and the redirect rules to a
  `reqwest::ClientBuilder`.

## Used by

- `mcp_client`: adding a server, OAuth discovery, registration and tokens,
  the streaming connection and token refresh.
- `agent_egress`: the sandbox proxy's forwarder.

## Checks

- `cargo test -p public_http`

## Gotchas

- reqwest skips the DNS resolver for a literal IP host; the proxy hook is
  what refuses those. Keep both when changing `apply`. `apply` also calls
  `no_proxy()` first, so an environment proxy never carries a request past
  the resolver.
- The sandbox forwarder reaches the workspace's own public origins (`/mcp`,
  `/preview`) by their public address. Adding `extra_hosts` or split DNS
  that maps them to a container address makes the forwarder refuse them:
  the safe failure, but plan for it.
- `AllowLocal` exists for `ENVIRONMENT=local` and tests against local
  servers; production code takes `PublicHttp::for_environment()`.
