//! Adapters: Postgres hostnames, Cloudflare (custom hostnames, routing
//! table, Turnstile widget), public DNS over HTTPS, and records at the
//! person's own connected DNS provider.

#[cfg(feature = "cloudflare")]
pub mod cloudflare_edge;
#[cfg(feature = "connected_dns")]
pub mod connected_dns;
#[cfg(feature = "cloudflare")]
pub mod dns_over_https;
#[cfg(feature = "postgres")]
pub mod pg_domain_repo;
