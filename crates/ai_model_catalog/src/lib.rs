//! OpenRouter's model catalog, priced for billing and gated for use.
//!
//! - `domain::pricing`: exact rates (picodollars per token) parsed from
//!   OpenRouter's decimal strings, the highest rate across a model's
//!   providers, the long-context tier, a standard message's billed cost, and
//!   its tier.
//! - `domain::service`: the daily refresh (operator decisions are never
//!   set by it) and the fail-closed routes (provider set, zdr) the router reads.
//! - `outbound`: the Postgres catalog (`ai_model_catalog` in MacroDB) and the
//!   OpenRouter HTTP source.
//!
//! `ai_usage` prices `openrouter/<id>` usage from the same table.
//!
//! - `outbound::pg_gateway_catalog`: the hand-kept allowlist of models other
//!   gateways (Vercel AI Gateway) may serve (`ai_gateway_catalog`), read as
//!   routes keyed `vercel/<id>`. `ai_usage` prices `vercel/<id>` usage from it.

#![deny(missing_docs)]

pub mod domain;
pub mod outbound;

pub use domain::model_id::OpenRouterModelId;
pub use domain::ports::{
    CatalogError, CatalogRepo, ModelRoutes, ModelSource, Route, RouteLimits, RouteRepo,
};
pub use domain::pricing::{CatalogPrice, LongRates, Rates, Tier, provider_set};
pub use domain::service::{
    CachedModelRoutes, MAX_PRICE_AGE, ModelCatalog, OPENROUTER_ROUTE_PREFIX, RefreshReport,
    VERCEL_ROUTE_PREFIX, run_refresh_loop,
};
