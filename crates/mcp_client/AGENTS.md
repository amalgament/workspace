# mcp_client

## What it is

Part of agent sessions / AI tooling. An MCP (Model Context Protocol) client
library: connects to user-configured MCP servers (including OAuth-protected
ones) and executes their tools for agents.

## How it works

A user connects a server through the HTTP routes, or an agent adds one with
the `ConnectMcpServer` AI tool and the user signs in afterwards (OAuth
callback if needed). Both paths go through `ServerDirectory`, which only lets
agents add public `https` destinations. The server config and OAuth tokens
are stored via the outbound adapters (Postgres, Redis). When an agent calls one of that server's tools, the
service orchestration layer looks up the connection and executes the tool
through `rmcp`, returning the result to the caller's tool-calling loop.

## Start here

- `src/domain/service/`: connection/tool-execution orchestration
  (`toolset.rs`, `server_access.rs`, `persisting_credential_store.rs`), and
  `server_directory.rs` for adding servers.
- `src/domain/ports.rs`: `McpServerStore`, `OAuthStateStore`, the OAuth
  port, and `McpServerHttp` (the guarded HTTP clients) that the outbound
  adapters implement. The address policy itself is pure domain code
  (`src/domain/models/address_policy.rs`).
- `src/domain/provider_registry.rs` (feature `providers`): pre-registered
  OAuth credentials for known MCP providers, keyed off `macro_env_var`.
- `src/domain/service/linked_github.rs`: `WithLinkedGithub`, the store
  decorator that answers GitHub's MCP server with the user's GitHub account
  link token (same GitHub App), read through the `LinkedGithubTokens` port
  (`outbound/auth_service_github_tokens.rs`). Hosts read the native store as
  `outbound::NativeServerStore`.
- `src/inbound/axum_router.rs`: HTTP routes for server management and the
  OAuth callback.
- `src/inbound/toolset.rs`: the `ConnectMcpServer` AI tool, wired through
  `ai_tools` where the MCP credentials key is configured.
- `src/outbound/guarded_http.rs`: `McpHttp`, the address-guarded clients every
  connection to a user's server goes through (`agent_egress` reuses them).
- `src/outbound/`: `oauth.rs` (RMCP-backed OAuth), `pg_server_repo.rs`
  (Postgres server store), `redis_state_store.rs` (OAuth state).

- Shared servers (`SECURITY.md` is the trust model):
  `src/domain/service/sharing.rs` holds every rule; `authorize_server_use`
  is the one per-call decision. Grants live in `mcp_server_shares` (team or
  member, `read_only`/`read_write`, cascading with the server), uses in
  `mcp_server_share_uses` (no arguments or results), what a grantee hid in
  `mcp_server_share_hidden`, all through `ServerShares`
  (`src/outbound/pg_server_repo/sharing.rs`). `ServerShareGate`
  (`ServerSharing`) is what hosts hold: `McpToolSet::with_shared` dials a
  shared server with its owner's token and passes every call through the
  gate; `agent_egress` asks the same gate for sessions. Routes are
  `mcp_sharing_router` (`src/inbound/axum_router/sharing.rs`); the
  `ShareMcpServer` / `UnshareMcpServer` tools are
  `src/inbound/toolset/sharing.rs`. The mode, grantee, outcome and limit
  types are `pipedream_mcp`'s, so both kinds of share read the same.

## Scope

- Owns: storing a user's/team's configured MCP servers, OAuth connect/refresh
  flows for them, and invoking their tools through `rmcp`.
- Not here: the agent's tool-calling loop itself (`agent`, `ai_toolset`) —
  this crate is a tool *provider*, called by that loop.

## Boundaries

- Depends on: `agent`, `ai_toolset`, `authentication_service_client`,
  `macro_authorization` (feature `axum`), `macro_user_id`, `pipedream_mcp`
  (the sharing types and limits), `rmcp`.
- Used by: `agent_egress`, `agent_harness`, `ai_tools`, `mcp_select`,
  `onboarding`.

## Checks

- `cargo test -p mcp_client` (`SQLX_OFFLINE` unset; the sharing tests need
  local MacroDB).

## Gotchas

- Every request to a custom server or its OAuth endpoints goes through a
  `public_http` client (`server_access::public_client`, `OAuthService::manager`,
  the streaming client in `models/server.rs`): outside local, private,
  loopback, link-local and metadata addresses are refused as they connect and
  on every redirect, and `ServerDirectory::add` refuses them when a URL is
  entered. Never build a plain `reqwest::Client` or call
  `StreamableHttpClientTransport::from_uri` for a custom server.
- MCP tool names reaching this crate from a provider can be mangled;
  `agent_harness_service::public_mcp` sanitizes them for provider matching — new
  provider integrations should go through the existing registry pattern, not
  a second ad hoc name-matching path.
- OAuth state lives in Redis (`redis_state_store.rs`) separately from the
  server config in Postgres (`pg_server_repo.rs`) — a server record surviving
  doesn't mean its OAuth state did.
- `ServerDirectory`'s public-destination check for agent-added servers judges
  hostnames by name only. The real guard is `src/outbound/guarded_http.rs`:
  every connection to a stored server (transport, OAuth discovery,
  registration, token refresh) goes through `McpHttp`, which refuses
  non-public addresses on the address actually connected to, ignores system
  proxies, and follows only same-origin 307/308 transport redirects. Build
  `McpHttp` once at startup in each composition root from
  `AddressPolicy::for_environment`; only `Local` reaches loopback and private
  addresses. Never dial a stored server with `reqwest::Client::new()`,
  `StreamableHttpClientTransport::from_uri`, or `AuthorizationManager::new`.

- A server's URL is a secret: some (Zapier's older per-person addresses)
  carry a key in it. Never record it in a span, log line or error message,
  never hand it to the model (tool outputs name servers by name), and never
  show it to anyone but its owner. `ServerDirectory::add` and the
  `ConnectMcpServer` tool skip it in their spans.
- Zapier: the AI adds it by name (`ConnectMcpServer` with `url: zapier`,
  `domain/models/known_servers.rs`) at `https://mcp.zapier.com/api/v1/connect`.
  It publishes path-specific protected resource metadata and dynamic client
  registration, which the OAuth adapter uses (checked 2026-11-25 against its
  public metadata; the sign-in itself not run end to end).
- A server an agent adds (`AddedBy::Agent`, the tool and code mode) is
  stored turned off. `ConnectMcpServer` waits for the owner's approval card
  in every turn (`agent_egress` `always_asks`; the card shows the URL) and
  answers a link to `/app/connect/mcp/<display name>`, where the person,
  signed in, sees the exact URL and one click turns it on and opens its
  sign-in. The link and the answer never carry a URL beyond the one the call
  named.

## Related

- Rules: `.agents/rules/rust/security.md`, `.agents/rules/rust/architecture.md`
