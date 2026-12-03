//! Ports: where listings come from, where the catalog is kept, and the
//! allowed set the model router reads.

use std::collections::HashMap;
use std::future::Future;

use super::model_id::OpenRouterModelId;
use super::pricing::{CatalogPrice, EndpointPrice, Tier};

/// Why a catalog operation failed.
#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    /// OpenRouter could not be reached or answered with an error.
    #[error("the model source is unavailable")]
    SourceUnavailable(rootcause::Report),
    /// OpenRouter answered with a body this adapter cannot read.
    #[error("the model source answered with an unreadable body")]
    SourceMalformed,
    /// The catalog database failed.
    #[error("the catalog database failed")]
    Db(rootcause::Report),
}

/// One model as OpenRouter lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    /// Its id.
    pub id: OpenRouterModelId,
    /// Its display name.
    pub name: String,
    /// Its longest context, when listed.
    pub context_length: Option<u64>,
    /// Whether it accepts tool definitions (`tools` in its parameters).
    pub supports_tools: bool,
}

/// OpenRouter's public model API.
pub trait ModelSource: Send + Sync {
    /// Every listed model.
    fn models(&self) -> impl Future<Output = Result<Vec<Listing>, CatalogError>> + Send;

    /// The prices of each of `id`'s endpoints that accepts tool calls.
    fn tool_endpoints(
        &self,
        id: &OpenRouterModelId,
    ) -> impl Future<Output = Result<Vec<EndpointPrice>, CatalogError>> + Send;
}

/// A model's current row: the fields the refresh must respect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Existing {
    /// Its stored tier.
    pub tier: Tier,
    /// Whether an operator allowed it.
    pub allowed: bool,
    /// Its fee, which an operator may have changed.
    pub fee_bps: u16,
    /// The provider set an operator reviewed it with.
    pub providers: Vec<String>,
    /// Its measured message cost in picodollars, when an eval set one.
    pub measured_message_cost_pico: Option<u128>,
    /// The estimated message cost, in picodollars, when an operator allowed it.
    pub reviewed_message_cost_pico: Option<u128>,
}

/// What the refresh writes for one model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogRow {
    /// The model.
    pub listing: Listing,
    /// Its billing price.
    pub price: CatalogPrice,
    /// Its fee.
    pub fee_bps: u16,
    /// A standard message's billed cost, in picodollars.
    pub message_cost_pico: u128,
    /// Its tier.
    pub tier: Tier,
    /// Whether it stays allowed. The refresh only ever clears this.
    pub allowed: bool,
}

/// The MacroDB catalog.
pub trait CatalogRepo: Send + Sync {
    /// Run `write` against `id`'s current row (if any) while holding it, and
    /// store the row it returns. Operator fields other than `allowed`
    /// (`data_policy_ok`, `cache_mode`, `verified_*`, the measured cost) are
    /// never written.
    fn upsert_with<F>(
        &self,
        id: &OpenRouterModelId,
        write: F,
    ) -> impl Future<Output = Result<CatalogRow, CatalogError>> + Send
    where
        F: FnOnce(Option<Existing>) -> CatalogRow + Send;

    /// How many models are listed now.
    fn listed_count(&self) -> impl Future<Output = Result<u64, CatalogError>> + Send;

    /// Mark every listed model not in `present` unlisted and not allowed;
    /// returns how many changed.
    fn unlist_missing(
        &self,
        present: &[OpenRouterModelId],
    ) -> impl Future<Output = Result<u64, CatalogError>> + Send;

    /// The route of each model (`openrouter/<id>` to its [`Route`]) that is
    /// allowed, listed, accepts tools, passes the data policy, has no
    /// unbilled charges and a provider set, and was refreshed within
    /// [`MAX_PRICE_AGE`](crate::domain::service::MAX_PRICE_AGE): a price
    /// that cannot be refreshed stops being trusted.
    fn allowed_routes(
        &self,
    ) -> impl Future<Output = Result<HashMap<String, Route>, CatalogError>> + Send;
}

/// Where a route cache reads the allowed routes: the OpenRouter catalog (any
/// [`CatalogRepo`]) or the hand-kept gateway catalog (`ai_gateway_catalog`).
pub trait RouteRepo: Send + Sync {
    /// Every allowed route, by route id (`openrouter/<id>`, `vercel/<id>`).
    fn allowed_routes(
        &self,
    ) -> impl Future<Output = Result<HashMap<String, Route>, CatalogError>> + Send;
}

impl<T: CatalogRepo> RouteRepo for T {
    fn allowed_routes(
        &self,
    ) -> impl Future<Output = Result<HashMap<String, Route>, CatalogError>> + Send {
        CatalogRepo::allowed_routes(self)
    }
}

/// How a request for an allowed model must be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    /// OpenRouter provider slugs, cheapest first. Send them as both
    /// `provider.order` and `provider.only`, with `allow_fallbacks: false`
    /// and `data_collection: "deny"`, so no provider outside the priced set
    /// can serve the call.
    pub providers: Vec<String>,
    /// Send `provider.zdr: true`.
    pub zdr: bool,
    /// The model's reviewed context window and output limit, when its
    /// catalog keeps them (the gateway catalog does; the OpenRouter catalog
    /// does not). Read with the route, from the same row, so a hold and the
    /// call it funds never use two different reviews.
    pub limits: Option<RouteLimits>,
}

/// A model's reviewed size limits, from its catalog row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteLimits {
    /// The largest prompt the pinned provider accepts, in tokens.
    pub context_window_tokens: u64,
    /// The most output the pinned provider generates, in tokens.
    pub max_output_tokens: u64,
    /// The prompt size above which the model's long price tier applies
    /// (`long_threshold_tokens`), when it has one. A funded call settles at
    /// one base rate, so no funded prompt may be over it.
    pub long_threshold_tokens: Option<u64>,
    /// The window an uncountable prompt may be held for, in tokens, when the
    /// row's own model has a passing window probe on record
    /// (`ai_gateway_window_probes`) on every provider slug the row pins: at
    /// or above the provider's real limit. `None` (no probe of this model, a
    /// failed probe, or the row's window changed since) means bytes-only: the
    /// prompt is held for its bytes and refused over the window.
    pub held_window_tokens: Option<u64>,
}

/// Where the router asks how to send an OpenRouter model. Object-safe
/// (boxed future) so a router can hold it as `Arc<dyn ModelRoutes>`.
pub trait ModelRoutes: Send + Sync {
    /// The route for `route_id` (`openrouter/<id>`), or `None`: no route, no
    /// call. `None` too when the catalog cannot be read.
    fn route<'a>(
        &'a self,
        route_id: &'a str,
    ) -> std::pin::Pin<Box<dyn Future<Output = Option<Route>> + Send + 'a>>;
}
