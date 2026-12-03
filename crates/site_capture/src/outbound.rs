//! Adapters: Cloudflare Browser Run, the public-only fetcher, and MacroDB.

#[cfg(feature = "browser_run")]
pub mod browser_run;
#[cfg(feature = "postgres")]
pub mod pg_store;
#[cfg(feature = "fetch")]
pub mod public_web;
