//! Adapters: the MacroDB catalog and OpenRouter's public model API.

pub mod openrouter;
pub mod pg_catalog;
pub mod pg_gateway_catalog;

pub use openrouter::OpenRouterSource;
pub use pg_catalog::PgCatalogRepo;
pub use pg_gateway_catalog::{GatewayCatalogModel, PgGatewayCatalogRepo};
