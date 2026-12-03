# customer_domains

## What it is

Hostnames a business connects (e.g. `tools.example.com`) so its published apps are served on its own domain (Amalgament). There is no default domain (owner decision 2026-11-19). Mirrors the hostname rules of the `amalgament-publish` repository's `src/lib/domains.ts`.

## How it works

- `Domains::connect` refuses our own names and platform names, claims the hostname for the business (an unproven claim lapses after 72 hours), creates a Cloudflare for SaaS custom hostname (HTTP certificate validation), and answers the records to add: a CNAME to the SaaS target, plus our own TXT challenge when the name already points at us.
- `check` (behind `status`, `list` and the background `refresh_pending`) goes live only when Cloudflare serves it with a certificate and the challenge is in DNS: it lists the hostname on the one Turnstile widget, then writes the dispatcher's KV route (`host:<hostname>` to `p-published-apps`, team tag = the business). A hostname that stops being proven is unrouted first.
- `remove` unroutes, deletes the custom hostname and unlists it from the widget before forgetting it.
- `TeamHosts` gives `app_publishing` the business's live primary hostname and whether a request's hostname is the business's.
- `dns_host` (route `GET /domains/{hostname}/dns-host`, tool `FindDnsProvider`) reads the nearest zone's nameservers over DoH and names the DNS host (`domain/dns_hosts.rs`). Writable providers are `DnsProvider` (Composio toolkits with DNS record tools and a one-field token sign-in, checked 2026-11-25): Cloudflare `cloudflare_api_key`, Vercel `vercel`, DigitalOcean `digital_ocean`, Linode `linode`. GoDaddy, Namecheap, Route 53, Porkbun, Squarespace, IONOS, Hover, Wix and Hostinger are named only: the person adds the records.
- `dns_setup::add_records` (tool `AddDomainRecords`) writes a pending hostname's own records at the person's connected provider through `ProviderRecords` (`outbound/connected_dns.rs`, the connections proxy with their account). It writes only when the caller names exactly the records `status` answers (those are what the approval card shows), only the hostname's CNAME and `_label.<hostname>` TXTs, never the zone apex, and stops when a name already holds something else (every page of the provider's listing is read; an incomplete listing refuses). Records are added one at a time; a call that failed part way is safe to repeat. The port has no update or delete.

## Start here

- `src/domain/service.rs`

## Scope

- Owns: business hostnames and their routing entries.
- Not here: serving and the dispatcher → `amalgament-publish`. What a publication may do → `crates/app_publishing`.

## Boundaries

- Depends on: `entity_access` (team admin receipts), Cloudflare's API, DNS over HTTPS, `pipedream_mcp` ports (feature `connected_dns`: the person's connections and the connected-app proxy).
- Used by: `document_storage_service` (routes, background check), `ai_tools` (tools), `app_publishing` (through `TeamHosts`).

## Checks

- `cargo test -p customer_domains --all-features` (the repository tests need the migrated database).

## Gotchas

- The Turnstile free plan allows 10 hostnames per widget. The 11th live hostname stays off the air with a plain message until there is a multi-widget or Enterprise path.
- The Cloudflare token must be scoped to: custom hostnames on the SaaS zone, the routes KV namespace, and Turnstile widgets. Never more.
- `AddDomainRecords` changes the person's live domain, so it must be held for the person's own card: it is in `OWNER_CONFIRMED_WRITES` (`agent_egress` `approval.rs`), so the card shows in the owner's own turn even with Ask first off, and in `MACRO_OUTWARD_TOOLS` on the outward approvals branch.
- Vercel calls carry no `teamId`, so a domain held by a Vercel team needs a token scoped to that team.
- Deleting a team cascades its rows but leaves Cloudflare hostnames and routes behind; remove domains before deleting a team.
